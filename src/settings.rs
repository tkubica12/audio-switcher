//! Settings window: choose which devices the flyout and the tray menu offer,
//! rename and restyle them, reorder them and tweak a few behaviours.
//!
//! The page is drawn in immediate mode. `build` lays the page out and, when it
//! is given a canvas, draws it as well, so hit testing and painting can never
//! disagree about where things are.

mod rows;

use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::process::Command;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, InvalidateRect,
    ScreenToClient, SetBkColor, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, FW_NORMAL, HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN,
    VK_END, VK_ESCAPE, VK_HOME, VK_NEXT, VK_PRIOR, VK_RETURN, VK_UP,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::{self, State};
use crate::audio::{Flow, Role};
use crate::config::EqCfg;
use crate::eq;
use crate::gfx::{self, Align, Canvas, Color, Font, Rect, Shot, Surface};
use crate::icons::{self, ICONS, PALETTE};
use crate::model::Presence;
use crate::sys;
use crate::theme::Theme;
use crate::trayicon;
use crate::ui::{self, Touch};
use rows::Row;

const CLASS: &str = "AudioSwitcherSettings";
const WM_EDIT_DONE: u32 = WM_APP + 0x20;
const EM_SETSEL: u32 = 0x00B1;
const EM_LIMITTEXT: u32 = 0x00C5;
const EM_SETCUEBANNER: u32 = 0x1501;
const ES_AUTOHSCROLL: u32 = 0x0080;
const ES_UPPERCASE: u32 = 0x0008;
/// Subclass ids of the native edit box, one per field so the window procedure knows what is typed.
const SUBCLASS_ALIAS: usize = 1;
const SUBCLASS_CODE: usize = 2;
const REPO_URL: &str = "https://github.com/tkubica12/audio-switcher";

const CLIENT_W: f32 = 560.0;
const CLIENT_H: f32 = 640.0;
const PAD: f32 = 16.0;
const TABS_H: f32 = 48.0;
const HINT_H: f32 = 56.0;
const FOOTER_H: f32 = 52.0;
const HEADER_H: f32 = 36.0;
const SEL_H: f32 = 60.0;
const OTHER_H: f32 = 52.0;
const PICKER_H: f32 = 184.0;
/// Top of the tray-code line inside the picker, below the icon and colour lines.
const CODE_Y: f32 = 144.0;
const ICON_COLS: usize = 8;

/// The box that holds a device's tray code; `top` is the top of the picker.
fn code_box(top: f32) -> Rect {
    Rect::new(164.0, top + CODE_Y, 96.0, 32.0)
}

/// What a text edit on a device row changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Alias,
    Code,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Outputs,
    Inputs,
    Equalizer,
    General,
}

impl Tab {
    fn flow(self) -> Option<Flow> {
        match self {
            Tab::Outputs => Some(Flow::Render),
            Tab::Inputs => Some(Flow::Capture),
            Tab::Equalizer | Tab::General => None,
        }
    }
}

const TABS: [(Tab, &str); 4] = [
    (Tab::Outputs, "Outputs"),
    (Tab::Inputs, "Inputs"),
    (Tab::Equalizer, "Equalizer"),
    (Tab::General, "General"),
];

/// Something on the page that reacts to the mouse. Row numbers index the
/// list built by `rows::build_rows`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    None,
    Tab(Tab),
    Check(usize),
    Chip(usize),
    Edit(usize),
    Code(usize),
    Up(usize),
    Down(usize),
    PickIcon(usize, usize),
    PickColor(usize, usize),
    ShowNotPresent,
    Role(usize),
    Autostart,
    Promote,
    OpenConfig,
    OpenFolder,
    OpenSound,
    OpenGithub,
    EqDevice(usize),
    EqToggle,
    EqPreset(usize),
    EqBand(usize),
    EqDownload,
    EqSelector,
    EqEditor,
}

#[derive(Clone, Copy)]
struct Item {
    hit: Hit,
    rect: Rect,
    /// Part of the scrolling content, so only reachable inside the viewport.
    scrolls: bool,
}

struct Layout {
    items: Vec<Item>,
    rows: Vec<Row>,
    viewport: Rect,
    scroll: f32,
    max_scroll: f32,
    /// Top edge of every visible selected row, by config index.
    tops: Vec<(usize, f32)>,
}

/// Everything besides the app state that decides how the page looks.
struct View {
    tab: Tab,
    scroll: f32,
    hover: Hit,
    pressed: Hit,
    picker: Option<usize>,
    editing: Option<(usize, Field)>,
    autostart: bool,
    /// Output chosen on the Equalizer tab; `None` follows the default output.
    eq_device: Option<usize>,
}

/// The output the Equalizer tab shows.
fn eq_index(st: &State, chosen: Option<usize>) -> Option<usize> {
    let count = st.config.outputs.len();
    if count == 0 {
        return None;
    }
    chosen
        .filter(|i| *i < count)
        .or_else(|| st.view(Flow::Render).current().and_then(|s| s.cfg_index))
        .or(Some(0))
}

/// Short state of an output's equalizer for the device list.
fn eq_summary(cfg: Option<&EqCfg>) -> &'static str {
    match cfg {
        Some(e) if e.enabled => {
            let gains = eq::normalize(&e.bands);
            match eq::preset_of(&gains) {
                Some(p) => eq::PRESETS[p].title,
                None => "Custom",
            }
        }
        _ => "Off",
    }
}

/// "31", "1k", "16k".
fn band_label(hz: u32) -> String {
    if hz >= 1000 {
        format!("{}k", hz / 1000)
    } else {
        hz.to_string()
    }
}

/// "+6", "-2.5", "0".
fn gain_label(db: f32) -> String {
    if db > 0.0 {
        format!("+{db}")
    } else {
        format!("{db}")
    }
}

// ---- page builder --------------------------------------------------------------------

struct Page<'a> {
    c: Option<&'a Canvas<'a>>,
    t: Theme,
    v: &'a View,
    items: Vec<Item>,
    tops: Vec<(usize, f32)>,
    viewport: Rect,
    /// Screen y of the top of the scrolled content.
    oy: f32,
}

