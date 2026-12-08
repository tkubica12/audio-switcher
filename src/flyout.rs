//! The flyout: a compact borderless window next to the tray that lists the devices the user
//! picked, makes one the default with a single click and sets volume and mute.
//!
//! The window is created once at startup and only shown and hidden afterwards, so it opens
//! instantly. All drawing goes through Direct2D in DIPs; the layout is recomputed from the
//! application state for every paint and every mouse event, which is cheap for a handful of rows.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWINDOWATTRIBUTE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, ScreenToClient, UpdateWindow, PAINTSTRUCT,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB,
    VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::{pct, try_app, version, App, State};
use crate::audio::Flow;
use crate::eq;
use crate::gfx::{
    gfx, hex, render_offscreen, rgba, with_alpha, Align, Canvas, Rect, Shot, Surface,
};
use crate::model::Slot;
use crate::settings::{self, Tab};
use crate::sys;
use crate::theme::Theme;
use crate::ui::{
    self, Touch, FONT_BODY, FONT_SMALL, FONT_SMALL_BOLD, FONT_TITLE, G_EJECT, G_EQ, G_MUTE,
    G_SETTINGS, G_VOLUME,
};

const CLASS: &str = "AudioSwitcherFlyout";

// Geometry in DIPs.
const W: f32 = 344.0;
const PAD: f32 = 8.0;
const HEADER_H: f32 = 30.0;
const CUR_H: f32 = 78.0;
const ROW_H: f32 = 40.0;
const GAP: f32 = 2.0;
const SECTION_GAP: f32 = 8.0;
const FOOT_H: f32 = 44.0;
const BANNER_H: f32 = 28.0;
const EMPTY_H: f32 = 44.0;
const MARGIN: f32 = 12.0;

const TIMER_WATCH: usize = 1;
const TIMER_DRAG: usize = 2;
const WATCH_MS: u32 = 200;
const DRAG_MS: u32 = 70;
const WHEEL_STEP: f32 = 0.02;
const REOPEN_GUARD: Duration = Duration::from_millis(350);
const WATCH_GRACE: Duration = Duration::from_millis(600);

/// Where the user asked for the flyout.
#[derive(Clone, Copy)]
pub enum Anchor {
    /// A mouse click on our tray icon at this screen position; its height says which half.
    Icon { point: POINT },
    /// No position to go by (key press, second launch, error notice): next to the tray.
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    None,
    Row(Flow, usize),
    Slider(Flow, usize),
    Mute(Flow, usize),
    /// The equalizer of the output with this config index.
    Eq(usize),
    /// Drop the Bluetooth connection of the device in this row.
    Disconnect(Flow, usize),
    Settings,
    Sound,
    Empty(Flow),
}

#[derive(Clone, Copy)]
enum Edge {
    Bottom,
    Top,
    Left,
    Right,
}

/// Where the flyout sits relative to the taskbar; kept so it can resize in place.
#[derive(Clone, Copy)]
struct Placement {
    work: RECT,
    anchor: RECT,
    edge: Edge,
    dpi: u32,
}

struct Drag {
    id: String,
    rect: Rect,
    value: f32,
    sent: Option<f32>,
    last_send: Option<Instant>,
}

struct Fly {
    hwnd: Cell<HWND>,
    surface: RefCell<Option<Surface>>,
    visible: Cell<bool>,
    hover: Cell<Hit>,
    pressed: Cell<Hit>,
    focus: Cell<Hit>,
    drag: RefCell<Option<Drag>>,
    shown_at: Cell<Option<Instant>>,
    deactivated_at: Cell<Option<Instant>>,
    place: Cell<Option<Placement>>,
    tracking: Cell<bool>,
    applied: Cell<(i32, i32, i32, i32)>,
    /// The flow of the tray icon that opened the flyout: where the keyboard acts by default.
    opened_from: Cell<Option<Flow>>,
}

impl Fly {
    fn new() -> Fly {
        Fly {
            hwnd: Cell::new(HWND::default()),
            surface: RefCell::new(None),
            visible: Cell::new(false),
            hover: Cell::new(Hit::None),
            pressed: Cell::new(Hit::None),
            focus: Cell::new(Hit::None),
            drag: RefCell::new(None),
            shown_at: Cell::new(None),
            deactivated_at: Cell::new(None),
            place: Cell::new(None),
            tracking: Cell::new(false),
            applied: Cell::new((0, 0, 0, 0)),
            opened_from: Cell::new(None),
        }
    }
}

thread_local! {
    static FLY: Fly = Fly::new();
}

fn fly<R>(f: impl FnOnce(&Fly) -> R) -> R {
    FLY.with(f)
}

fn hwnd() -> HWND {
    fly(|f| f.hwnd.get())
}

fn px(dip: f32, dpi: u32) -> i32 {
    (dip * dpi as f32 / 96.0).round() as i32
}

// ---- layout ------------------------------------------------------------------------------------

struct RowBox {
    flow: Flow,
    index: usize,
    rect: Rect,
    expanded: bool,
    connected: bool,
    selectable: bool,
    status: String,
    connecting: bool,
    failed: bool,
    mute: Rect,
    slider: Rect,
    pct: Rect,
    /// The equalizer button: its rect, the output's config index and whether it is on.
    eq: Option<(Rect, usize, bool)>,
    /// The Bluetooth disconnect button of a connected Bluetooth device.
    disconnect: Option<Rect>,
}

