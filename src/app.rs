//! Application core: owns the audio backend and the configuration, keeps the two tray
//! indicators current, shows the right-click menu and routes every action coming from the UI.

use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconGetRect, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP,
    NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
    NOTIFYICON_VERSION_4,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::audio::fake::Fake;
use crate::audio::wasapi::Wasapi;
use crate::audio::{Backend, Flow, Snapshot, Volume, DIRTY_ALL, DIRTY_DEFAULTS, DIRTY_VOLUME};
use crate::config::{self, Config, DeviceCfg};
use crate::flyout::{self, Anchor};
use crate::icons::{self, Rgb};
use crate::model::{self, FlowView};
use crate::settings::{self, Tab};
use crate::sys;
use crate::theme::Theme;
use crate::trayicon::{self, IconSpec, IconState};

pub const WM_APP_TRAY: u32 = WM_APP + 1;
pub const WM_APP_AUDIO: u32 = WM_APP + 2;
pub const WM_APP_SHOW: u32 = WM_APP + 3;

const TIMER_AUDIO: usize = 1;
const TIMER_THEME: usize = 2;
const TIMER_TRAY: usize = 3;
const TIMER_PROMOTE: usize = 4;
const TIMER_NOTICE: usize = 5;

const NIN_SELECT: u32 = 0x400;
const NIN_KEYSELECT: u32 = 0x401;

const NOTICE_TTL: Duration = Duration::from_secs(6);

const CMD_SETTINGS: u32 = 100;
const CMD_AUTOSTART: u32 = 101;
const CMD_SOUND: u32 = 102;
const CMD_ABOUT: u32 = 103;
const CMD_EXIT: u32 = 104;
const CMD_OUTPUT: u32 = 1000;
const CMD_INPUT: u32 = 2000;

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Index of a flow in the per-flow arrays (outputs first).
pub fn fi(flow: Flow) -> usize {
    match flow {
        Flow::Render => 0,
        Flow::Capture => 1,
    }
}

pub fn flow_of_uid(uid: u32) -> Option<Flow> {
    match uid {
        1 => Some(Flow::Render),
        2 => Some(Flow::Capture),
        _ => None,
    }
}

pub fn pct(level: f32) -> u32 {
    (level.clamp(0.0, 1.0) * 100.0).round() as u32
}

/// A tray tooltip holds 127 UTF-16 units; longer text is cut on a character and ends in an ellipsis.
fn tip_units(tip: &str) -> Vec<u16> {
    const LIMIT: usize = 127;
    let units: Vec<u16> = tip.encode_utf16().collect();
    if units.len() <= LIMIT {
        return units;
    }
    let mut out = Vec::with_capacity(LIMIT);
    for ch in tip.chars() {
        let mut buf = [0u16; 2];
        let encoded = ch.encode_utf16(&mut buf);
        if out.len() + encoded.len() >= LIMIT {
            break;
        }
        out.extend_from_slice(encoded);
    }
    out.push(0x2026);
    out
}

pub struct Options {
    pub demo: bool,
    pub config_path: Option<PathBuf>,
}

/// Everything the windows draw from. Mutated only in short, non re-entrant sections.
pub struct State {
    pub config: Config,
    pub config_path: Option<PathBuf>,
    pub config_mtime: Option<SystemTime>,
    pub snapshot: Snapshot,
    pub views: [FlowView; 2],
    pub theme: Theme,
    pub warning: Option<String>,
    pub notice: Option<(String, Instant)>,
}

impl State {
    pub fn view(&self, flow: Flow) -> &FlowView {
        &self.views[fi(flow)]
    }

    /// The id of the connected device shown in row `index` of a section.
    pub fn row_device(&self, flow: Flow, index: usize) -> Option<String> {
        self.view(flow)
            .rows()
            .nth(index)
            .and_then(|s| s.connected_id().map(str::to_string))
    }

    /// The device behind the section's "current" row.
    pub fn current_device(&self, flow: Flow) -> Option<String> {
        let view = self.view(flow);
        view.current()
            .and_then(|s| s.connected_id().map(str::to_string))
    }