impl Page<'_> {
    fn add(&mut self, hit: Hit, rect: Rect, scrolls: bool) -> Touch {
        self.items.push(Item { hit, rect, scrolls });
        let hover = self.v.hover == hit;
        Touch {
            hover,
            down: hover && self.v.pressed == hit,
            ..Touch::default()
        }
    }

    fn visible(&self, r: Rect) -> bool {
        r.bottom() > self.viewport.y && r.y < self.viewport.bottom()
    }

    fn text(&self, s: &str, r: Rect, font: Font, align: Align, color: Color) {
        if let Some(c) = self.c {
            c.text(s, r, font, align, color);
        }
    }

    fn tabs(&mut self) {
        for (i, (tab, label)) in TABS.iter().enumerate() {
            let r = Rect::new(PAD + i as f32 * 104.0, 6.0, 100.0, 38.0);
            let touch = self.add(Hit::Tab(*tab), r, false);
            let active = self.v.tab == *tab;
            let t = self.t;
            if let Some(c) = self.c {
                if !active {
                    ui::wash(c, &t, r, 6.0, touch);
                }
                let (font, color) = if active {
                    (ui::FONT_TITLE, t.text)
                } else {
                    (ui::FONT_BODY, t.text2)
                };
                c.text(label, r, font, Align::Center, color);
                if active {
                    c.fill_round(Rect::new(r.x + 24.0, 41.0, r.w - 48.0, 3.0), 1.5, t.accent);
                }
            }
        }
        if let Some(c) = self.c {
            ui::separator(c, &self.t, 0.0, CLIENT_W, TABS_H);
        }
    }

    fn hint(&self) {
        let t = self.t;
        self.text(
            "Tick the devices you want in the flyout and the tray menu. They appear in this order.",
            Rect::new(24.0, TABS_H + 10.0, 520.0, 18.0),
            ui::FONT_SMALL,
            Align::Left,
            t.text2,
        );
        self.text(
            "Click an icon to style a device and set its tray code, the pencil to rename it, the arrows to reorder.",
            Rect::new(24.0, TABS_H + 30.0, 520.0, 18.0),
            ui::FONT_SMALL,
            Align::Left,
            t.text2,
        );
    }

    fn header(&self, label: &str, y: f32) {
        let r = Rect::new(24.0, self.oy + y + 8.0, 480.0, 20.0);
        if self.visible(r) {
            self.text(label, r, ui::FONT_SMALL_BOLD, Align::Left, self.t.text2);
        }
    }

    fn note(&self, label: &str, y: f32) {
        let r = Rect::new(24.0, self.oy + y, 500.0, 20.0);
        if self.visible(r) {
            self.text(label, r, ui::FONT_SMALL, Align::Left, self.t.text_dim);
        }
    }

    // ---- device tabs ----------------------------------------------------------------

    fn devices(&mut self, st: &State, flow: Flow) -> (f32, Vec<Row>) {
        let rows = rows::build_rows(
            flow,
            st.config.devices(flow),
            &st.snapshot,
            st.config.general.show_not_present,
        );
        let selected = rows.iter().filter(|r| r.selected()).count();

        let mut y = 8.0;
        self.header("Shown in the flyout and the tray menu", y);
        y += HEADER_H;
        if selected == 0 {
            self.note("Nothing selected yet. Tick the devices you want below.", y);
            y += 36.0;
        }
        for (i, row) in rows.iter().enumerate().filter(|(_, r)| r.selected()) {
            y += self.selected_row(flow, i, row, selected, y) + 6.0;
        }
        y += 10.0;
        self.header("Other devices", y);
        y += HEADER_H;
        let mut others = 0;
        for (i, row) in rows.iter().enumerate().filter(|(_, r)| !r.selected()) {
            self.other_row(flow, i, row, y);
            y += OTHER_H;
            others += 1;
        }
        if others == 0 {
            self.note("No other devices found.", y);
            y += 36.0;
        }
        (y + 16.0, rows)
    }

    fn selected_row(&mut self, flow: Flow, i: usize, row: &Row, count: usize, y: f32) -> f32 {
        let ci = row.cfg_index.unwrap_or_default();
        let picking = self.v.picker == Some(ci);
        let h = SEL_H + if picking { PICKER_H } else { 0.0 };
        let card = Rect::new(PAD, self.oy + y, CLIENT_W - 2.0 * PAD, h);
        self.tops.push((ci, card.y));
        if !self.visible(card) {
            return h;
        }
        let top = card.y;
        let check = Rect::new(20.0, top + 12.0, 36.0, 36.0);
        let chip = Rect::new(64.0, top + 12.0, 36.0, 36.0);
        let label = Rect::new(112.0, top + 4.0, 312.0, 52.0);
        let pencil = Rect::new(432.0, top + 14.0, 32.0, 32.0);
        let up = Rect::new(468.0, top + 14.0, 32.0, 32.0);
        let down = Rect::new(504.0, top + 14.0, 32.0, 32.0);
        let t_check = self.add(Hit::Check(i), check, true);
        let t_chip = self.add(Hit::Chip(i), chip, true);
        self.add(Hit::Edit(i), label, true);
        let t_pencil = self.add(Hit::Edit(i), pencil, true);
        let t_up = self.add(Hit::Up(i), up, true);
        let t_down = self.add(Hit::Down(i), down, true);

        let t = self.t;
        if let Some(c) = self.c {
            let fill = if t.dark {
                gfx::rgba(255, 255, 255, 0.045)
            } else {
                gfx::rgba(255, 255, 255, 0.75)
            };
            c.fill_round(card, 8.0, fill);
            c.stroke_round(card, 8.0, 1.0, t.stroke);
            ui::checkbox(c, &t, check, true, t_check);
            let halo = Rect::new(chip.x - 3.0, chip.y - 3.0, chip.w + 6.0, chip.h + 6.0);
            ui::wash(c, &t, halo, 10.0, t_chip);
            let connected = row.presence == Presence::Connected;
            ui::chip(c, chip, flow, row.color, row.icon.glyph, !connected);

            if self.v.editing == Some((ci, Field::Alias)) {
                let edit_box = Rect::new(108.0, top + 14.0, 316.0, 32.0);
                let fill = if t.dark {
                    gfx::hex(0x1E1E1E)
                } else {
                    gfx::hex(0xFFFFFF)
                };
                c.fill_round(edit_box, 6.0, fill);
                c.stroke_round(edit_box, 6.0, 1.5, t.accent);
            } else {
                let status = if row.current { "Default" } else { row.status() };
                let sub = if row.alias.is_empty() {
                    status.to_owned()
                } else {
                    format!("{} \u{b7} {status}", row.name)
                };
                let main = if connected { t.text } else { t.text2 };
                let line1 = Rect::new(112.0, top + 10.0, 312.0, 22.0);
                let line2 = Rect::new(112.0, top + 32.0, 312.0, 18.0);
                c.text(row.label(), line1, ui::FONT_BODY, Align::Left, main);
                c.text(&sub, line2, ui::FONT_SMALL, Align::Left, t.text2);
            }

            ui::icon_button(c, &t, pencil, ui::G_EDIT, 16.0, t.text2, t_pencil);
            let first = ci == 0;
            let last = ci + 1 >= count;
            let up_color = if first { t.text_dim } else { t.text2 };
            let down_color = if last { t.text_dim } else { t.text2 };
            let up_touch = Touch {
                disabled: first,
                ..t_up
            };
            let down_touch = Touch {
                disabled: last,
                ..t_down
            };
            ui::icon_button(c, &t, up, ui::G_UP, 14.0, up_color, up_touch);
            ui::icon_button(c, &t, down, ui::G_DOWN, 14.0, down_color, down_touch);
        }
        if picking {
            self.picker(i, row, top + SEL_H);
        }
        h
    }

    fn picker(&mut self, i: usize, row: &Row, top: f32) {
        let t = self.t;
        if let Some(c) = self.c {
            c.line(PAD + 12.0, top, CLIENT_W - PAD - 12.0, top, 1.0, t.stroke);
        }
        self.text(
            "Icon",
            Rect::new(64.0, top + 18.0, 44.0, 18.0),
            ui::FONT_SMALL,
            Align::Left,
            t.text2,
        );
        for cell in 0..=ICONS.len() {
            let (col, line) = (cell % ICON_COLS, cell / ICON_COLS);
            let r = Rect::new(
                112.0 + col as f32 * 48.0,
                top + 8.0 + line as f32 * 40.0,
                48.0,
                40.0,
            );
            let touch = self.add(Hit::PickIcon(i, cell), r, true);
            let selected = match cell {
                0 => row.icon_key.is_empty(),
                n => row.icon_key == ICONS[n - 1].key,
            };
            if let Some(c) = self.c {
                let face = Rect::new(r.x + 3.0, r.y + 2.0, r.w - 6.0, r.h - 4.0);
                if selected {
                    c.fill_round(face, 6.0, gfx::with_alpha(t.accent, 0.16));
                    c.stroke_round(face, 6.0, 1.5, t.accent);
                } else {
                    ui::wash(c, &t, face, 6.0, touch);
                }
                match cell {
                    0 => c.text("Auto", r, ui::FONT_SMALL, Align::Center, t.text),
                    n => c.glyph(ICONS[n - 1].glyph, r, 20.0, t.text),
                }
            }
        }

        self.text(
            "Color",
            Rect::new(64.0, top + 106.0, 44.0, 18.0),
            ui::FONT_SMALL,
            Align::Left,
            t.text2,
        );
        let current = icons::parse_color(&row.color_key);
        for k in 0..=PALETTE.len() {
            let r = Rect::new(112.0 + k as f32 * 44.0, top + 100.0, 44.0, 32.0);
            let touch = self.add(Hit::PickColor(i, k), r, true);
            let swatch = PALETTE.get(k).map(|p| p.1);
            let selected = match swatch {
                Some(rgb) => current == Some(rgb),
                None => row.color_key.is_empty(),
            };
            if let Some(c) = self.c {
                if let Some(rgb) = swatch {
                    let (cx, cy) = (r.cx(), r.cy());
                    c.fill_circle(cx, cy, 11.0, gfx::rgb(rgb, 1.0));
                    if selected {
                        c.stroke_circle(cx, cy, 14.5, 2.0, t.accent);
                    } else if touch.hover {
                        c.stroke_circle(cx, cy, 14.0, 1.0, t.text2);
                    }
                } else {
                    let face = Rect::new(r.x + 2.0, r.y + 2.0, r.w - 4.0, r.h - 4.0);
                    if selected {
                        c.fill_round(face, 6.0, gfx::with_alpha(t.accent, 0.16));
                        c.stroke_round(face, 6.0, 1.5, t.accent);
                    } else {
                        ui::wash(c, &t, face, 6.0, touch);
                    }
                    c.text("Auto", r, ui::FONT_SMALL, Align::Center, t.text);
                }
            }
        }

        self.tray_code(i, row, top);
    }

    /// The two letters this device shows on the tray icon, with a preview chip.
    fn tray_code(&mut self, i: usize, row: &Row, top: f32) {
        let t = self.t;
        self.text(
            "Tray",
            Rect::new(64.0, top + CODE_Y + 7.0, 44.0, 18.0),
            ui::FONT_SMALL,
            Align::Left,
            t.text2,
        );
        let field = code_box(top);
        let touch = self.add(Hit::Code(i), field, true);
        let editing = self.v.editing == Some((row.cfg_index.unwrap_or_default(), Field::Code));
        let Some(c) = self.c else { return };

        let preview = Rect::new(112.0, top + CODE_Y + 2.0, 44.0, 28.0);
        c.fill_round(preview, 6.0, gfx::rgb(row.color, 1.0));
        let ink = gfx::rgb(trayicon::ink_for(row.color), 1.0);
        c.text(&row.code, preview, ui::FONT_SMALL_BOLD, Align::Center, ink);

        if editing {
            let fill = if t.dark {
                gfx::hex(0x1E1E1E)
            } else {
                gfx::hex(0xFFFFFF)
            };
            c.fill_round(field, 6.0, fill);
            c.stroke_round(field, 6.0, 1.5, t.accent);
        } else {
            ui::wash(c, &t, field, 6.0, touch);
            c.stroke_round(field, 6.0, 1.0, t.stroke);
            let inside = Rect::new(field.x + 10.0, field.y, field.w - 20.0, field.h);
            if row.short.is_empty() {
                c.text("Auto", inside, ui::FONT_BODY, Align::Left, t.text_dim);
            } else {
                c.text(&row.short, inside, ui::FONT_BODY, Align::Left, t.text);
            }
        }
        let note = Rect::new(field.right() + 12.0, field.y + 7.0, 268.0, 18.0);
        c.text(
            "Two letters or digits on the tray icon",
            note,
            ui::FONT_SMALL,
            Align::Left,
            t.text_dim,
        );
    }

    fn other_row(&mut self, flow: Flow, i: usize, row: &Row, y: f32) {
        let r = Rect::new(8.0, self.oy + y, CLIENT_W - 16.0, OTHER_H);
        if !self.visible(r) {
            return;
        }
        let touch = self.add(Hit::Check(i), r, true);
        let t = self.t;
        if let Some(c) = self.c {
            let connected = row.presence == Presence::Connected;
            ui::wash(c, &t, r, 8.0, touch);
            ui::checkbox(c, &t, Rect::new(20.0, r.y + 8.0, 36.0, 36.0), false, touch);
            let chip = Rect::new(66.0, r.y + 11.0, 30.0, 30.0);
            ui::chip(c, chip, flow, icons::NEUTRAL, row.icon.glyph, !connected);
            let color = if connected { t.text } else { t.text2 };
            let name = Rect::new(112.0, r.y + 15.0, 290.0, 22.0);
            c.text(&row.name, name, ui::FONT_BODY, Align::Left, color);
            let status = if row.current { "Default" } else { row.status() };
            let at = Rect::new(CLIENT_W - 24.0 - 112.0, r.y + 17.0, 112.0, 18.0);
            c.text(status, at, ui::FONT_SMALL, Align::Right, t.text2);
        }
    }

    fn footer(&mut self, show_not_present: bool) {
        let y = CLIENT_H - FOOTER_H;
        let r = Rect::new(0.0, y, CLIENT_W, FOOTER_H);
        let touch = self.add(Hit::ShowNotPresent, r, false);
        let t = self.t;
        if let Some(c) = self.c {
            c.fill_rect(r, t.bg);
            ui::separator(c, &t, 0.0, CLIENT_W, y);
            let face = Rect::new(8.0, y + 4.0, CLIENT_W - 16.0, FOOTER_H - 8.0);
            ui::wash(c, &t, face, 8.0, touch);
            ui::checkbox(
                c,
                &t,
                Rect::new(20.0, y + 8.0, 36.0, 36.0),
                show_not_present,
                touch,
            );
            let label = Rect::new(64.0, y + 15.0, 470.0, 22.0);
            c.text(
                "Also list devices that Windows reports as not present",
                label,
                ui::FONT_BODY,
                Align::Left,
                t.text,
            );
        }
    }

    // ---- general tab ----------------------------------------------------------------

    fn toggle_row(&mut self, hit: Hit, y: f32, title: &str, desc: &str, on: bool) -> f32 {
        let h = if desc.is_empty() { 48.0 } else { 62.0 };
        let r = Rect::new(8.0, self.oy + y, CLIENT_W - 16.0, h);
        if !self.visible(r) {
            return h;
        }
        let touch = self.add(hit, r, true);
        let t = self.t;
        if let Some(c) = self.c {
            ui::wash(c, &t, r, 8.0, touch);
            let top = if desc.is_empty() { 13.0 } else { 10.0 };
            c.text(
                title,
                Rect::new(24.0, r.y + top, 400.0, 22.0),
                ui::FONT_BODY,
                Align::Left,
                t.text,
            );
            if !desc.is_empty() {
                c.text(
                    desc,
                    Rect::new(24.0, r.y + 33.0, 430.0, 18.0),
                    ui::FONT_SMALL,
                    Align::Left,
                    t.text2,
                );
            }
            ui::toggle(c, &t, Rect::new(r.right() - 64.0, r.y, 56.0, h), on, touch);
        }
        h
    }

    fn general(&mut self, st: &State) -> f32 {
        let g = &st.config.general;
        let roles = st.config.roles();
        let t = self.t;

        let mut y = 8.0;
        self.header("When switching, make the device the default for", y);
        y += HEADER_H;
        for (i, role) in Role::ALL.iter().enumerate() {
            let r = Rect::new(8.0, self.oy + y, CLIENT_W - 16.0, 40.0);
            if self.visible(r) {
                let touch = self.add(Hit::Role(i), r, true);
                if let Some(c) = self.c {
                    ui::wash(c, &t, r, 8.0, touch);
                    let on = roles.contains(role);
                    ui::checkbox(c, &t, Rect::new(20.0, r.y + 2.0, 36.0, 36.0), on, touch);
                    c.text(
                        role.title(),
                        Rect::new(64.0, r.y + 9.0, 460.0, 22.0),
                        ui::FONT_BODY,
                        Align::Left,
                        t.text,
                    );
                }
            }
            y += 40.0;
        }
        self.note(
            "Apps start using a new default the next time they open the device.",
            y + 4.0,
        );
        y += 32.0;

        self.header("Behavior", y);
        y += HEADER_H;
        y += self.toggle_row(
            Hit::Autostart,
            y,
            "Start with Windows",
            "",
            self.v.autostart,
        );
        y += self.toggle_row(
            Hit::Promote,
            y,
            "Keep the tray icon next to the clock",
            "Windows 11 hides new tray icons. Applied when the app starts.",
            g.promote_tray_icons,
        );
        y += 12.0;

        self.header("About", y);
        y += HEADER_H;
        let title = format!("audio-switcher  v{}", app::version());
        self.text(
            &title,
            Rect::new(24.0, self.oy + y, 480.0, 28.0),
            Font::semibold(18.0),
            Align::Left,
            t.text,
        );
        y += 30.0;
        self.text(
            "MIT License \u{b7} github.com/tkubica12/audio-switcher",
            Rect::new(24.0, self.oy + y, 480.0, 18.0),
            ui::FONT_SMALL,
            Align::Left,
            t.text2,
        );
        y += 30.0;

        let mut buttons = vec![
            (Hit::OpenFolder, ui::G_FOLDER, "Open config folder"),
            (Hit::OpenSound, ui::G_VOLUME, "Windows sound settings"),
            (Hit::OpenGithub, ui::G_LINK, "GitHub"),
        ];
        if st.config_path.is_some() {
            buttons.insert(0, (Hit::OpenConfig, ui::G_OPEN, "Open config file"));
        }
        let mut x = 24.0;
        for (hit, glyph, label) in buttons {
            let bw = ui::button_width(Some(glyph), label);
            if x + bw > CLIENT_W - 24.0 {
                x = 24.0;
                y += 44.0;
            }
            let r = Rect::new(x, self.oy + y, bw, 36.0);
            if self.visible(r) {
                let touch = self.add(hit, r, true);
                if let Some(c) = self.c {
                    ui::button(c, &t, r, Some(glyph), label, touch, false);
                }
            }
            x += bw + 8.0;
        }
        y + 36.0 + 24.0
    }

    // ---- equalizer tab --------------------------------------------------------------

    /// A wrapping line of buttons; returns the y below them.
    fn buttons(&mut self, y: f32, list: &[(Hit, char, &str, bool)]) -> f32 {
        let t = self.t;
        let (mut x, mut y) = (24.0, y);
        for &(hit, glyph, label, accent) in list {
            let bw = ui::button_width(Some(glyph), label);
            if x + bw > CLIENT_W - 24.0 {
                x = 24.0;
                y += 44.0;
            }
            let r = Rect::new(x, self.oy + y, bw, 36.0);
            if self.visible(r) {
                let touch = self.add(hit, r, true);
                if let Some(c) = self.c {
                    ui::button(c, &t, r, Some(glyph), label, touch, accent);
                }
            }
            x += bw + 8.0;
        }
        y + 36.0
    }

    /// Where Equalizer APO is and how to set it up.
    fn eq_apo(&mut self, st: &State, mut y: f32) -> f32 {
        self.header("Equalizer APO", y);
        y += HEADER_H;
        let lines: Vec<String> = match &st.eq.install {
            Some(install) => vec![
                format!("Installed in {}", install.install_dir.display()),
                "To equalize another output, tick it in the Device Selector and restart Windows."
                    .into(),
            ],
            None => vec![
                "The equalizer needs Equalizer APO, a free audio effect for Windows.".into(),
                "Install it, tick your outputs in its Device Selector and restart Windows.".into(),
            ],
        };
        for line in &lines {
            let r = Rect::new(24.0, self.oy + y, 512.0, 18.0);
            if self.visible(r) {
                self.text(line, r, ui::FONT_SMALL, Align::Left, self.t.text2);
            }
            y += 20.0;
        }
        y += 8.0;
        if st.eq.installed() {
            self.buttons(
                y,
                &[
                    (Hit::EqSelector, ui::G_SETTINGS, "Device Selector", false),
                    (Hit::EqEditor, ui::G_OPEN, "Equalizer APO Editor", false),
                    (
                        Hit::OpenSound,
                        ui::G_VOLUME,
                        "Windows sound settings",
                        false,
                    ),
                ],
            )
        } else {
            self.buttons(
                y,
                &[(Hit::EqDownload, ui::G_LINK, "Download Equalizer APO", true)],
            )
        }
    }

    fn equalizer(&mut self, st: &State) -> f32 {
        let t = self.t;
        let mut y = 8.0;
        if !st.eq.installed() {
            y = self.eq_apo(st, y) + 16.0;
        }
        self.header("Output", y);
        y += HEADER_H;
        let Some(sel) = eq_index(st, self.v.eq_device) else {
            self.note("Choose your outputs on the Outputs tab first.", y);
            return y + 40.0;
        };

        let view = st.view(Flow::Render);
        for (i, cfg) in st.config.outputs.iter().enumerate() {
            let r = Rect::new(8.0, self.oy + y, CLIENT_W - 16.0, 44.0);
            if self.visible(r) {
                let touch = self.add(Hit::EqDevice(i), r, true);
                if let Some(c) = self.c {
                    let slot = view.slots.iter().find(|s| s.cfg_index == Some(i));
                    if i == sel {
                        c.fill_round(r, 8.0, t.selected);
                    } else {
                        ui::wash(c, &t, r, 8.0, touch);
                    }
                    if let Some(s) = slot {
                        let chip = Rect::new(20.0, r.y + 8.0, 28.0, 28.0);
                        ui::chip(
                            c,
                            chip,
                            Flow::Render,
                            s.color,
                            s.icon.glyph,
                            !s.is_connected(),
                        );
                    }
                    let label = slot.map_or(cfg.name.as_str(), |s| s.label.as_str());
                    let summary = eq_summary(cfg.eq.as_ref());
                    c.text(
                        label,
                        Rect::new(60.0, r.y + 11.0, 340.0, 22.0),
                        ui::FONT_BODY,
                        Align::Left,
                        t.text,
                    );
                    c.text(
                        summary,
                        Rect::new(400.0, r.y + 12.0, 128.0, 20.0),
                        ui::FONT_SMALL,
                        Align::Right,
                        if summary == "Off" {
                            t.text_dim
                        } else {
                            t.text2
                        },
                    );
                }
            }
            y += 44.0;
        }
        y += 12.0;

        let cfg = &st.config.outputs[sel];
        let on = cfg.eq.as_ref().is_some_and(|e| e.enabled);
        let gains = cfg
            .eq
            .as_ref()
            .map_or([0.0; 10], |e| eq::normalize(&e.bands));
        let connected = view
            .slots
            .iter()
            .any(|s| s.cfg_index == Some(sel) && s.is_connected());
        let desc = match (&st.eq.error, st.output_id(sel)) {
            (Some(e), _) => e.clone(),
            (None, None) => "Windows does not know this device".into(),
            (None, Some(id)) => match st.eq.status(&id) {
                eq::Status::Ready if !on => "Equalizer APO is ready for this device".into(),
                eq::Status::Ready if !connected => "Applied when the device is connected".into(),
                status => status.text().into(),
            },
        };
        y += self.toggle_row(Hit::EqToggle, y, "Equalizer", &desc, on);
        y += 12.0;

        let preset = on.then(|| eq::preset_of(&gains)).flatten();
        let list: Vec<(Hit, char, &str, bool)> = eq::PRESETS
            .iter()
            .enumerate()
            .map(|(i, p)| (Hit::EqPreset(i), ui::G_EQ, p.title, preset == Some(i)))
            .collect();
        y = self.buttons(y, &list) + 20.0;

        let col = (CLIENT_W - 48.0) / eq::BANDS.len() as f32;
        let track_h = 168.0;
        for (b, hz) in eq::BANDS.iter().enumerate() {
            let x = 24.0 + b as f32 * col;
            let r = Rect::new(x, self.oy + y + 20.0, col, track_h);
            let whole = Rect::new(x, self.oy + y, col, track_h + 44.0);
            if !self.visible(whole) {
                continue;
            }
            let hit = Hit::EqBand(b);
            let touch = self.add(hit, r, true);
            if let Some(c) = self.c {
                let active = touch.hover || self.v.pressed == hit;
                let ink = if on { t.text } else { t.text_dim };
                c.text(
                    &gain_label(gains[b]),
                    Rect::new(x, self.oy + y, col, 18.0),
                    ui::FONT_SMALL_BOLD,
                    Align::Center,
                    ink,
                );
                ui::vslider(c, &t, r, gains[b] / eq::MAX_GAIN, active, !on);
                c.text(
                    &band_label(*hz),
                    Rect::new(x, r.bottom() + 6.0, col, 18.0),
                    ui::FONT_SMALL,
                    Align::Center,
                    t.text2,
                );
            }
        }
        y += track_h + 44.0 + 20.0;
        self.note(
            "Hz below, dB above (\u{b1}12). Moving a band or choosing a preset turns the equalizer on.",
            y,
        );
        y += 20.0;
        self.note(
            "Apps in exclusive mode or using ASIO bypass Equalizer APO.",
            y,
        );
        y += 32.0;

        if st.eq.installed() {
            y = self.eq_apo(st, y);
        }
        y + 24.0
    }

    fn scrollbar(&self, content_h: f32, scroll: f32) {
        let (vp, t) = (self.viewport, self.t);
        let Some(c) = self.c else { return };
        if content_h <= vp.h + 0.5 {
            return;
        }
        let track = vp.h - 8.0;
        let thumb = (track * vp.h / content_h).max(28.0);
        let at = vp.y + 4.0 + (track - thumb) * (scroll / (content_h - vp.h));
        c.fill_round(
            Rect::new(CLIENT_W - 8.0, at, 4.0, thumb),
            2.0,
            gfx::with_alpha(t.text2, 0.45),
        );
    }
}