struct Layout {
    height: f32,
    headers: Vec<(Flow, Rect)>,
    rows: Vec<RowBox>,
    empties: Vec<(Flow, Rect)>,
    banner: Option<Rect>,
    sep_y: f32,
    footer: Rect,
    version: Rect,
    settings: Rect,
    sound: Rect,
}

fn layout(st: &State) -> Layout {
    let inner = W - 2.0 * PAD;
    let mut y = PAD;
    let mut headers = Vec::new();
    let mut rows = Vec::new();
    let mut empties = Vec::new();
    for flow in Flow::ALL {
        let view = st.view(flow);
        headers.push((flow, Rect::new(PAD, y, inner, HEADER_H)));
        y += HEADER_H;
        let mut any = false;
        for (index, slot) in view.rows().enumerate() {
            any = true;
            let expanded = view.is_current(slot) && slot.volume.is_some();
            let h = if expanded { CUR_H } else { ROW_H };
            let rect = Rect::new(PAD, y, inner, h);
            let (mute, slider, pct) = if expanded {
                let line = rect.y + 48.0;
                let pct = Rect::new(rect.right() - 10.0 - 44.0, line, 44.0, 28.0);
                let mute = Rect::new(rect.x + 10.0, line, 28.0, 28.0);
                let left = rect.x + 42.0;
                (mute, Rect::new(left, line, pct.x - 4.0 - left, 28.0), pct)
            } else {
                (Rect::default(), Rect::default(), Rect::default())
            };
            let eq = match slot.cfg_index {
                Some(ci) if expanded && flow == Flow::Render && st.eq.installed() => {
                    let on = eq::active(st.config.outputs.get(ci).and_then(|d| d.eq.as_ref()));
                    let r = Rect::new(rect.right() - 10.0 - 28.0, rect.y + 12.0, 28.0, 28.0);
                    Some((r, ci, on.is_some()))
                }
                _ => None,
            };
            let disconnect = (slot.is_connected() && slot.can_disconnect).then(|| {
                if expanded {
                    let shift = if eq.is_some() { 32.0 } else { 0.0 };
                    Rect::new(
                        rect.right() - 10.0 - 28.0 - shift,
                        rect.y + 12.0,
                        28.0,
                        28.0,
                    )
                } else {
                    Rect::new(rect.right() - 8.0 - 28.0, rect.y + 6.0, 28.0, 28.0)
                }
            });
            rows.push(RowBox {
                flow,
                index,
                rect,
                expanded,
                connected: slot.is_connected(),
                selectable: slot.selectable()
                    && !slot
                        .id
                        .as_deref()
                        .is_some_and(|id| st.reconnect.connecting(id)),
                status: slot
                    .id
                    .as_deref()
                    .and_then(|id| st.reconnect.status(id, Instant::now()))
                    .unwrap_or_else(|| slot.status().into()),
                connecting: slot
                    .id
                    .as_deref()
                    .is_some_and(|id| st.reconnect.connecting(id)),
                failed: slot.id.as_deref().is_some_and(|id| st.reconnect.failed(id)),
                mute,
                slider,
                pct,
                eq,
                disconnect,
            });
            y += h + GAP;
        }
        if any {
            y -= GAP;
        } else {
            empties.push((flow, Rect::new(PAD, y, inner, EMPTY_H)));
            y += EMPTY_H;
        }
        y += SECTION_GAP;
    }
    let banner = st.banner().map(|_| {
        let r = Rect::new(PAD, y, inner, BANNER_H);
        y += BANNER_H + 4.0;
        r
    });
    let sep_y = y;
    y += 1.0;
    let footer = Rect::new(0.0, y, W, FOOT_H);
    let button_y = y + (FOOT_H - 32.0) / 2.0;
    let settings_w = ui::button_width(Some(G_SETTINGS), "Settings");
    let sound_w = ui::button_width(Some(G_VOLUME), "Sound settings");
    let settings = Rect::new(W - PAD - settings_w, button_y, settings_w, 32.0);
    let sound = Rect::new(settings.x - 4.0 - sound_w, button_y, sound_w, 32.0);
    let version = Rect::new(PAD + 10.0, y, 80.0, FOOT_H);
    Layout {
        height: y + FOOT_H,
        headers,
        rows,
        empties,
        banner,
        sep_y,
        footer,
        version,
        settings,
        sound,
    }
}

fn hit_test(lay: &Layout, x: f32, y: f32) -> Hit {
    for rb in &lay.rows {
        if rb.disconnect.is_some_and(|r| r.contains(x, y)) {
            return Hit::Disconnect(rb.flow, rb.index);
        }
        if rb.expanded {
            if rb.mute.contains(x, y) {
                return Hit::Mute(rb.flow, rb.index);
            }
            if rb.slider.contains(x, y) {
                return Hit::Slider(rb.flow, rb.index);
            }
            if let Some((r, ci, _)) = rb.eq {
                if r.contains(x, y) {
                    return Hit::Eq(ci);
                }
            }
        }
        if rb.rect.contains(x, y) {
            return if rb.selectable {
                Hit::Row(rb.flow, rb.index)
            } else {
                Hit::None
            };
        }
    }
    for (flow, r) in &lay.empties {
        if r.contains(x, y) {
            return Hit::Empty(*flow);
        }
    }
    if lay.settings.contains(x, y) {
        return Hit::Settings;
    }
    if lay.sound.contains(x, y) {
        return Hit::Sound;
    }
    Hit::None
}