    /// The banner shown at the bottom of the flyout: (text, is error).
    pub fn banner(&self) -> Option<String> {
        if let Some((text, at)) = &self.notice {
            if at.elapsed() < NOTICE_TTL {
                return Some(text.clone());
            }
        }
        self.warning.clone()
    }
}

#[derive(Clone, PartialEq)]
struct TrayKey {
    glyph: char,
    color: Rgb,
    level: u32,
    state: IconState,
    size: u32,
    tip: String,
}

struct TrayIcon {
    uid: u32,
    added: bool,
    hicon: Option<HICON>,
    key: Option<TrayKey>,
}

pub struct App {
    pub hwnd: HWND,
    pub demo: bool,
    backend: Box<dyn Backend>,
    st: RefCell<State>,
    tray: RefCell<[TrayIcon; 2]>,
    readd_tray: Cell<bool>,
    promote_tries: Cell<u32>,
    refreshing: Cell<bool>,
    deferred: Cell<u32>,
}

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
}

pub fn try_app() -> Option<Rc<App>> {
    APP.with(|a| a.borrow().clone())
}

impl App {
    pub fn read<R>(&self, f: impl FnOnce(&State) -> R) -> R {
        f(&self.st.borrow())
    }

    fn set_timer(&self, id: usize, ms: u32) {
        unsafe {
            SetTimer(Some(self.hwnd), id, ms, None);
        }
    }