fn viewport_of(tab: Tab) -> Rect {
    let top = TABS_H + 1.0;
    match tab {
        Tab::General | Tab::Equalizer => Rect::new(0.0, top, CLIENT_W, CLIENT_H - top),
        _ => Rect::new(
            0.0,
            top + HINT_H,
            CLIENT_W,
            CLIENT_H - top - HINT_H - FOOTER_H,
        ),
    }
}

fn pass(st: &State, v: &View, scroll: f32, c: Option<&Canvas>) -> Layout {
    let t = st.theme;
    let viewport = viewport_of(v.tab);
    let mut p = Page {
        c,
        t,
        v,
        items: Vec::new(),
        tops: Vec::new(),
        viewport,
        oy: viewport.y - scroll,
    };
    if let Some(c) = c {
        c.clear(t.bg);
    }
    p.tabs();
    if v.tab.flow().is_some() {
        p.hint();
    }
    if let Some(c) = c {
        c.push_clip(viewport);
    }
    let (content_h, rows) = match v.tab.flow() {
        Some(flow) => p.devices(st, flow),
        None if v.tab == Tab::Equalizer => (p.equalizer(st), Vec::new()),
        None => (p.general(st), Vec::new()),
    };
    if let Some(c) = c {
        c.pop_clip();
    }
    p.scrollbar(content_h, scroll);
    if v.tab.flow().is_some() {
        p.footer(st.config.general.show_not_present);
    }
    Layout {
        items: p.items,
        rows,
        viewport,
        scroll,
        max_scroll: (content_h - viewport.h).max(0.0),
        tops: p.tops,
    }
}