/// The section a vertical position belongs to, for the mouse wheel.
fn section_at(lay: &Layout, y: f32) -> Option<Flow> {
    let second = lay.headers.get(1).map(|(_, r)| r.y)?;
    let end = lay.banner.map(|r| r.y).unwrap_or(lay.sep_y);
    if y < 0.0 || y >= end {
        None
    } else if y < second {
        Some(Flow::Render)
    } else {
        Some(Flow::Capture)
    }
}

// ---- drawing -----------------------------------------------------------------------------------

struct UiState {
    hover: Hit,
    pressed: Hit,
    focus: Hit,
    drag: Option<(String, f32)>,
}

fn touch(ui: &UiState, hit: Hit, disabled: bool) -> Touch {
    Touch {
        hover: ui.hover == hit,
        down: ui.pressed == hit && ui.hover == hit,
        disabled,
    }
}

fn draw(c: &Canvas, st: &State, lay: &Layout, ui: &UiState) {
    let t = &st.theme;
    c.clear(t.bg);
    for (flow, r) in &lay.headers {
        draw_header(c, t, st, *flow, *r);
    }
    for rb in &lay.rows {
        let Some(slot) = st.view(rb.flow).rows().nth(rb.index) else {
            continue;
        };
        if rb.expanded {
            draw_current(c, t, rb, slot, ui);
        } else {
            draw_compact(c, t, rb, slot, ui);
        }
        if ui.focus == Hit::Row(rb.flow, rb.index) {
            c.stroke_round(rb.rect.inset(1.0, 1.0), 7.0, 2.0, t.accent);
        }
    }
    for (flow, r) in &lay.empties {
        let hit = Hit::Empty(*flow);
        ui::wash(c, t, *r, 6.0, touch(ui, hit, false));
        c.text(
            "No devices selected \u{2014} open Settings",
            r.inset(12.0, 0.0),
            FONT_BODY,
            Align::Left,
            t.text2,
        );
    }
    if let (Some(r), Some(message)) = (lay.banner, st.banner()) {
        let red = if t.dark { hex(0xFF99A4) } else { hex(0xD13438) };
        c.fill_round(r, 6.0, with_alpha(red, 0.14));
        c.text(&message, r.inset(10.0, 0.0), FONT_SMALL, Align::Left, red);
    }
    draw_footer(c, t, lay, ui);
    c.stroke_round(
        Rect::new(0.5, 0.5, W - 1.0, lay.height - 1.0),
        8.0,
        1.0,
        t.stroke,
    );
}

fn draw_header(c: &Canvas, t: &Theme, st: &State, flow: Flow, r: Rect) {
    let label = Rect::new(r.x + 10.0, r.y, 90.0, r.h);
    c.text(flow.title(), label, FONT_SMALL_BOLD, Align::Left, t.text2);
    if let Some(note) = &st.view(flow).comms_note {
        let area = Rect::new(r.x + 100.0, r.y, r.w - 110.0, r.h);
        c.text(
            &format!("Calls: {note}"),
            area,
            FONT_SMALL,
            Align::Right,
            t.text_dim,
        );
    }
}

fn draw_current(c: &Canvas, t: &Theme, rb: &RowBox, slot: &Slot, ui: &UiState) {
    let r = rb.rect;
    c.fill_round(r, 8.0, t.selected);
    c.fill_round(Rect::new(r.x + 3.0, r.y + 16.0, 3.0, 20.0), 1.5, t.accent);
    ui::chip(
        c,
        Rect::new(r.x + 14.0, r.y + 10.0, 32.0, 32.0),
        rb.flow,
        slot.color,
        slot.icon.glyph,
        false,
    );
    let text_x = r.x + 56.0;
    let buttons = rb.eq.iter().count() + rb.disconnect.iter().count();
    let text_w = r.w - 68.0 - 32.0 * buttons as f32;
    c.text(
        &slot.label,
        Rect::new(text_x, r.y + 9.0, text_w, 20.0),
        FONT_TITLE,
        Align::Left,
        t.text,
    );
    let subtitle = if slot.cfg_index.is_none() {
        "Not in your list".to_string()
    } else if slot.label != slot.name {
        slot.name.clone()
    } else {
        format!("Current {}", rb.flow.title().to_lowercase())
    };
    c.text(
        &subtitle,
        Rect::new(text_x, r.y + 27.0, text_w, 16.0),
        FONT_SMALL,
        Align::Left,
        t.text2,
    );

    let volume = slot.volume.unwrap_or(crate::audio::Volume {
        level: 0.0,
        muted: false,
    });
    let dragging = ui
        .drag
        .as_ref()
        .filter(|(id, _)| slot.connected_id() == Some(id.as_str()))
        .map(|(_, v)| *v);
    let level = dragging.unwrap_or(volume.level);
    let glyph = if volume.muted { G_MUTE } else { G_VOLUME };
    ui::icon_button(
        c,
        t,
        rb.mute,
        glyph,
        16.0,
        if volume.muted { t.text_dim } else { t.text },
        touch(ui, Hit::Mute(rb.flow, rb.index), false),
    );
    let slider_hit = Hit::Slider(rb.flow, rb.index);
    ui::slider(
        c,
        t,
        rb.slider,
        level,
        ui.hover == slider_hit || dragging.is_some(),
        volume.muted,
    );
    let color = if volume.muted { t.text_dim } else { t.text };
    c.text(
        &format!("{}%", pct(level)),
        rb.pct,
        FONT_BODY,
        Align::Right,
        color,
    );
    if let Some((er, ci, on)) = rb.eq {
        ui::icon_button(
            c,
            t,
            er,
            G_EQ,
            16.0,
            if on { t.accent } else { t.text2 },
            touch(ui, Hit::Eq(ci), false),
        );
    }
    draw_disconnect(c, t, rb, ui);
}