    fn kill_timer(&self, id: usize) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), id);
        }
    }

    // ---- audio ----------------------------------------------------------------------------

    /// Re-reads the parts of the audio state named by `dirty` and refreshes every view.
    pub fn refresh(&self, dirty: u32) {
        if self.refreshing.replace(true) {
            self.deferred.set(self.deferred.get() | dirty);
            return;
        }
        let mut flags = dirty;
        while flags != 0 {
            let snap = self.backend.refresh(flags);
            let changed = {
                let mut st = self.st.borrow_mut();
                if st.snapshot == snap {
                    false
                } else {
                    st.snapshot = snap;
                    true
                }
            };
            if changed {
                crate::trace!("audio state changed (refresh {flags:#x})");
                self.rebuild();
            }
            flags = self.deferred.replace(0);
        }
        self.refreshing.set(false);
    }

    /// Recomputes the views from the configuration and snapshot and updates every surface.
    pub fn rebuild(&self) {
        {
            let mut st = self.st.borrow_mut();
            let st = &mut *st;
            for flow in Flow::ALL {
                st.views[fi(flow)] = model::build_view(flow, &st.config, &st.snapshot);
            }
        }
        self.sync_tray();
        flyout::on_change();
        settings::on_change();
    }

    /// Makes `id` the default device of its flow for the configured roles.
    pub fn switch_to(&self, flow: Flow, id: &str) {
        let roles = self.read(|s| s.config.roles());
        crate::trace!("switch {} to {id} ({} roles)", flow.title(), roles.len());
        let result = self.backend.set_default(id, &roles);
        self.refresh(DIRTY_DEFAULTS | DIRTY_VOLUME);
        if let Err(e) = result {
            crate::trace!("switch {} {id}: {e}", flow.title());
            self.notice(format!(
                "Could not switch {}: {e}",
                flow.title().to_lowercase()
            ));
            if !flyout::is_visible() {
                flyout::show(Anchor::Auto);
            }
        }
    }

    /// Sets the volume of `id`; a muted device is unmuted first, like Windows does.
    pub fn set_volume(&self, id: &str, level: f32) {
        let started = Instant::now();
        let muted = self.read(|s| s.snapshot.volume(id).map(|v| v.muted).unwrap_or(false));
        if muted {
            if let Some(v) = self.backend.set_mute(id, false) {
                self.apply_volume(id, v);
            }
        }
        if let Some(v) = self.backend.set_volume(id, level) {
            self.apply_volume(id, v);
        }
        crate::trace!(
            "set volume {id} to {}% took {} ms",
            pct(level),
            started.elapsed().as_millis()
        );
    }

    pub fn toggle_mute(&self, id: &str) {
        let muted = self.read(|s| s.snapshot.volume(id).map(|v| v.muted));
        if let Some(muted) = muted {
            crate::trace!("set mute {id} to {}", !muted);
            if let Some(v) = self.backend.set_mute(id, !muted) {
                self.apply_volume(id, v);
            }
        }
    }

    pub fn toggle_mute_current(&self, flow: Flow) {
        if let Some(id) = self.read(|s| s.current_device(flow)) {
            self.toggle_mute(&id);
        }
    }

    fn apply_volume(&self, id: &str, v: Volume) {
        self.st
            .borrow_mut()
            .snapshot
            .volumes
            .insert(id.to_string(), v);
        self.rebuild();
    }

    // ---- configuration ----------------------------------------------------------------------

    /// Applies `f` to the configuration, saves it and refreshes everything that depends on it.
    pub fn update_config(&self, f: impl FnOnce(&mut Config)) {
        let error = {
            let mut st = self.st.borrow_mut();
            f(&mut st.config);
            match st.config_path.clone() {
                Some(path) => {
                    let result = config::save(&path, &st.config);
                    st.config_mtime = config::modified(&path);
                    if result.is_ok() {
                        st.warning = None;
                    }
                    result.err().map(|e| e.to_string())
                }
                None => None,
            }
        };
        if let Some(e) = error {
            self.notice(format!("Could not save settings: {e}"));
        }
        self.rebuild();
    }

    /// Picks up edits made to the config file with a text editor.
    pub fn reload_config_if_changed(&self) {
        let (path, known) = self.read(|s| (s.config_path.clone(), s.config_mtime));
        let Some(path) = path else { return };
        let now = config::modified(&path);
        if now == known {
            return;
        }
        let loaded = config::load(&path);
        {
            let mut st = self.st.borrow_mut();
            st.config_mtime = now;
            if !loaded.existed {
                return;
            }
            match loaded.warning {
                Some(w) => st.warning = Some(w),
                None => {
                    st.config = loaded.config;
                    st.warning = None;
                }
            }
        }
        self.rebuild();
    }

    pub fn config_path(&self) -> Option<PathBuf> {
        self.read(|s| s.config_path.clone())
    }

    pub fn notice(&self, text: impl Into<String>) {
        self.st.borrow_mut().notice = Some((text.into(), Instant::now()));
        self.set_timer(TIMER_NOTICE, NOTICE_TTL.as_millis() as u32 + 100);
        flyout::on_change();
    }

    pub fn refresh_theme(&self) {
        let theme = Theme::current();
        self.st.borrow_mut().theme = theme;
        sys::set_menu_theme(theme.dark);
    }

    pub fn toggle_autostart(&self) {
        if self.demo {
            self.notice("Demo mode does not change Windows settings.");
            return;
        }
        let enable = !sys::autostart_enabled();
        if let Err(e) = sys::set_autostart(enable) {
            self.notice(format!("Could not change the autostart setting: {e}"));
        }
        settings::on_change();
    }

    // ---- tray ---------------------------------------------------------------------------

    fn tray_data(&self, uid: u32) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: uid,
            ..Default::default()
        }
    }

    fn tray_full(&self, uid: u32, icon: HICON, tip: &str) -> NOTIFYICONDATAW {
        let mut d = self.tray_data(uid);
        d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        d.uCallbackMessage = WM_APP_TRAY;
        d.hIcon = icon;
        let units = tip_units(tip);
        d.szTip[..units.len()].copy_from_slice(&units);
        d
    }

    fn tray_add(&self, uid: u32, icon: HICON, tip: &str) -> bool {
        let mut d = self.tray_full(uid, icon, tip);
        unsafe {
            if !Shell_NotifyIconW(NIM_ADD, &d).as_bool() {
                return false;
            }
            d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &d);
        }
        true
    }

    fn tray_modify(&self, uid: u32, icon: HICON, tip: &str) -> bool {
        let d = self.tray_full(uid, icon, tip);
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &d).as_bool() }
    }

    fn tray_remove(&self, uid: u32) {
        let d = self.tray_data(uid);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &d);
        }
    }

    /// Brings both tray icons in line with the current default devices.
    pub fn sync_tray(&self) {
        let size = tray_icon_px();
        for flow in Flow::ALL {
            let i = fi(flow);
            let (spec, tip) = self.read(|s| tray_spec(&s.views[i]));
            let key = TrayKey {
                glyph: spec.glyph,
                color: spec.color,
                level: (spec.level * 20.0).round() as u32,
                state: spec.state,
                size,
                tip: tip.clone(),
            };
            let (uid, added, same) = {
                let t = self.tray.borrow();
                (t[i].uid, t[i].added, t[i].key.as_ref() == Some(&key))
            };
            if added && same {
                continue;
            }
            let Some(icon) = trayicon::render(&spec, size) else {
                continue;
            };
            let ok = if added {
                self.tray_modify(uid, icon, &tip)
            } else {
                self.tray_add(uid, icon, &tip)
            };
            let mut t = self.tray.borrow_mut();
            if ok {
                if let Some(old) = t[i].hicon.replace(icon) {
                    trayicon::destroy(old);
                }
                t[i].added = true;
                t[i].key = Some(key);
            } else {
                trayicon::destroy(icon);
                t[i].added = false;
            }
        }
        let all_added = self.tray.borrow().iter().all(|t| t.added);
        if all_added {
            self.kill_timer(TIMER_TRAY);
        } else {
            self.set_timer(TIMER_TRAY, 2000);
        }
    }

    /// Screen rectangle of one of our tray icons, when the shell knows it.
    pub fn tray_rect(&self, uid: u32) -> Option<RECT> {
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.hwnd,
            uID: uid,
            ..Default::default()
        };
        unsafe { Shell_NotifyIconGetRect(&id).ok() }
    }

    fn on_tray(&self, wp: usize, lp: isize) {
        let event = sys::loword(lp as usize);
        let uid = sys::hiword(lp as usize);
        let point = POINT {
            x: sys::get_x(wp as isize),
            y: sys::get_y(wp as isize),
        };
        crate::trace!("tray event {event:#x} uid {uid} at {},{}", point.x, point.y);
        match event {
            NIN_SELECT | NIN_KEYSELECT => flyout::toggle(Anchor::Icon { uid, point }),
            WM_CONTEXTMENU => self.show_menu(point),
            WM_MBUTTONUP => {
                if let Some(flow) = flow_of_uid(uid) {
                    self.toggle_mute_current(flow);
                }
            }
            _ => {}
        }
    }

    fn schedule_promotion(&self) {
        if self.demo || !self.read(|s| s.config.general.promote_tray_icons) {
            return;
        }
        self.promote_tries.set(0);
        self.set_timer(TIMER_PROMOTE, 700);
    }

    /// Windows hides new tray icons in the overflow flyout; ask it to show ours on the taskbar.
    fn promote_tick(&self) {
        let tries = self.promote_tries.get() + 1;
        self.promote_tries.set(tries);
        let mut done = false;
        if let Some(exe) = sys::exe_path() {
            let (found, changed) = sys::promote_tray_icons(&exe);
            crate::trace!("promote tray icons: found {found}, changed {changed}");
            done = found >= 2;
        }
        if done || tries >= 8 {
            self.kill_timer(TIMER_PROMOTE);
        } else {
            self.set_timer(TIMER_PROMOTE, 1500);
        }
    }

    // ---- context menu ---------------------------------------------------------------------

    fn show_menu(&self, at: POINT) {
        self.reload_config_if_changed();
        let model = self.read(|s| MenuModel::new(s, sys::autostart_enabled()));
        let version = version();
        let cmd = unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            add_group(menu, Flow::Render.title(), &model.outputs);
            add_separator(menu);
            add_group(menu, Flow::Capture.title(), &model.inputs);
            add_separator(menu);
            add_item(menu, CMD_SETTINGS, "Settings\u{2026}", MENU_ITEM_FLAGS(0));
            let auto = if model.autostart {
                MF_CHECKED
            } else {
                MENU_ITEM_FLAGS(0)
            };
            add_item(menu, CMD_AUTOSTART, "Start with Windows", auto);
            add_item(
                menu,
                CMD_SOUND,
                "Open Windows sound settings",
                MENU_ITEM_FLAGS(0),
            );
            add_separator(menu);
            add_item(
                menu,
                CMD_ABOUT,
                &format!("About audio-switcher v{version}"),
                MENU_ITEM_FLAGS(0),
            );
            add_item(menu, CMD_EXIT, "Exit", MENU_ITEM_FLAGS(0));

            sys::set_menu_theme(model.dark);
            let _ = SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
                at.x,
                at.y,
                Some(0),
                self.hwnd,
                None,
            );
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            cmd.0 as u32
        };
        self.run_command(cmd, &model);
    }

    fn run_command(&self, cmd: u32, model: &MenuModel) {
        match cmd {
            0 => {}
            CMD_SETTINGS => settings::open(Tab::Outputs),
            CMD_AUTOSTART => self.toggle_autostart(),
            CMD_SOUND => sys::shell_open("ms-settings:sound"),
            CMD_ABOUT => settings::open(Tab::General),
            CMD_EXIT => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            _ => {
                let pick = |rows: &[MenuRow]| {
                    rows.iter()
                        .find(|r| r.cmd == cmd)
                        .and_then(|r| r.device.clone())
                };
                if let Some(id) = pick(&model.outputs) {
                    self.switch_to(Flow::Render, &id);
                } else if let Some(id) = pick(&model.inputs) {
                    self.switch_to(Flow::Capture, &id);
                }
            }
        }
    }

    // ---- window messages ---------------------------------------------------------------------

    fn on_timer(&self, id: usize) {
        match id {
            TIMER_AUDIO => {
                self.kill_timer(TIMER_AUDIO);
                let dirty = self.backend.take_dirty();
                if dirty != 0 {
                    self.refresh(dirty);
                }
            }
            TIMER_THEME => {
                self.kill_timer(TIMER_THEME);
                self.refresh_theme();
                self.sync_tray();
                flyout::on_change();
                settings::on_change();
            }
            TIMER_TRAY => {
                if self.readd_tray.replace(false) {
                    for t in self.tray.borrow_mut().iter_mut() {
                        t.added = false;
                        t.key = None;
                    }
                }
                self.sync_tray();
            }
            TIMER_PROMOTE => self.promote_tick(),
            TIMER_NOTICE => {
                self.kill_timer(TIMER_NOTICE);
                self.st.borrow_mut().notice = None;
                flyout::on_change();
            }
            _ => {}
        }
    }

    fn shutdown(&self) {
        self.kill_timer(TIMER_TRAY);
        let mut t = self.tray.borrow_mut();
        for icon in t.iter_mut() {
            if icon.added {
                self.tray_remove(icon.uid);
                icon.added = false;
            }
            if let Some(h) = icon.hicon.take() {
                trayicon::destroy(h);
            }
        }
    }
}