/// Lays the page out (and draws it when given a canvas) with the scroll
/// position clamped to the content.
fn build(st: &State, v: &View, c: Option<&Canvas>) -> Layout {
    let probe = pass(st, v, v.scroll, None);
    let scroll = v.scroll.clamp(0.0, probe.max_scroll);
    if c.is_none() && scroll == v.scroll {
        return probe;
    }
    pass(st, v, scroll, c)
}

fn hit_at(l: &Layout, x: f32, y: f32) -> Hit {
    l.items
        .iter()
        .rev()
        .find(|it| it.rect.contains(x, y) && (!it.scrolls || l.viewport.contains(x, y)))
        .map_or(Hit::None, |it| it.hit)
}

/// Renders a tab off screen for the README images. `device` opens the style picker of that
/// device, or picks the output on the Equalizer tab.
pub fn render(st: &State, tab: Tab, dpi: u32, device: Option<usize>) -> Option<Shot> {
    let eq_tab = tab == Tab::Equalizer;
    let view = View {
        tab,
        scroll: 0.0,
        hover: Hit::None,
        pressed: Hit::None,
        picker: device.filter(|_| !eq_tab),
        editing: None,
        autostart: false,
        eq_device: device.filter(|_| eq_tab),
    };
    let (w, h) = (px(CLIENT_W, dpi), px(CLIENT_H, dpi));
    gfx::render_offscreen(w as u32, h as u32, dpi, |c| {
        build(st, &view, Some(c));
    })
}