fn draw_disconnect(c: &Canvas, t: &Theme, rb: &RowBox, ui: &UiState) {
    if let Some(r) = rb.disconnect {
        ui::icon_button(
            c,
            t,
            r,
            G_EJECT,
            14.0,
            t.text2,
            touch(ui, Hit::Disconnect(rb.flow, rb.index), false),
        );
    }
}

fn draw_compact(c: &Canvas, t: &Theme, rb: &RowBox, slot: &Slot, ui: &UiState) {
    let r = rb.rect;
    let connected = rb.connected;
    ui::wash(
        c,
        t,
        r,
        6.0,
        touch(ui, Hit::Row(rb.flow, rb.index), !rb.selectable),
    );
    ui::chip(
        c,
        Rect::new(r.x + 16.0, r.y + 6.0, 28.0, 28.0),
        rb.flow,
        slot.color,
        slot.icon.glyph,
        !connected,
    );
    let right_w = if connected { 56.0 } else { 126.0 };
    let button_w = if rb.disconnect.is_some() { 32.0 } else { 0.0 };
    let label = Rect::new(r.x + 56.0, r.y, r.w - 56.0 - right_w - 12.0 - button_w, r.h);
    c.text(
        &slot.label,
        label,
        FONT_BODY,
        Align::Left,
        if connected { t.text } else { t.text_dim },
    );
    let right = Rect::new(r.right() - 12.0 - button_w - right_w, r.y, right_w, r.h);
    if connected {
        match slot.volume {
            Some(v) if v.muted => c.text("Muted", right, FONT_SMALL, Align::Right, t.text_dim),
            Some(v) => c.text(
                &format!("{}%", pct(v.level)),
                right,
                FONT_SMALL,
                Align::Right,
                t.text2,
            ),
            None => {}
        }
    } else {
        let color = if rb.connecting {
            t.accent
        } else if rb.failed {
            if t.dark {
                hex(0xFF99A4)
            } else {
                hex(0xD13438)
            }
        } else {
            t.text_dim
        };
        c.text(&rb.status, right, FONT_SMALL, Align::Right, color);
    }
    draw_disconnect(c, t, rb, ui);
}

fn draw_footer(c: &Canvas, t: &Theme, lay: &Layout, ui: &UiState) {
    let tint = if t.dark {
        rgba(0, 0, 0, 0.14)
    } else {
        rgba(0, 0, 0, 0.04)
    };
    c.fill_rect(
        Rect::new(lay.footer.x, lay.sep_y, W, lay.footer.h + 1.0),
        tint,
    );
    ui::separator(c, t, 0.0, W, lay.sep_y);
    c.text(
        &format!("v{}", version()),
        lay.version,
        FONT_SMALL,
        Align::Left,
        t.text_dim,
    );
    ui::button(
        c,
        t,
        lay.sound,
        Some(G_VOLUME),
        "Sound settings",
        touch(ui, Hit::Sound, false),
        false,
    );
    ui::button(
        c,
        t,
        lay.settings,
        Some(G_SETTINGS),
        "Settings",
        touch(ui, Hit::Settings, false),
        false,
    );
}

/// Renders the flyout offscreen for documentation screenshots; `hover` highlights one row.
pub fn render(st: &State, dpi: u32, hover: Option<(Flow, usize)>) -> Option<Shot> {
    let lay = layout(st);
    let ui = UiState {
        hover: hover.map_or(Hit::None, |(flow, index)| Hit::Row(flow, index)),
        pressed: Hit::None,
        focus: Hit::None,
        drag: None,
    };
    render_offscreen(px(W, dpi) as u32, px(lay.height, dpi) as u32, dpi, |c| {
        draw(c, st, &lay, &ui)
    })
}