fn tray_icon_px() -> u32 {
    let px = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) };
    px.max(16) as u32
}

/// What the tray icon of one flow shows: the glyph and colour of the current device, its volume.
fn tray_spec(view: &FlowView) -> (IconSpec, String) {
    let flow = view.flow;
    let title = flow.title();
    match view.current().filter(|s| s.is_connected()) {
        Some(slot) => {
            let vol = slot.volume;
            let level = vol.map(|v| v.level).unwrap_or(1.0);
            let muted = vol.map(|v| v.muted).unwrap_or(false);
            let spec = IconSpec {
                flow,
                glyph: slot.icon.glyph,
                color: slot.color,
                level: (level * 20.0).round() / 20.0,
                state: if muted {
                    IconState::Muted
                } else {
                    IconState::Normal
                },
            };
            let mut tip = format!("{title}: {}", slot.label);
            match vol {
                Some(v) if v.muted => tip.push_str(" \u{2014} muted"),
                Some(v) => tip.push_str(&format!(" \u{2014} {}%", pct(v.level))),
                None => {}
            }
            if let Some(note) = &view.comms_note {
                tip.push_str(&format!("\nCalls: {note}"));
            }
            (spec, tip)
        }
        None => {
            let spec = IconSpec {
                flow,
                glyph: icons::default_icon(flow).glyph,
                color: icons::NEUTRAL,
                level: 0.0,
                state: IconState::NoDevice,
            };
            (spec, format!("{title}: no device"))
        }
    }
}