// ---- window state --------------------------------------------------------------------

struct Edit {
    hwnd: HWND,
    index: usize,
    field: Field,
    font: HFONT,
    brush: HBRUSH,
    original: String,
    dark: bool,
}

struct Win {
    hwnd: Cell<HWND>,
    surface: RefCell<Option<Surface>>,
    tab: Cell<Tab>,
    scroll: Cell<f32>,
    hover: Cell<Hit>,
    pressed: Cell<Hit>,
    picker: Cell<Option<usize>>,
    edit: RefCell<Option<Edit>>,
    autostart: Cell<bool>,
    eq_device: Cell<Option<usize>>,
    dark: Cell<Option<bool>>,
    tracking: Cell<bool>,
    registered: Cell<bool>,
}

thread_local! {
    static W: Win = Win {
        hwnd: Cell::new(HWND::default()),
        surface: RefCell::new(None),
        tab: Cell::new(Tab::Outputs),
        scroll: Cell::new(0.0),
        hover: Cell::new(Hit::None),
        pressed: Cell::new(Hit::None),
        picker: Cell::new(None),
        edit: RefCell::new(None),
        autostart: Cell::new(false),
        eq_device: Cell::new(None),
        dark: Cell::new(None),
        tracking: Cell::new(false),
        registered: Cell::new(false),
    };
}

fn current_view(w: &Win) -> View {
    View {
        tab: w.tab.get(),
        scroll: w.scroll.get(),
        hover: w.hover.get(),
        pressed: w.pressed.get(),
        picker: w.picker.get(),
        editing: w.edit.borrow().as_ref().map(|e| (e.index, e.field)),
        autostart: w.autostart.get(),
        eq_device: w.eq_device.get(),
    }
}

fn layout_now() -> Option<Layout> {
    let app = app::try_app()?;
    let view = W.with(current_view);
    Some(app.read(|st| build(st, &view, None)))
}

fn px(dips: f32, dpi: u32) -> i32 {
    (dips * dpi as f32 / 96.0).round() as i32
}

fn dips(hwnd: HWND, x: i32, y: i32) -> (f32, f32) {
    let dpi = sys::dpi_of_window(hwnd).max(96) as f32;
    (x as f32 * 96.0 / dpi, y as f32 * 96.0 / dpi)
}