fn on_paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    let complete = match try_app() {
        Some(app) => {
            let dpi = sys::dpi_of_window(hwnd);
            fly(|f| {
                let ui = UiState {
                    hover: f.hover.get(),
                    pressed: f.pressed.get(),
                    focus: f.focus.get(),
                    drag: f.drag.borrow().as_ref().map(|d| (d.id.clone(), d.value)),
                };
                app.read(|st| {
                    let lay = layout(st);
                    let mut surface = f.surface.borrow_mut();
                    let surface = surface.get_or_insert_with(|| Surface::new(hwnd));
                    surface.paint(hdc, dpi, |c| draw(c, st, &lay, &ui))
                })
            })
        }
        None => true,
    };
    unsafe {
        let _ = EndPaint(hwnd, &ps);
        if !complete {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

fn invalidate() {
    let h = hwnd();
    if !h.0.is_null() && is_visible() {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}

// ---- placement ---------------------------------------------------------------------------------

fn non_empty(r: &RECT) -> bool {
    r.right > r.left && r.bottom > r.top
}

fn compute_placement(app: &App, anchor: Anchor) -> Placement {
    let rect = match anchor {
        Anchor::Icon { point } => app.tray_rect().filter(non_empty).unwrap_or(RECT {
            left: point.x - 8,
            top: point.y - 8,
            right: point.x + 8,
            bottom: point.y + 8,
        }),
        Anchor::Auto => app.tray_rect().filter(non_empty).unwrap_or_else(|| {
            let g = sys::monitor_at(POINT { x: 0, y: 0 });
            RECT {
                left: g.work.right - 2,
                top: g.work.bottom - 2,
                right: g.work.right,
                bottom: g.work.bottom,
            }
        }),
    };
    let cx = (rect.left + rect.right) / 2;
    let cy = (rect.top + rect.bottom) / 2;
    let g = sys::monitor_at(POINT { x: cx, y: cy });
    let (full, work) = (g.full, g.work);
    let edge = if work.bottom < full.bottom {
        Edge::Bottom
    } else if work.top > full.top {
        Edge::Top
    } else if work.left > full.left {
        Edge::Left
    } else if work.right < full.right {
        Edge::Right
    } else {
        // Auto-hidden or absent taskbar: use the edge closest to the icon.
        let near = [
            (cy - full.top, Edge::Top),
            (full.bottom - cy, Edge::Bottom),
            (cx - full.left, Edge::Left),
            (full.right - cx, Edge::Right),
        ];
        near.iter()
            .min_by_key(|(d, _)| *d)
            .map(|(_, e)| *e)
            .unwrap_or(Edge::Bottom)
    };
    Placement {
        work,
        anchor: rect,
        edge,
        dpi: g.dpi,
    }
}

impl Placement {
    fn margin(&self) -> i32 {
        px(MARGIN, self.dpi)
    }

    fn max_height(&self) -> i32 {
        let (m, wk, a) = (self.margin(), self.work, self.anchor);
        match self.edge {
            Edge::Bottom => wk.bottom.min(a.top) - m - (wk.top + m),
            Edge::Top => (wk.bottom - m) - (wk.top.max(a.bottom) + m),
            Edge::Left | Edge::Right => wk.bottom - wk.top - 2 * m,
        }
    }

    fn position(&self, w: i32, h: i32) -> (i32, i32) {
        let (m, wk, a) = (self.margin(), self.work, self.anchor);
        let clamp = |v: i32, lo: i32, hi: i32| v.min(hi).max(lo);
        let (cx, cy) = ((a.left + a.right) / 2, (a.top + a.bottom) / 2);
        match self.edge {
            Edge::Bottom => (
                clamp(cx - w / 2, wk.left + m, wk.right - m - w),
                wk.bottom.min(a.top) - m - h,
            ),
            Edge::Top => (
                clamp(cx - w / 2, wk.left + m, wk.right - m - w),
                wk.top.max(a.bottom) + m,
            ),
            Edge::Left => (
                wk.left.max(a.right) + m,
                clamp(cy - h / 2, wk.top + m, wk.bottom - m - h),
            ),
            Edge::Right => (
                wk.right.min(a.left) - m - w,
                clamp(cy - h / 2, wk.top + m, wk.bottom - m - h),
            ),
        }
    }
}

fn place_window(app: &App, hwnd: HWND, p: &Placement, show: bool) {
    let height = app.read(|s| layout(s).height);
    let w = px(W, p.dpi);
    let h = px(height, p.dpi).min(p.max_height()).max(px(120.0, p.dpi));
    let (x, y) = p.position(w, h);
    let geometry = (x, y, w, h);
    if !show && fly(|f| f.applied.get()) == geometry {
        return;
    }
    fly(|f| f.applied.set(geometry));
    unsafe {
        if show {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_SHOWWINDOW);
        } else {
            let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOACTIVATE | SWP_NOZORDER);
        }
    }
}

/// `SetForegroundWindow` is refused when another process owns the foreground; borrowing its
/// input queue for a moment is the usual way around that.
fn grab_foreground(hwnd: HWND) {
    unsafe {
        let _ = SetForegroundWindow(hwnd);
        let fg = GetForegroundWindow();
        if fg == hwnd {
            return;
        }
        let theirs = GetWindowThreadProcessId(fg, None);
        let mine = GetCurrentThreadId();
        if theirs != 0 && theirs != mine {
            let _ = AttachThreadInput(mine, theirs, true);
            let _ = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(mine, theirs, false);
        }
    }
}

// ---- public interface -------------------------------------------------------------------------

pub fn is_visible() -> bool {
    fly(|f| f.visible.get())
}

pub fn create(_main: HWND) {
    if !sys::register_class(CLASS, Some(fly_proc), WNDCLASS_STYLES(0), false) {
        return;
    }
    let class = sys::wide(CLASS);
    let created = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            sys::pcwstr(&class),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(sys::hinstance()),
            None,
        )
    };
    let Ok(h) = created else { return };
    style_window(h);
    fly(|f| f.hwnd.set(h));
    // Load fonts and text formats now so the first open does not pay for it.
    for font in [FONT_BODY, FONT_SMALL, FONT_SMALL_BOLD, FONT_TITLE] {
        let _ = gfx().format(font, Align::Left);
        let _ = gfx().format(font, Align::Right);
    }
}

fn style_window(hwnd: HWND) {
    // DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND; ignored before Windows 11.
    let round: i32 = 2;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(33),
            &round as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let margins = MARGINS {
            cxLeftWidth: 1,
            cxRightWidth: 1,
            cyTopHeight: 1,
            cyBottomHeight: 1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
    }
}

pub fn destroy() {
    hide();
    let h = fly(|f| f.hwnd.replace(HWND::default()));
    fly(|f| {
        f.surface.borrow_mut().take();
    });
    if !h.0.is_null() {
        unsafe {
            let _ = DestroyWindow(h);
        }
    }
}