// ---- menu helpers -----------------------------------------------------------------------------

struct MenuRow {
    cmd: u32,
    text: String,
    enabled: bool,
    checked: bool,
    device: Option<String>,
}

struct MenuModel {
    dark: bool,
    autostart: bool,
    outputs: Vec<MenuRow>,
    inputs: Vec<MenuRow>,
}

impl MenuModel {
    fn new(st: &State, autostart: bool) -> MenuModel {
        MenuModel {
            dark: st.theme.dark,
            autostart,
            outputs: menu_rows(&st.views[0], CMD_OUTPUT),
            inputs: menu_rows(&st.views[1], CMD_INPUT),
        }
    }
}

fn menu_rows(view: &FlowView, base: u32) -> Vec<MenuRow> {
    view.rows()
        .enumerate()
        .map(|(i, slot)| {
            let mut text = slot.label.clone();
            if slot.cfg_index.is_none() {
                text.push_str(" (not in your list)");
            }
            let connected = slot.is_connected();
            if connected {
                if let Some(v) = slot.volume {
                    if v.muted {
                        text.push_str("\tmuted");
                    } else {
                        text.push_str(&format!("\t{}%", pct(v.level)));
                    }
                }
            } else {
                text.push_str(&format!(" ({})", slot.status().to_lowercase()));
            }
            MenuRow {
                cmd: base + i as u32,
                text,
                enabled: connected,
                checked: view.is_current(slot),
                device: slot.connected_id().map(str::to_string),
            }
        })
        .collect()
}