fn invalidate(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn window() -> Option<HWND> {
    let hwnd = W.with(|w| w.hwnd.get());
    (!hwnd.0.is_null()).then_some(hwnd)
}

fn is_visible() -> bool {
    window().is_some_and(|h| unsafe { IsWindowVisible(h).as_bool() })
}

// ---- public API ----------------------------------------------------------------------

/// Shows the settings window on the given tab, creating it on first use.
pub fn open(tab: Tab) {
    let Some(hwnd) = ensure_window() else { return };
    finish_edit(false);
    W.with(|w| {
        w.tab.set(tab);
        w.scroll.set(0.0);
        w.picker.set(None);
        w.hover.set(Hit::None);
        w.pressed.set(Hit::None);
        w.autostart.set(sys::autostart_enabled());
    });
    if let Some(app) = app::try_app() {
        app.refresh_eq_probe();
    }
    apply_theme(hwnd);
    unsafe {
        let cmd = if IsIconic(hwnd).as_bool() {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        let _ = ShowWindow(hwnd, cmd);
    }
    invalidate(hwnd);
    grab_foreground(hwnd);
}

/// Opens the Equalizer tab on this output (by config index), or on the default output.
pub fn open_equalizer(output: Option<usize>) {
    W.with(|w| w.eq_device.set(output));
    open(Tab::Equalizer);
}

/// The app state changed (config, devices, volume, theme): repaint if shown.
pub fn on_change() {
    let Some(hwnd) = window() else { return };
    if !is_visible() {
        return;
    }
    W.with(|w| w.autostart.set(sys::autostart_enabled()));
    apply_theme(hwnd);

    if let (Some(app), Some(flow)) = (app::try_app(), W.with(|w| w.tab.get()).flow()) {
        let count = app.read(|st| st.config.devices(flow).len());
        if W.with(|w| w.picker.get()).is_some_and(|i| i >= count) {
            W.with(|w| w.picker.set(None));
        }
        let stale = W.with(|w| w.edit.borrow().as_ref().is_some_and(|e| e.index >= count));
        if stale {
            finish_edit(false);
        }
    }
    invalidate(hwnd);
}

pub fn destroy() {
    finish_edit(false);
    let hwnd = W.with(|w| {
        *w.surface.borrow_mut() = None;
        w.hwnd.replace(HWND::default())
    });
    if !hwnd.0.is_null() {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

// ---- window --------------------------------------------------------------------------

fn apply_theme(hwnd: HWND) {
    let Some(app) = app::try_app() else { return };
    let dark = app.read(|st| st.theme.dark);
    if W.with(|w| w.dark.replace(Some(dark))) != Some(dark) {
        sys::set_dark_titlebar(hwnd, dark);
    }
}

fn ensure_window() -> Option<HWND> {
    if let Some(hwnd) = window() {
        return Some(hwnd);
    }
    if !W.with(|w| w.registered.get()) {
        if !sys::register_class(CLASS, Some(settings_proc), WNDCLASS_STYLES(0), true) {
            return None;
        }
        W.with(|w| w.registered.set(true));
    }

    let mut cursor = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut cursor);
    }
    let monitor = sys::monitor_at(cursor);
    let dpi = monitor.dpi.max(96);
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
    let ex_style = WINDOW_EX_STYLE(0);
    let mut frame = RECT {
        left: 0,
        top: 0,
        right: px(CLIENT_W, dpi),
        bottom: px(CLIENT_H, dpi),
    };
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut frame, style, false, ex_style, dpi);
    }
    let (width, height) = (frame.right - frame.left, frame.bottom - frame.top);
    let work = monitor.work;
    let x = work.left + (work.right - work.left - width) / 2;
    let y = work.top + (work.bottom - work.top - height) / 2;

    let class = sys::wide(CLASS);
    let title = sys::wide("audio-switcher \u{2013} Settings");
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            sys::pcwstr(&class),
            sys::pcwstr(&title),
            style,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(sys::hinstance()),
            None,
        )
    }
    .ok()?;
    W.with(|w| w.hwnd.set(hwnd));
    Some(hwnd)
}

fn grab_foreground(hwnd: HWND) {
    unsafe {
        let _ = SetForegroundWindow(hwnd);
        if GetForegroundWindow() != hwnd {
            let foreground = GetForegroundWindow();
            let theirs = GetWindowThreadProcessId(foreground, None);
            let ours = GetCurrentThreadId();
            if theirs != 0 && theirs != ours && AttachThreadInput(ours, theirs, true).as_bool() {
                let _ = SetForegroundWindow(hwnd);
                let _ = AttachThreadInput(ours, theirs, false);
            }
        }
        // Being the foreground window does not guarantee sitting above the other
        // top-level windows, so always raise explicitly.
        let _ = SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        if GetForegroundWindow() != hwnd {
            // Activation was refused: still show the window above the others instead of
            // leaving it hidden behind the foreground application.
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
            let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
        }
    }
}

fn hide(hwnd: HWND) {
    finish_edit(false);
    W.with(|w| {
        w.picker.set(None);
        w.hover.set(Hit::None);
        w.pressed.set(Hit::None);
        *w.surface.borrow_mut() = None;
    });
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

fn on_paint(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let dpi = sys::dpi_of_window(hwnd);
        let complete = match app::try_app() {
            Some(app) => {
                let view = W.with(current_view);
                app.read(|st| {
                    W.with(|w| {
                        let mut slot = w.surface.borrow_mut();
                        let surface = slot.get_or_insert_with(|| Surface::new(hwnd));
                        surface.paint(hdc, dpi, |c| {
                            build(st, &view, Some(c));
                        })
                    })
                })
            }
            None => true,
        };
        let _ = EndPaint(hwnd, &ps);
        if !complete {
            invalidate(hwnd);
        }
    }
}

// ---- input ---------------------------------------------------------------------------

fn set_hover(hwnd: HWND, hit: Hit) {
    if W.with(|w| w.hover.replace(hit)) != hit {
        invalidate(hwnd);
    }
}

fn refresh_hover(hwnd: HWND) {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
        let _ = ScreenToClient(hwnd, &mut pt);
    }
    let (x, y) = dips(hwnd, pt.x, pt.y);
    let hit = layout_now().map_or(Hit::None, |l| hit_at(&l, x, y));
    set_hover(hwnd, hit);
}

fn on_mouse_move(hwnd: HWND, lp: LPARAM) {
    if !W.with(|w| w.tracking.replace(true)) {
        let mut track = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        unsafe {
            let _ = TrackMouseEvent(&mut track);
        }
    }
    let (x, y) = dips(hwnd, sys::get_x(lp.0), sys::get_y(lp.0));
    if let Hit::EqBand(band) = W.with(|w| w.pressed.get()) {
        drag_band(band, y);
        return;
    }
    let hit = layout_now().map_or(Hit::None, |l| hit_at(&l, x, y));
    set_hover(hwnd, hit);
}

/// Sets an equalizer band of the shown output from the pointer position.
fn drag_band(band: usize, y: f32) {
    let Some(app) = app::try_app() else { return };
    let Some(l) = layout_now() else { return };
    let Some(item) = l.items.iter().find(|it| it.hit == Hit::EqBand(band)) else {
        return;
    };
    let gain = eq::snap(ui::vslider_value_at(item.rect, y) * eq::MAX_GAIN);
    let chosen = W.with(|w| w.eq_device.get());
    let Some(ci) = app.read(|st| eq_index(st, chosen)) else {
        return;
    };
    let unchanged = app.read(|st| {
        st.config.outputs[ci]
            .eq
            .as_ref()
            .is_some_and(|e| e.enabled && eq::normalize(&e.bands)[band] == gain)
    });
    if unchanged {
        return;
    }
    W.with(|w| w.eq_device.set(Some(ci)));
    app.update_config_live(move |c| {
        let Some(d) = c.outputs.get_mut(ci) else {
            return;
        };
        let e = d.eq.get_or_insert_with(EqCfg::default);
        let mut bands = eq::normalize(&e.bands);
        bands[band] = gain;
        e.bands = bands.to_vec();
        e.enabled = true;
    });
}

fn on_button_down(hwnd: HWND, lp: LPARAM) {
    finish_edit(true);
    let (x, y) = dips(hwnd, sys::get_x(lp.0), sys::get_y(lp.0));
    let hit = layout_now().map_or(Hit::None, |l| hit_at(&l, x, y));
    W.with(|w| w.pressed.set(hit));
    if hit != Hit::None {
        unsafe {
            SetCapture(hwnd);
        }
    }
    if let Hit::EqBand(band) = hit {
        drag_band(band, y);
    }
    invalidate(hwnd);
}

fn on_button_up(hwnd: HWND, lp: LPARAM) {
    let pressed = W.with(|w| w.pressed.replace(Hit::None));
    unsafe {
        let _ = ReleaseCapture();
    }
    if let Some(app) = app::try_app() {
        app.flush_config();
    }
    let (x, y) = dips(hwnd, sys::get_x(lp.0), sys::get_y(lp.0));
    let hit = layout_now().map_or(Hit::None, |l| hit_at(&l, x, y));
    set_hover(hwnd, hit);
    invalidate(hwnd);
    if pressed != Hit::None && pressed == hit {
        activate(hwnd, hit);
    }
}

fn scroll_by(hwnd: HWND, delta: f32) {
    let Some(l) = layout_now() else { return };
    let to = (l.scroll + delta).clamp(0.0, l.max_scroll);
    W.with(|w| w.scroll.set(to));
    invalidate(hwnd);
    refresh_hover(hwnd);
}

fn scroll_to(hwnd: HWND, to: f32) {
    let Some(l) = layout_now() else { return };
    W.with(|w| w.scroll.set(to.clamp(0.0, l.max_scroll)));
    invalidate(hwnd);
    refresh_hover(hwnd);
}