pub fn show(anchor: Anchor) {
    let Some(app) = try_app() else { return };
    let h = hwnd();
    if h.0.is_null() {
        return;
    }
    app.reload_config_if_changed();
    app.refresh_theme();
    let place = compute_placement(&app, anchor);
    let opened_from = match anchor {
        Anchor::Icon { point } => app.half_at(point),
        Anchor::Auto => None,
    };
    fly(|f| {
        f.place.set(Some(place));
        f.opened_from.set(opened_from);
        f.hover.set(Hit::None);
        f.pressed.set(Hit::None);
        f.focus.set(Hit::None);
        f.shown_at.set(Some(Instant::now()));
        f.visible.set(true);
    });
    place_window(&app, h, &place, true);
    unsafe {
        let _ = InvalidateRect(Some(h), None, false);
        let _ = UpdateWindow(h);
    }
    grab_foreground(h);
    unsafe {
        SetTimer(Some(h), TIMER_WATCH, WATCH_MS, None);
    }
}

pub fn hide() {
    let h = hwnd();
    if h.0.is_null() || !fly(|f| f.visible.replace(false)) {
        return;
    }
    fly(|f| {
        f.hover.set(Hit::None);
        f.pressed.set(Hit::None);
        f.focus.set(Hit::None);
        f.drag.borrow_mut().take();
        f.tracking.set(false);
    });
    unsafe {
        let _ = KillTimer(Some(h), TIMER_WATCH);
        let _ = KillTimer(Some(h), TIMER_DRAG);
        if GetCapture() == h {
            let _ = ReleaseCapture();
        }
        let _ = ShowWindow(h, SW_HIDE);
    }
    // Idle memory: the render target is recreated on the next open.
    fly(|f| {
        if let Some(s) = f.surface.borrow_mut().as_mut() {
            s.release();
        }
    });
}

pub fn toggle(anchor: Anchor) {
    if is_visible() {
        hide();
        return;
    }
    // The click that made the flyout lose focus is the one that now asks to open it again.
    let just_closed = fly(|f| f.deactivated_at.get()).is_some_and(|t| t.elapsed() < REOPEN_GUARD);
    if !just_closed {
        show(anchor);
    }
}

/// The application state changed: follow it while visible.
pub fn on_change() {
    if !is_visible() {
        return;
    }
    let Some(app) = try_app() else { return };
    if let Some(place) = fly(|f| f.place.get()) {
        place_window(&app, hwnd(), &place, false);
    }
    invalidate();
}

// ---- input -------------------------------------------------------------------------------------

fn dips(hwnd: HWND, x: i32, y: i32) -> (f32, f32) {
    let scale = 96.0 / sys::dpi_of_window(hwnd) as f32;
    (x as f32 * scale, y as f32 * scale)
}

fn current_layout() -> Option<Layout> {
    try_app().map(|app| app.read(layout))
}

fn hit_at(hwnd: HWND, lp: isize) -> (Hit, f32, f32) {
    let (x, y) = dips(hwnd, sys::get_x(lp), sys::get_y(lp));
    let hit = current_layout()
        .map(|l| hit_test(&l, x, y))
        .unwrap_or(Hit::None);
    (hit, x, y)
}

fn set_hover(hit: Hit) {
    let changed = fly(|f| {
        let old = f.hover.replace(hit);
        if old != hit {
            f.focus.set(Hit::None);
        }
        old != hit
    });
    if changed {
        invalidate();
    }
}

fn on_mouse_move(hwnd: HWND, lp: isize) {
    fly(|f| {
        if !f.tracking.get() {
            let mut e = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            if unsafe { TrackMouseEvent(&mut e) }.is_ok() {
                f.tracking.set(true);
            }
        }
    });
    let (hit, x, _) = hit_at(hwnd, lp);
    let dragging = fly(|f| {
        let mut d = f.drag.borrow_mut();
        match d.as_mut() {
            Some(d) => {
                d.value = ui::slider_value_at(d.rect, x);
                true
            }
            None => false,
        }
    });
    if dragging {
        flush_drag(false);
        invalidate();
    } else {
        set_hover(hit);
    }
}

fn on_button_down(hwnd: HWND, lp: isize) {
    let (hit, x, _) = hit_at(hwnd, lp);
    fly(|f| f.pressed.set(hit));
    if let Hit::Slider(flow, index) = hit {
        let Some(app) = try_app() else { return };
        let rect = app
            .read(layout)
            .rows
            .iter()
            .find(|r| r.flow == flow && r.index == index)
            .map(|r| r.slider);
        let id = app.read(|s| s.row_device(flow, index));
        if let (Some(rect), Some(id)) = (rect, id) {
            fly(|f| {
                *f.drag.borrow_mut() = Some(Drag {
                    id,
                    rect,
                    value: ui::slider_value_at(rect, x),
                    sent: None,
                    last_send: None,
                });
            });
            unsafe {
                SetCapture(hwnd);
                SetTimer(Some(hwnd), TIMER_DRAG, DRAG_MS, None);
            }
            flush_drag(true);
        }
    }
    invalidate();
}

fn on_button_up(hwnd: HWND, lp: isize) {
    if fly(|f| f.drag.borrow().is_some()) {
        end_drag(hwnd);
        fly(|f| f.pressed.set(Hit::None));
        invalidate();
        return;
    }
    let (hit, _, _) = hit_at(hwnd, lp);
    let pressed = fly(|f| f.pressed.replace(Hit::None));
    invalidate();
    if hit != Hit::None && hit == pressed {
        activate(hit);
    }
}