unsafe fn add_item(menu: HMENU, cmd: u32, text: &str, flags: MENU_ITEM_FLAGS) {
    let text = sys::wide(&text.replace('&', "&&"));
    let _ = AppendMenuW(menu, MF_STRING | flags, cmd as usize, sys::pcwstr(&text));
}

unsafe fn add_separator(menu: HMENU) {
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
}

/// A disabled caption followed by one radio item per device.
unsafe fn add_group(menu: HMENU, title: &str, rows: &[MenuRow]) {
    add_item(menu, 0, title, MF_GRAYED);
    for r in rows {
        add_item(
            menu,
            r.cmd,
            &r.text,
            if r.enabled {
                MENU_ITEM_FLAGS(0)
            } else {
                MF_GRAYED
            },
        );
    }
    if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
        if let Some(on) = rows.iter().find(|r| r.checked) {
            let _ = CheckMenuRadioItem(menu, first.cmd, last.cmd, on.cmd, MF_BYCOMMAND.0);
        }
    }
}

// ---- window procedure and startup ------------------------------------------------------------

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if let Some(app) = try_app() {
        match msg {
            WM_APP_TRAY => {
                app.on_tray(wp.0, lp.0);
                return LRESULT(0);
            }
            WM_APP_AUDIO => {
                app.set_timer(TIMER_AUDIO, 60);
                return LRESULT(0);
            }
            WM_APP_SHOW => {
                flyout::show(Anchor::Auto);
                return LRESULT(0);
            }
            WM_TIMER => {
                app.on_timer(wp.0);
                return LRESULT(0);
            }
            // Delivered as sent messages: only arm a timer, the work happens later.
            WM_SETTINGCHANGE | WM_DISPLAYCHANGE | WM_DPICHANGED | WM_THEMECHANGED => {
                app.set_timer(TIMER_THEME, 150);
            }
            WM_DESTROY => app.shutdown(),
            _ => {
                let created = TASKBAR_CREATED.with(|t| t.get());
                if created != 0 && msg == created {
                    app.readd_tray.set(true);
                    app.set_timer(TIMER_TRAY, 300);
                    return LRESULT(0);
                }
            }
        }
    }
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn fatal(text: &str) {
    let text = sys::wide(text);
    unsafe {
        MessageBoxW(
            None,
            sys::pcwstr(&text),
            w!("audio-switcher"),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn demo_config() -> Config {
    let dev = |id: &str, name: &str, alias: &str, icon: &str, color: &str| DeviceCfg {
        id: id.into(),
        name: name.into(),
        alias: alias.into(),
        icon: icon.into(),
        color: color.into(),
    };
    Config {
        outputs: vec![
            dev(
                "demo-out-laptop",
                "Laptop Speakers (Contoso Audio)",
                "Laptop",
                "laptop",
                "blue",
            ),
            dev(
                "demo-out-room",
                "Speakers (Living Room Speaker)",
                "Living room",
                "speaker",
                "purple",
            ),
            dev(
                "demo-out-buds",
                "Headphones (Aurora Earbuds)",
                "Aurora Buds",
                "earbuds",
                "orange",
            ),
            dev(
                "demo-out-over",
                "Headphones (Nimbus Over-Ear)",
                "Nimbus",
                "headphones",
                "teal",
            ),
        ],
        inputs: vec![
            dev(
                "demo-in-buds",
                "Headset (Aurora Earbuds)",
                "Aurora Buds",
                "earbuds",
                "orange",
            ),
            dev(
                "demo-in-over",
                "Headset (Nimbus Over-Ear)",
                "Nimbus",
                "headset",
                "teal",
            ),
            dev(
                "demo-in-cam",
                "Microphone (USB Webcam)",
                "Webcam",
                "webcam",
                "green",
            ),
            dev(
                "demo-in-laptop",
                "Microphone Array (Contoso Audio)",
                "Laptop",
                "laptop",
                "blue",
            ),
        ],
        ..Config::default()
    }
}

/// Demo data without windows or tray icons, for documentation screenshots.
pub fn demo_state(dark: bool) -> State {
    let config = demo_config();
    let snapshot = Fake::demo().refresh(DIRTY_ALL);
    let views = [
        model::build_view(Flow::Render, &config, &snapshot),
        model::build_view(Flow::Capture, &config, &snapshot),
    ];
    State {
        config,
        config_path: None,
        config_mtime: None,
        snapshot,
        views,
        theme: Theme::for_mode(dark),
        warning: None,
        notice: None,
    }
}

/// First launch: offer every device that is plugged in; the user prunes the list in Settings.
fn seed_config(config: &mut Config, snap: &Snapshot) {
    for flow in Flow::ALL {
        let mut found: Vec<&crate::audio::Endpoint> = snap
            .endpoints
            .iter()
            .filter(|e| e.flow == flow && e.state.is_active())
            .collect();
        found.sort_by_key(|e| e.name.to_lowercase());
        let list = config.devices_mut(flow);
        for e in found {
            list.push(DeviceCfg {
                id: e.id.clone(),
                name: e.name.clone(),
                ..Default::default()
            });
        }
    }
}

const MAIN_CLASS: &str = "AudioSwitcherMain";

/// Asks the running instance to exit; false when none is running.
pub fn quit_running() -> bool {
    sys::close_instance(MAIN_CLASS)
}

pub fn run(opts: Options) -> i32 {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let code = run_inner(&opts);
    APP.with(|a| *a.borrow_mut() = None);
    unsafe { CoUninitialize() };
    code
}

fn run_inner(opts: &Options) -> i32 {
    let (class_name, mutex_name) = if opts.demo {
        ("AudioSwitcherMainDemo", "Local\\audio-switcher-demo")
    } else {
        (MAIN_CLASS, "Local\\audio-switcher-single-instance")
    };
    let Some(_lock) = sys::lock_instance(mutex_name) else {
        sys::post_to_instance(class_name, WM_APP_SHOW);
        return 0;
    };
    if !sys::register_class(class_name, Some(main_proc), WNDCLASS_STYLES(0), true) {
        fatal("Could not register the window class.");
        return 1;
    }
    TASKBAR_CREATED.with(|t| t.set(unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }));

    let class = sys::wide(class_name);
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            sys::pcwstr(&class),
            w!("audio-switcher"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(sys::hinstance()),
            None,
        )
    };
    let Ok(hwnd) = hwnd else {
        fatal("Could not create the application window.");
        return 1;
    };

    // The window exists before the backend: its notification threads post to it.
    let backend: Box<dyn Backend> = if opts.demo {
        Box::new(Fake::demo())
    } else {
        match Wasapi::new(hwnd, WM_APP_AUDIO) {
            Ok(b) => Box::new(b),
            Err(e) => {
                fatal(&format!("Could not open the Windows audio system.\n\n{e}"));
                return 1;
            }
        }
    };

    let (mut config, config_path, warning, first_run) = if opts.demo {
        (demo_config(), None, None, false)
    } else {
        let path = opts
            .config_path
            .clone()
            .unwrap_or_else(config::default_path);
        let loaded = config::load(&path);
        (loaded.config, Some(path), loaded.warning, !loaded.existed)
    };

    let snapshot = backend.refresh(DIRTY_ALL);
    if first_run {
        seed_config(&mut config, &snapshot);
        if let Some(path) = &config_path {
            if let Err(e) = config::save(path, &config) {
                crate::trace!("could not write the initial config: {e}");
            }
        }
    }
    crate::trace!(
        "audio-switcher v{} started: {} outputs and {} inputs configured, {} role(s) switched{}",
        env!("CARGO_PKG_VERSION"),
        config.outputs.len(),
        config.inputs.len(),
        config.roles().len(),
        if first_run { ", first run" } else { "" }
    );
    let config_mtime = config_path.as_deref().and_then(config::modified);
    let views = [
        model::build_view(Flow::Render, &config, &snapshot),
        model::build_view(Flow::Capture, &config, &snapshot),
    ];
    let theme = Theme::current();
    sys::set_menu_theme(theme.dark);

    let app = Rc::new(App {
        hwnd,
        demo: opts.demo,
        backend,
        st: RefCell::new(State {
            config,
            config_path,
            config_mtime,
            snapshot,
            views,
            theme,
            warning,
            notice: None,
        }),
        tray: RefCell::new([
            TrayIcon {
                uid: 1,
                added: false,
                hicon: None,
                key: None,
            },
            TrayIcon {
                uid: 2,
                added: false,
                hicon: None,
                key: None,
            },
        ]),
        readd_tray: Cell::new(false),
        promote_tries: Cell::new(0),
        refreshing: Cell::new(false),
        deferred: Cell::new(0),
    });
    APP.with(|a| *a.borrow_mut() = Some(app.clone()));

    flyout::create(hwnd);
    app.rebuild();
    app.schedule_promotion();
    if first_run {
        settings::open(Tab::Outputs);
    }

    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    flyout::destroy();
    settings::destroy();
    0
}

#[cfg(test)]
mod tests {
    use super::tip_units;

    #[test]
    fn short_tips_are_kept() {
        let units = tip_units("Output: Laptop \u{2014} 50%");
        assert_eq!(
            String::from_utf16(&units).unwrap(),
            "Output: Laptop \u{2014} 50%"
        );
    }

    #[test]
    fn long_tips_end_in_an_ellipsis_and_never_split_a_character() {
        let tip = "\u{1F3A7}".repeat(100);
        let units = tip_units(&tip);
        assert!(units.len() <= 127);
        assert_eq!(*units.last().unwrap(), 0x2026);
        assert!(String::from_utf16(&units).is_ok());
    }
}