fn on_key(hwnd: HWND, vk: u16) {
    let page = layout_now().map_or(200.0, |l| (l.viewport.h - 40.0).max(80.0));
    match vk {
        v if v == VK_ESCAPE.0 => {
            if W.with(|w| w.picker.replace(None)).is_some() {
                invalidate(hwnd);
            } else {
                hide(hwnd);
            }
        }
        v if v == VK_NEXT.0 => scroll_by(hwnd, page),
        v if v == VK_PRIOR.0 => scroll_by(hwnd, -page),
        v if v == VK_DOWN.0 => scroll_by(hwnd, 48.0),
        v if v == VK_UP.0 => scroll_by(hwnd, -48.0),
        v if v == VK_HOME.0 => scroll_to(hwnd, 0.0),
        v if v == VK_END.0 => scroll_to(hwnd, f32::MAX),
        _ => {}
    }
}

fn set_tab(hwnd: HWND, tab: Tab) {
    finish_edit(true);
    W.with(|w| {
        w.tab.set(tab);
        w.scroll.set(0.0);
        w.picker.set(None);
    });
    invalidate(hwnd);
    refresh_hover(hwnd);
}

fn activate(hwnd: HWND, hit: Hit) {
    let Some(app) = app::try_app() else { return };
    let Some(layout) = layout_now() else { return };
    let tab = W.with(|w| w.tab.get());
    let flow = tab.flow();
    let row_of = |i: usize| layout.rows.get(i).cloned();

    match hit {
        Hit::None => {}
        Hit::Tab(t) => set_tab(hwnd, t),
        Hit::Check(i) => {
            let (Some(flow), Some(row)) = (flow, row_of(i)) else {
                return;
            };
            W.with(|w| w.picker.set(None));
            match (row.cfg_index, row.id) {
                (Some(ci), _) => app.update_config(move |c| {
                    rows::deselect(c.devices_mut(flow), ci);
                }),
                (None, Some(id)) => {
                    let name = row.name;
                    app.update_config(move |c| rows::select(c.devices_mut(flow), &id, &name));
                }
                (None, None) => {}
            }
        }
        Hit::Chip(i) => {
            if let Some(ci) = row_of(i).and_then(|r| r.cfg_index) {
                let open = W.with(|w| w.picker.get()) == Some(ci);
                W.with(|w| w.picker.set((!open).then_some(ci)));
                if !open {
                    ensure_visible(hwnd, ci);
                }
                invalidate(hwnd);
            }
        }
        Hit::Edit(i) => {
            if let Some(ci) = row_of(i).and_then(|r| r.cfg_index) {
                start_edit(hwnd, ci, Field::Alias);
            }
        }
        Hit::Code(i) => {
            if let Some(ci) = row_of(i).and_then(|r| r.cfg_index) {
                start_edit(hwnd, ci, Field::Code);
            }
        }
        Hit::Up(i) | Hit::Down(i) => {
            let (Some(flow), Some(ci)) = (flow, row_of(i).and_then(|r| r.cfg_index)) else {
                return;
            };
            W.with(|w| w.picker.set(None));
            let up = matches!(hit, Hit::Up(_));
            app.update_config(move |c| {
                let list = c.devices_mut(flow);
                if up {
                    rows::move_up(list, ci);
                } else {
                    rows::move_down(list, ci);
                }
            });
        }
        Hit::PickIcon(i, cell) => {
            if let (Some(flow), Some(ci)) = (flow, row_of(i).and_then(|r| r.cfg_index)) {
                let key = rows::icon_key_for_cell(cell);
                app.update_config(move |c| rows::set_icon(c.devices_mut(flow), ci, key));
            }
        }
        Hit::PickColor(i, cell) => {
            if let (Some(flow), Some(ci)) = (flow, row_of(i).and_then(|r| r.cfg_index)) {
                let color = rows::color_for_cell(cell);
                app.update_config(move |c| rows::set_color(c.devices_mut(flow), ci, &color));
            }
        }
        Hit::ShowNotPresent => app.update_config(|c| {
            c.general.show_not_present = !c.general.show_not_present;
        }),
        Hit::Role(i) => {
            let Some(role) = Role::ALL.get(i).copied() else {
                return;
            };
            app.update_config(move |c| {
                let current = c.roles();
                let wanted: Vec<Role> = Role::ALL
                    .iter()
                    .copied()
                    .filter(|r| (*r == role) != current.contains(r))
                    .collect();
                if !wanted.is_empty() {
                    c.set_roles(&wanted);
                }
            });
        }
        Hit::Autostart => app.toggle_autostart(),
        Hit::Promote => {
            app.update_config(|c| {
                c.general.promote_tray_icons = !c.general.promote_tray_icons;
            });
            let on = app.read(|st| st.config.general.promote_tray_icons);
            if on && app.config_path().is_some() {
                if let Some(exe) = sys::exe_path() {
                    sys::promote_tray_icons(&exe);
                }
            }
        }
        Hit::OpenConfig => {
            if let Some(path) = app.config_path() {
                let _ = Command::new("notepad.exe").arg(path).spawn();
            }
        }
        Hit::OpenFolder => {
            if let Some(dir) = app
                .config_path()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            {
                sys::shell_open(&dir.to_string_lossy());
            }
        }
        Hit::OpenSound => sys::shell_open("ms-settings:sound"),
        Hit::OpenGithub => sys::shell_open(REPO_URL),
        Hit::EqDevice(i) => {
            W.with(|w| w.eq_device.set(Some(i)));
            invalidate(hwnd);
        }
        Hit::EqToggle => {
            let chosen = W.with(|w| w.eq_device.get());
            let Some(ci) = app.read(|st| eq_index(st, chosen)) else {
                return;
            };
            W.with(|w| w.eq_device.set(Some(ci)));
            app.update_config(move |c| {
                if let Some(d) = c.outputs.get_mut(ci) {
                    match &mut d.eq {
                        Some(e) => e.enabled = !e.enabled,
                        None => d.eq = Some(EqCfg::default()),
                    }
                }
            });
        }
        Hit::EqPreset(p) => {
            let chosen = W.with(|w| w.eq_device.get());
            let (Some(ci), Some(preset)) =
                (app.read(|st| eq_index(st, chosen)), eq::PRESETS.get(p))
            else {
                return;
            };
            W.with(|w| w.eq_device.set(Some(ci)));
            let bands = preset.gains.to_vec();
            app.update_config(move |c| {
                if let Some(d) = c.outputs.get_mut(ci) {
                    d.eq = Some(EqCfg {
                        enabled: true,
                        bands,
                    });
                }
            });
        }
        Hit::EqBand(_) => {}
        Hit::EqDownload => sys::shell_open(eq::DOWNLOAD_URL),
        Hit::EqSelector => {
            if let Some(install) = app.read(|st| st.eq.install.clone()) {
                sys::shell_run_as_admin(&install.device_selector().to_string_lossy());
            }
        }
        Hit::EqEditor => {
            if let Some(install) = app.read(|st| st.eq.install.clone()) {
                sys::shell_open(&install.editor().to_string_lossy());
            }
        }
    }
}

/// Scrolls so that the selected row with this config index is fully shown,
/// together with its style picker when that is open.
fn ensure_visible(hwnd: HWND, ci: usize) {
    let Some(l) = layout_now() else { return };
    let Some(&(_, top)) = l.tops.iter().find(|(i, _)| *i == ci) else {
        return;
    };
    let open = W.with(|w| w.picker.get()) == Some(ci);
    let bottom = top + SEL_H + if open { PICKER_H } else { 0.0 };
    let mut scroll = l.scroll;
    if top < l.viewport.y {
        scroll -= l.viewport.y - top + 8.0;
    } else if bottom > l.viewport.bottom() {
        scroll += (bottom - l.viewport.bottom() + 8.0).min(top - l.viewport.y - 4.0);
    }
    W.with(|w| w.scroll.set(scroll.clamp(0.0, l.max_scroll)));
    invalidate(hwnd);
}

// ---- text editing --------------------------------------------------------------------