/// Sends the dragged value to the device, at most once per `DRAG_MS` unless `force`d.
fn flush_drag(force: bool) {
    let Some(app) = try_app() else { return };
    let pending = fly(|f| {
        let mut d = f.drag.borrow_mut();
        let d = d.as_mut()?;
        if d.sent == Some(d.value) {
            return None;
        }
        let recent = d
            .last_send
            .is_some_and(|t| t.elapsed() < Duration::from_millis(DRAG_MS as u64));
        if recent && !force {
            return None;
        }
        d.sent = Some(d.value);
        Some((d.id.clone(), d.value))
    });
    if let Some((id, value)) = pending {
        app.set_volume(&id, value);
        fly(|f| {
            if let Some(d) = f.drag.borrow_mut().as_mut() {
                d.last_send = Some(Instant::now());
            }
        });
    }
}

fn end_drag(hwnd: HWND) {
    flush_drag(true);
    fly(|f| f.drag.borrow_mut().take());
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER_DRAG);
        if GetCapture() == hwnd {
            let _ = ReleaseCapture();
        }
    }
}

fn row_id(hit: Hit) -> Option<(Flow, String)> {
    let app = try_app()?;
    match hit {
        Hit::Row(f, i) | Hit::Slider(f, i) | Hit::Mute(f, i) => {
            app.read(|s| s.row_device(f, i)).map(|id| (f, id))
        }
        _ => None,
    }
}

fn activate(hit: Hit) {
    let Some(app) = try_app() else { return };
    match hit {
        Hit::Row(flow, index) => {
            let id = app.read(|s| {
                s.view(flow)
                    .rows()
                    .nth(index)
                    .and_then(|slot| slot.id.clone())
            });
            // The flyout stays open so the volume can be adjusted right away; it closes when
            // it loses focus.
            if let Some(id) = id {
                app.select_device(flow, &id);
            }
        }
        Hit::Mute(..) => {
            if let Some((_, id)) = row_id(hit) {
                app.toggle_mute(&id);
            }
        }
        Hit::Disconnect(flow, index) => {
            let device = app.read(|s| {
                s.view(flow)
                    .rows()
                    .nth(index)
                    .and_then(|slot| Some((slot.connected_id()?.to_string(), slot.label.clone())))
            });
            if let Some((id, label)) = device {
                app.disconnect_device(&id, &label);
            }
        }
        Hit::Settings => {
            hide();
            settings::open(Tab::Outputs);
        }
        Hit::Eq(ci) => {
            hide();
            settings::open_equalizer(Some(ci));
        }
        Hit::Sound => {
            hide();
            sys::shell_open("ms-settings:sound");
        }
        Hit::Empty(flow) => {
            hide();
            settings::open(if flow == Flow::Render {
                Tab::Outputs
            } else {
                Tab::Inputs
            });
        }
        Hit::Slider(..) | Hit::None => {}
    }
}

/// The device of the first of these that is a row, else the current device of `fallback`.
fn target_device(order: [Hit; 2], fallback: Flow) -> Option<String> {
    let app = try_app()?;
    app.read(|s| volume_target(s, order, fallback))
}

fn volume_target(st: &State, order: [Hit; 2], fallback: Flow) -> Option<String> {
    for hit in order {
        if let Hit::Row(flow, index) | Hit::Slider(flow, index) | Hit::Mute(flow, index) = hit {
            // A focusable disconnected row must not adjust a different, currently playing device.
            return st.row_device(flow, index);
        }
    }
    st.current_device(fallback)
}

fn nudge_volume(id: &str, steps: f32) {
    let Some(app) = try_app() else { return };
    let Some(v) = app.read(|s| s.snapshot.volume(id)) else {
        return;
    };
    let level = ((v.level + steps * WHEEL_STEP) * 100.0).round() / 100.0;
    app.set_volume(id, level.clamp(0.0, 1.0));
}

fn on_wheel(hwnd: HWND, wp: usize, lp: isize) {
    let delta = ((wp >> 16) & 0xFFFF) as u16 as i16 as f32 / 120.0;
    let mut pt = POINT {
        x: sys::get_x(lp),
        y: sys::get_y(lp),
    };
    unsafe {
        let _ = ScreenToClient(hwnd, &mut pt);
    }
    let (_, y) = dips(hwnd, pt.x, pt.y);
    let section = current_layout().and_then(|l| section_at(&l, y));
    let Some(section) = section else { return };
    // The pointer decides, whatever the keyboard focus is.
    let hover = fly(|f| f.hover.get());
    if let Some(id) = target_device([hover, Hit::None], section) {
        nudge_volume(&id, delta);
    }
}

fn navigable() -> Vec<Hit> {
    let Some(app) = try_app() else {
        return Vec::new();
    };
    app.read(|s| {
        let mut list = Vec::new();
        for flow in Flow::ALL {
            for (i, slot) in s.view(flow).rows().enumerate() {
                if slot.selectable()
                    && !slot
                        .id
                        .as_deref()
                        .is_some_and(|id| s.reconnect.connecting(id))
                {
                    list.push(Hit::Row(flow, i));
                }
            }
        }
        list
    })
}

fn move_focus(delta: i32) {
    let list = navigable();
    if list.is_empty() {
        return;
    }
    let current = fly(|f| f.focus.get());
    let next = match list.iter().position(|h| *h == current) {
        Some(i) => (i as i32 + delta).rem_euclid(list.len() as i32) as usize,
        None if delta > 0 => try_app()
            .and_then(|app| {
                app.read(|s| {
                    s.view(Flow::Render)
                        .rows()
                        .position(|r| s.view(Flow::Render).is_current(r))
                })
            })
            .and_then(|i| list.iter().position(|h| *h == Hit::Row(Flow::Render, i)))
            .unwrap_or(0),
        None => list.len() - 1,
    };
    fly(|f| f.focus.set(list[next]));
    invalidate();
}