fn start_edit(hwnd: HWND, ci: usize, field: Field) {
    finish_edit(true);
    let Some(app) = app::try_app() else { return };
    let Some(flow) = W.with(|w| w.tab.get()).flow() else {
        return;
    };
    let current = app.read(|st| {
        st.config.devices(flow).get(ci).map(|d| {
            let value = match field {
                Field::Alias => d.alias.clone(),
                Field::Code => d.short.clone(),
            };
            (value, st.theme.dark)
        })
    });
    let Some((value, dark)) = current else { return };
    // The tray code lives in the style picker, which has to stay open; the alias replaces it.
    W.with(|w| {
        w.picker.set(match field {
            Field::Alias => None,
            Field::Code => Some(ci),
        });
    });
    ensure_visible(hwnd, ci);
    let Some(layout) = layout_now() else { return };
    let Some(&(_, top)) = layout.tops.iter().find(|(i, _)| *i == ci) else {
        return;
    };
    let (spot, limit, cue, style, subclass) = match field {
        Field::Alias => (
            Rect::new(116.0, top + 20.0, 300.0, 20.0),
            60,
            "Alias (empty = device name)",
            0,
            SUBCLASS_ALIAS,
        ),
        Field::Code => {
            let b = code_box(top + SEL_H);
            (
                Rect::new(b.x + 8.0, b.y + 6.0, b.w - 16.0, 20.0),
                icons::CODE_LEN,
                "Auto",
                ES_UPPERCASE,
                SUBCLASS_CODE,
            )
        }
    };
    if top < layout.viewport.y || spot.bottom() + 6.0 > layout.viewport.bottom() {
        return;
    }

    let dpi = sys::dpi_of_window(hwnd);
    let text = sys::wide(&value);
    let cue = sys::wide(cue);
    unsafe {
        let font = CreateFontW(
            -px(14.0, dpi),
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI Variable Text"),
        );
        let fill = if dark { 0x001E1E1E } else { 0x00FFFFFF };
        let brush = CreateSolidBrush(COLORREF(fill));
        let created = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            sys::pcwstr(&text),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL | style),
            px(spot.x, dpi),
            px(spot.y, dpi),
            px(spot.w, dpi),
            px(spot.h, dpi),
            Some(hwnd),
            None,
            Some(sys::hinstance()),
            None,
        );
        let Ok(edit) = created else {
            let _ = DeleteObject(font.into());
            let _ = DeleteObject(brush.into());
            return;
        };
        SendMessageW(
            edit,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
        SendMessageW(edit, EM_LIMITTEXT, Some(WPARAM(limit)), Some(LPARAM(0)));
        SendMessageW(
            edit,
            EM_SETCUEBANNER,
            Some(WPARAM(1)),
            Some(LPARAM(cue.as_ptr() as isize)),
        );
        let _ = SetWindowSubclass(edit, Some(edit_proc), subclass, hwnd.0 as usize);
        W.with(|w| {
            *w.edit.borrow_mut() = Some(Edit {
                hwnd: edit,
                index: ci,
                field,
                font,
                brush,
                original: value,
                dark,
            });
        });
        let _ = SetFocus(Some(edit));
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
    }
    invalidate(hwnd);
}

/// Ends the text edit and, when `commit` is set, stores a changed value.
/// Safe to call when nothing is being edited.
fn finish_edit(commit: bool) {
    let Some(edit) = W.with(|w| w.edit.borrow_mut().take()) else {
        return;
    };
    let parent = window();
    let mut text = String::new();
    unsafe {
        if commit {
            let mut buf = [0u16; 128];
            let n = GetWindowTextW(edit.hwnd, &mut buf);
            text = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
        }
        let subclass = match edit.field {
            Field::Alias => SUBCLASS_ALIAS,
            Field::Code => SUBCLASS_CODE,
        };
        let _ = RemoveWindowSubclass(edit.hwnd, Some(edit_proc), subclass);
        let _ = DestroyWindow(edit.hwnd);
        let _ = DeleteObject(edit.font.into());
        let _ = DeleteObject(edit.brush.into());
        if let Some(parent) = parent {
            let _ = SetFocus(Some(parent));
            invalidate(parent);
        }
    }
    let text = match edit.field {
        Field::Alias => text.trim().to_owned(),
        Field::Code => icons::normalize_short(&text),
    };
    if !commit || text == edit.original {
        return;
    }
    let (Some(app), Some(flow)) = (app::try_app(), W.with(|w| w.tab.get()).flow()) else {
        return;
    };
    let (index, field) = (edit.index, edit.field);
    app.update_config(move |c| {
        let list = c.devices_mut(flow);
        match field {
            Field::Alias => rows::set_alias(list, index, &text),
            Field::Code => rows::set_short(list, index, &text),
        }
    });
}

unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    parent: usize,
) -> LRESULT {
    let parent_hwnd = HWND(parent as *mut _);
    match msg {
        WM_CHAR if wp.0 == 13 || wp.0 == 27 => return LRESULT(0),
        // A tray code takes letters and digits only; control keys such as Backspace pass.
        WM_CHAR
            if id == SUBCLASS_CODE
                && wp.0 >= 32
                && !u32::try_from(wp.0)
                    .ok()
                    .and_then(char::from_u32)
                    .is_some_and(|c| c.is_ascii_alphanumeric()) =>
        {
            return LRESULT(0);
        }
        WM_KEYDOWN if wp.0 == VK_RETURN.0 as usize => {
            let _ = PostMessageW(Some(parent_hwnd), WM_EDIT_DONE, WPARAM(1), LPARAM(0));
            return LRESULT(0);
        }
        WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => {
            let _ = PostMessageW(Some(parent_hwnd), WM_EDIT_DONE, WPARAM(0), LPARAM(0));
            return LRESULT(0);
        }
        WM_KILLFOCUS => {
            let _ = PostMessageW(Some(parent_hwnd), WM_EDIT_DONE, WPARAM(1), LPARAM(0));
        }
        WM_NCDESTROY => {
            let _ = RemoveWindowSubclass(hwnd, Some(edit_proc), id);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

// ---- window procedure ----------------------------------------------------------------

unsafe extern "system" fn settings_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            on_paint(hwnd);
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEMOVE => {
            on_mouse_move(hwnd, lp);
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            W.with(|w| w.tracking.set(false));
            if W.with(|w| w.pressed.get()) == Hit::None {
                set_hover(hwnd, Hit::None);
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            on_button_down(hwnd, lp);
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            on_button_up(hwnd, lp);
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            finish_edit(true);
            let notches = ((wp.0 >> 16) & 0xFFFF) as u16 as i16 as f32 / 120.0;
            scroll_by(hwnd, -notches * 64.0);
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            on_key(hwnd, wp.0 as u16);
            return LRESULT(0);
        }
        WM_SETCURSOR if (lp.0 & 0xFFFF) == 1 && W.with(|w| w.hover.get()) != Hit::None => {
            if let Ok(hand) = LoadCursorW(None, IDC_HAND) {
                SetCursor(Some(hand));
                return LRESULT(1);
            }
        }
        WM_EDIT_DONE => {
            finish_edit(wp.0 != 0);
            return LRESULT(0);
        }
        WM_CTLCOLOREDIT => {
            let style = W.with(|w| w.edit.borrow().as_ref().map(|e| (e.brush, e.dark)));
            if let Some((brush, dark)) = style {
                let hdc = HDC(wp.0 as *mut _);
                SetTextColor(hdc, COLORREF(if dark { 0x00FFFFFF } else { 0x001A1A1A }));
                SetBkColor(hdc, COLORREF(if dark { 0x001E1E1E } else { 0x00FFFFFF }));
                return LRESULT(brush.0 as isize);
            }
        }
        WM_DPICHANGED => {
            finish_edit(true);
            let r = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            invalidate(hwnd);
            return LRESULT(0);
        }
        WM_CLOSE => {
            hide(hwnd);
            return LRESULT(0);
        }
        WM_ACTIVATE if (wp.0 & 0xFFFF) != 0 => {
            if let Some(app) = app::try_app() {
                app.refresh_eq_probe();
            }
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}