fn on_key(hwnd: HWND, wp: usize) {
    let key = wp as u16;
    let (focus, hover, opened_from) = fly(|f| (f.focus.get(), f.hover.get(), f.opened_from.get()));
    // Keys act on the focused row, else the hovered one, else the current device of the flow of
    // the icon that was clicked.
    let target = || target_device([focus, hover], opened_from.unwrap_or(Flow::Render));
    if key == VK_ESCAPE.0 {
        hide();
    } else if key == VK_DOWN.0 {
        move_focus(1);
    } else if key == VK_UP.0 {
        move_focus(-1);
    } else if key == VK_TAB.0 {
        let back = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        move_focus(if back { -1 } else { 1 });
    } else if key == VK_RETURN.0 || key == VK_SPACE.0 {
        if focus != Hit::None {
            activate(focus);
        }
    } else if key == VK_LEFT.0 || key == VK_RIGHT.0 {
        let steps = if key == VK_LEFT.0 { -1.0 } else { 1.0 };
        if let Some(id) = target() {
            nudge_volume(&id, steps);
        }
    } else if key == 0x4D {
        // M: mute the focused or hovered row, or the current device of the opening icon's flow.
        if let (Some(app), Some(id)) = (try_app(), target()) {
            app.toggle_mute(&id);
        }
    }
    let _ = hwnd;
}

fn on_timer(hwnd: HWND, id: usize) {
    match id {
        TIMER_WATCH => {
            let foreground = unsafe { GetForegroundWindow() };
            let settled = fly(|f| f.shown_at.get()).is_some_and(|t| t.elapsed() > WATCH_GRACE);
            if settled && foreground != hwnd {
                fly(|f| f.deactivated_at.set(Some(Instant::now())));
                hide();
            }
        }
        TIMER_DRAG => flush_drag(false),
        _ => {}
    }
}

unsafe extern "system" fn fly_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            on_paint(hwnd);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            on_mouse_move(hwnd, lp.0);
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            fly(|f| f.tracking.set(false));
            if fly(|f| f.drag.borrow().is_none()) {
                set_hover(Hit::None);
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            on_button_down(hwnd, lp.0);
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            on_button_up(hwnd, lp.0);
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            if fly(|f| f.drag.borrow_mut().take()).is_some() {
                let _ = KillTimer(Some(hwnd), TIMER_DRAG);
                fly(|f| f.pressed.set(Hit::None));
                invalidate();
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            on_wheel(hwnd, wp.0, lp.0);
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            on_key(hwnd, wp.0);
            return LRESULT(0);
        }
        WM_ACTIVATE => {
            let inactive = (wp.0 & 0xFFFF) == 0;
            if inactive && fly(|f| f.visible.get()) {
                fly(|f| f.deactivated_at.set(Some(Instant::now())));
                hide();
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            on_timer(hwnd, wp.0);
            return LRESULT(0);
        }
        // The size is chosen from the monitor the flyout opens on.
        WM_DPICHANGED => return LRESULT(0),
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

#[cfg(test)]
mod reconnect_tests {
    use super::*;
    use crate::reconnect::Target;

    #[test]
    fn disconnected_bluetooth_hit_testing_tracks_attempt_and_failure() {
        let mut st = crate::app::demo_state(false);
        let pick = |st: &State| {
            let lay = layout(st);
            let row = lay
                .rows
                .iter()
                .find(|r| r.flow == Flow::Render && r.index == 3)
                .unwrap();
            assert!(!row.expanded);
            hit_test(&lay, row.rect.x + 10.0, row.rect.y + 10.0)
        };
        assert_eq!(pick(&st), Hit::Row(Flow::Render, 3));
        let token = st.reconnect.begin(
            Target {
                flow: Flow::Render,
                id: "demo-out-over".into(),
                label: "Headphones".into(),
            },
            Instant::now(),
        );
        assert_eq!(pick(&st), Hit::None);
        st.reconnect.complete(token, Err("No connection".into()));
        assert_eq!(pick(&st), Hit::Row(Flow::Render, 3));
    }

    #[test]
    fn volume_keys_on_offline_row_do_not_touch_current_output() {
        let st = crate::app::demo_state(false);
        assert_eq!(
            volume_target(&st, [Hit::Row(Flow::Render, 3), Hit::None], Flow::Render),
            None
        );
        assert_eq!(
            volume_target(&st, [Hit::None, Hit::Row(Flow::Render, 3)], Flow::Render),
            None
        );
        assert_eq!(
            volume_target(&st, [Hit::None, Hit::None], Flow::Render).as_deref(),
            Some("demo-out-buds")
        );
    }

    #[test]
    fn only_connected_bluetooth_rows_offer_disconnect_button() {
        let st = crate::app::demo_state(false);
        let lay = layout(&st);
        let buttons: Vec<_> = lay
            .rows
            .iter()
            .filter_map(|r| r.disconnect.map(|b| (r.flow, r.index, b)))
            .collect();
        assert!(!buttons.is_empty());
        for (flow, index, b) in buttons {
            let slot = st.view(flow).rows().nth(index).unwrap();
            assert!(slot.is_connected() && slot.can_disconnect);
            assert_eq!(
                hit_test(&lay, b.x + b.w / 2.0, b.y + b.h / 2.0),
                Hit::Disconnect(flow, index)
            );
        }
    }
}
