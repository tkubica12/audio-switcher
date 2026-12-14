//! Application core: owns the audio backend and the configuration, keeps the tray indicator
//! current, shows the right-click menu and routes every action coming from the UI.

use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::TryRecvError;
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
use crate::eq;
use crate::flyout::{self, Anchor};
use crate::model::{self, FlowView};
use crate::reconnect::{Outcome, Reconnect, Target};
use crate::settings::{self, Tab};
use crate::sys;
use crate::theme::Theme;
use crate::tip;
use crate::trayicon::{self, HalfSpec, IconSpec, IconState};

pub const WM_APP_TRAY: u32 = WM_APP + 1;
pub const WM_APP_AUDIO: u32 = WM_APP + 2;
pub const WM_APP_SHOW: u32 = WM_APP + 3;

const TIMER_AUDIO: usize = 1;
const TIMER_THEME: usize = 2;
const TIMER_TRAY: usize = 3;
const TIMER_PROMOTE: usize = 4;
const TIMER_NOTICE: usize = 5;
const TIMER_EQ: usize = 6;
const TIMER_SAVE: usize = 7;
const TIMER_RECONNECT: usize = 8;
const TIMER_DISCONNECT: usize = 9;

const NIN_SELECT: u32 = 0x400;
const NIN_KEYSELECT: u32 = 0x401;

/// Identifier of our one tray icon.
const TRAY_UID: u32 = 1;

const NOTICE_TTL: Duration = Duration::from_secs(6);

const CMD_SETTINGS: u32 = 100;
const CMD_AUTOSTART: u32 = 101;
const CMD_SOUND: u32 = 102;
const CMD_ABOUT: u32 = 103;
const CMD_EXIT: u32 = 104;
const CMD_EQ: u32 = 105;
const CMD_OUTPUT: u32 = 1000;
const CMD_INPUT: u32 = 2000;
const CMD_DISCONNECT: u32 = 3000;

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

pub fn pct(level: f32) -> u32 {
    (level.clamp(0.0, 1.0) * 100.0).round() as u32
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
    pub eq: eq::Probe,
    pub reconnect: Reconnect,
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

    /// The endpoint id a configured output stands for, connected or not.
    pub fn output_id(&self, index: usize) -> Option<String> {
        let slot = self.views[fi(Flow::Render)]
            .slots
            .iter()
            .find(|s| s.cfg_index == Some(index));
        slot.and_then(|s| s.id.clone())
            .or_else(|| self.config.outputs.get(index).map(|c| c.id.clone()))
            .filter(|id| !id.is_empty())
    }

    /// Equalizer APO sections for every output with an active equalizer.
    fn eq_entries(&self) -> Vec<eq::Entry> {
        let slots = &self.views[fi(Flow::Render)].slots;
        self.config
            .outputs
            .iter()
            .enumerate()
            .filter_map(|(i, cfg)| {
                let gains = eq::active(cfg.eq.as_ref())?;
                let id = self.output_id(i)?;
                let name = slots
                    .iter()
                    .find(|s| s.cfg_index == Some(i))
                    .map_or(cfg.name.as_str(), |s| s.name.as_str());
                Some(eq::Entry {
                    label: name.to_string(),
                    guid: eq::guid_of(&id).to_string(),
                    gains,
                })
            })
            .collect()
    }
}

#[derive(Clone, PartialEq)]
struct TrayKey {
    spec: IconSpec,
    size: u32,
    tip: String,
}

struct TrayIcon {
    added: bool,
    hicon: Option<HICON>,
    key: Option<TrayKey>,
}

pub struct App {
    pub hwnd: HWND,
    pub demo: bool,
    backend: Box<dyn Backend>,
    st: RefCell<State>,
    tray: RefCell<TrayIcon>,
    readd_tray: Cell<bool>,
    promote_tries: Cell<u32>,
    refreshing: Cell<bool>,
    deferred: Cell<u32>,
    /// What was last written to Equalizer APO's configuration.
    last_eq: RefCell<Option<String>>,
    /// The configuration changed without being saved yet (a slider is being dragged).
    pending_save: Cell<bool>,
    /// Keep at most one driver call alive, even if its UI deadline has expired.
    reconnect_worker: RefCell<Option<(u64, crate::audio::bluetooth::Completion)>>,
    /// The label of the device being disconnected and the driver call's result.
    disconnect_worker: RefCell<Option<(String, crate::audio::bluetooth::Completion)>>,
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
        self.check_reconnect();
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
        self.schedule_eq();
        self.sync_tray();
        flyout::on_change();
        settings::on_change();
    }

    // ---- equalizer ----------------------------------------------------------------------------

    /// Re-reads whether Equalizer APO is installed and enabled for the configured outputs.
    pub fn refresh_eq_probe(&self) {
        if self.demo {
            return;
        }
        let ids: Vec<String> = self.read(|st| {
            (0..st.config.outputs.len())
                .filter_map(|i| st.output_id(i))
                .collect()
        });
        let mut probe = eq::Probe::scan(ids.iter().map(String::as_str));
        let changed = {
            let mut st = self.st.borrow_mut();
            if probe.install == st.eq.install {
                probe.error = st.eq.error.take();
            } else {
                // Freshly installed or moved: write the files again.
                *self.last_eq.borrow_mut() = None;
            }
            let changed = st.eq != probe;
            st.eq = probe;
            changed
        };
        self.schedule_eq();
        if changed {
            flyout::on_change();
            settings::on_change();
        }
    }

    /// Equalizer APO and the file content it should have, when there is anything to write.
    fn eq_target(&self) -> Option<(eq::Install, String)> {
        if self.demo {
            return None;
        }
        self.read(|st| {
            let install = st.eq.install.clone()?;
            let used = st.config.outputs.iter().any(|d| d.eq.is_some());
            if !used && self.last_eq.borrow().is_none() && !install.our_file().exists() {
                return None;
            }
            Some((install, eq::render(&st.eq_entries())))
        })
    }

    fn schedule_eq(&self) {
        let Some((_, content)) = self.eq_target() else {
            return;
        };
        if self.last_eq.borrow().as_deref() != Some(content.as_str()) {
            self.set_timer(TIMER_EQ, 150);
        }
    }

    fn write_eq(&self) {
        self.kill_timer(TIMER_EQ);
        let Some((install, content)) = self.eq_target() else {
            return;
        };
        if self.last_eq.borrow().as_deref() == Some(content.as_str()) {
            return;
        }
        let result = eq::apply(&install, &content);
        *self.last_eq.borrow_mut() = Some(content);
        let error = result.err().map(|e| {
            crate::trace!("could not write the equalizer configuration: {e}");
            format!("Could not write the equalizer configuration: {e}")
        });
        let changed = {
            let mut st = self.st.borrow_mut();
            let changed = st.eq.error != error;
            st.eq.error = error.clone();
            changed
        };
        if let Some(e) = error {
            self.notice(e);
        }
        if changed {
            settings::on_change();
        }
    }

    /// Makes `id` the default device of its flow for the configured roles.
    pub fn switch_to(&self, flow: Flow, id: &str) {
        self.cancel_reconnect();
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

    /// Selects only a live endpoint, or requests a connection for this exact paired endpoint.
    pub fn select_device(&self, flow: Flow, id: &str) {
        let slot = self.read(|s| {
            s.view(flow)
                .rows()
                .find(|slot| slot.id.as_deref() == Some(id))
                .cloned()
        });
        let Some(slot) = slot else {
            self.notice("This device is no longer in the list.");
            return;
        };
        if slot.is_connected() {
            self.switch_to(flow, id);
            return;
        }
        if !slot.can_reconnect {
            self.notice(
                "This device cannot be connected from here. Check Windows Bluetooth settings.",
            );
            return;
        }
        if self.read(|s| s.reconnect.connecting(id)) {
            return;
        }
        self.drain_reconnect();
        if self.reconnect_worker.borrow().is_some() {
            self.notice("The previous Bluetooth driver request is still running. Please wait.");
            return;
        }
        let target = Target {
            flow,
            id: id.into(),
            label: slot.label,
        };
        let token = self.st.borrow_mut().reconnect.begin(target, Instant::now());
        self.request_reconnect(token, id);
        flyout::on_change();
    }

    fn request_reconnect(&self, token: u64, id: &str) {
        crate::trace!("request Bluetooth reconnect {id}");
        match self.backend.reconnect(id) {
            Ok(completion) => {
                *self.reconnect_worker.borrow_mut() = Some((token, completion));
                self.set_timer(TIMER_RECONNECT, 500);
            }
            Err(error) => {
                let outcome = self.st.borrow_mut().reconnect.complete(token, Err(error));
                self.handle_reconnect(outcome);
            }
        }
    }

    fn cancel_reconnect(&self) {
        if self.read(|s| s.reconnect.is_pending()) {
            crate::trace!("cancel pending Bluetooth selection");
        }
        self.st.borrow_mut().reconnect.cancel();
        self.kill_timer(TIMER_RECONNECT);
        flyout::on_change();
    }

    fn drain_reconnect(&self) {
        let completion = {
            let mut worker = self.reconnect_worker.borrow_mut();
            let Some((token, receiver)) = worker.as_ref() else {
                return;
            };
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    Err("The Bluetooth connection worker stopped.".into())
                }
            };
            let token = *token;
            *worker = None;
            (token, result)
        };
        let outcome = self
            .st
            .borrow_mut()
            .reconnect
            .complete(completion.0, completion.1);
        self.handle_reconnect(outcome);
    }

    fn check_reconnect(&self) {
        let outcome = {
            let mut st = self.st.borrow_mut();
            let st = &mut *st;
            st.reconnect.observe(&st.snapshot, Instant::now())
        };
        self.handle_reconnect(outcome);
    }

    fn handle_reconnect(&self, outcome: Option<Outcome>) {
        match outcome {
            Some(Outcome::Discover(probe)) => {
                crate::trace!(
                    "Bluetooth audio still disconnected, checking link: {}",
                    probe.id
                );
                if let Err(error) = self.backend.discover_link(probe) {
                    // The original audio request may still succeed without discovery.
                    crate::trace!("Bluetooth link discovery unavailable: {error}");
                }
            }
            Some(Outcome::Retry(token, id)) => {
                crate::trace!("Bluetooth link up, retrying audio: {id}");
                self.request_reconnect(token, &id);
            }
            Some(Outcome::Connected(target)) => {
                self.kill_timer(TIMER_RECONNECT);
                crate::trace!("Bluetooth endpoint active: {}", target.id);
                self.switch_to(target.flow, &target.id);
            }
            Some(Outcome::Failed(target, error)) => {
                self.kill_timer(TIMER_RECONNECT);
                crate::trace!("Bluetooth reconnect {}: {error}", target.id);
                self.notice(format!("{}: {error}", target.label));
            }
            None => {}
        }
    }

    /// Asks the Bluetooth driver to drop a connected device; endpoint notifications show the result.
    pub fn disconnect_device(&self, id: &str, label: &str) {
        self.drain_disconnect();
        if self.disconnect_worker.borrow().is_some() {
            self.notice("The previous Bluetooth disconnect is still running. Please wait.");
            return;
        }
        crate::trace!("request Bluetooth disconnect {id}");
        match self.backend.disconnect(id) {
            Ok(completion) => {
                *self.disconnect_worker.borrow_mut() = Some((label.to_string(), completion));
                self.set_timer(TIMER_DISCONNECT, 200);
            }
            Err(error) => self.notice(format!("{label}: {error}")),
        }
    }

    fn drain_disconnect(&self) {
        let (label, result) = {
            let mut worker = self.disconnect_worker.borrow_mut();
            let Some((label, receiver)) = worker.as_ref() else {
                return;
            };
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    Err("The Bluetooth disconnect worker stopped.".into())
                }
            };
            let label = label.clone();
            *worker = None;
            (label, result)
        };
        self.kill_timer(TIMER_DISCONNECT);
        match result {
            Ok(()) => self.refresh(DIRTY_ALL),
            Err(error) => {
                crate::trace!("Bluetooth disconnect {label}: {error}");
                self.notice(format!("{label}: {error}"));
                if !flyout::is_visible() {
                    flyout::show(Anchor::Auto);
                }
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
        self.cancel_reconnect();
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

    /// Like `update_config`, but saves a moment later: for changes made while dragging.
    pub fn update_config_live(&self, f: impl FnOnce(&mut Config)) {
        f(&mut self.st.borrow_mut().config);
        self.pending_save.set(true);
        self.set_timer(TIMER_SAVE, 800);
        self.rebuild();
    }

    /// Saves a change made by `update_config_live` now.
    pub fn flush_config(&self) {
        if self.pending_save.replace(false) {
            self.kill_timer(TIMER_SAVE);
            self.update_config(|_| {});
        }
    }

    /// Picks up edits made to the config file with a text editor.
    pub fn reload_config_if_changed(&self) {
        let (path, known) = self.read(|s| (s.config_path.clone(), s.config_mtime));
        let Some(path) = path else { return };
        if self.pending_save.get() {
            return;
        }
        let now = config::modified(&path);
        if now == known {
            return;
        }
        let loaded = config::load(&path);
        self.cancel_reconnect();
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

    fn tray_data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_UID,
            ..Default::default()
        }
    }

    fn tray_full(&self, icon: HICON, tip: &str) -> NOTIFYICONDATAW {
        let mut d = self.tray_data();
        d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        d.uCallbackMessage = WM_APP_TRAY;
        d.hIcon = icon;
        let units = tip::units(tip);
        d.szTip[..units.len()].copy_from_slice(&units);
        d
    }

    fn tray_add(&self, icon: HICON, tip: &str) -> bool {
        let mut d = self.tray_full(icon, tip);
        unsafe {
            if !Shell_NotifyIconW(NIM_ADD, &d).as_bool() {
                return false;
            }
            d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &d);
        }
        true
    }

    fn tray_modify(&self, icon: HICON, tip: &str) -> bool {
        let d = self.tray_full(icon, tip);
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &d).as_bool() }
    }

    fn tray_remove(&self) {
        let d = self.tray_data();
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &d);
        }
    }

    /// Brings the tray icon in line with the current default devices.
    pub fn sync_tray(&self) {
        let size = tray_icon_px();
        let (spec, tip) = self.read(|s| tray_spec(&s.views));
        let key = TrayKey {
            spec,
            size,
            tip: tip.clone(),
        };
        let (added, same) = {
            let t = self.tray.borrow();
            (t.added, t.key.as_ref() == Some(&key))
        };
        if added && same {
            return;
        }
        let Some(icon) = trayicon::render(&spec, size) else {
            self.set_timer(TIMER_TRAY, 2000);
            return;
        };
        let ok = if added {
            self.tray_modify(icon, &tip)
        } else {
            self.tray_add(icon, &tip)
        };
        {
            let mut t = self.tray.borrow_mut();
            if ok {
                if let Some(old) = t.hicon.replace(icon) {
                    trayicon::destroy(old);
                }
                t.added = true;
                t.key = Some(key);
            } else {
                trayicon::destroy(icon);
                t.added = false;
            }
        }
        if ok {
            self.kill_timer(TIMER_TRAY);
        } else {
            self.set_timer(TIMER_TRAY, 2000);
        }
    }

    /// Screen rectangle of our tray icon, when the shell knows it.
    pub fn tray_rect(&self) -> Option<RECT> {
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_UID,
            ..Default::default()
        };
        unsafe { Shell_NotifyIconGetRect(&id).ok() }
    }

    /// The half of the tray icon under a screen point (input on top, output below), when the
    /// point is on the icon.
    pub fn half_at(&self, point: POINT) -> Option<Flow> {
        let r = self.tray_rect()?;
        let inside =
            point.x >= r.left && point.x < r.right && point.y >= r.top && point.y < r.bottom;
        inside.then(|| trayicon::flow_at(point.y, r.top, r.bottom))
    }

    fn on_tray(&self, wp: usize, lp: isize) {
        let event = sys::loword(lp as usize);
        let point = POINT {
            x: sys::get_x(wp as isize),
            y: sys::get_y(wp as isize),
        };
        crate::trace!("tray event {event:#x} at {},{}", point.x, point.y);
        match event {
            NIN_SELECT => flyout::toggle(Anchor::Icon { point }),
            // A key press carries no pointer position to tell the halves apart by.
            NIN_KEYSELECT => flyout::toggle(Anchor::Auto),
            WM_CONTEXTMENU => self.show_menu(point),
            WM_MBUTTONUP => self.toggle_mute_current(self.half_at(point).unwrap_or(Flow::Render)),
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
            done = found >= 1;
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
            add_disconnect(menu, &model.bluetooth);
            add_separator(menu);
            add_item(menu, CMD_SETTINGS, "Settings\u{2026}", MENU_ITEM_FLAGS(0));
            add_item(menu, CMD_EQ, "Equalizer\u{2026}", MENU_ITEM_FLAGS(0));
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
            CMD_EQ => settings::open_equalizer(None),
            CMD_AUTOSTART => self.toggle_autostart(),
            CMD_SOUND => sys::shell_open("ms-settings:sound"),
            CMD_ABOUT => settings::open(Tab::General),
            CMD_EXIT => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            _ if model.bluetooth.iter().any(|r| r.cmd == cmd) => {
                let row = model.bluetooth.iter().find(|r| r.cmd == cmd);
                if let Some((id, label)) = row.and_then(|r| Some((r.device.as_deref()?, &r.text))) {
                    self.disconnect_device(id, label);
                }
            }
            _ => {
                let pick = |rows: &[MenuRow]| {
                    rows.iter()
                        .find(|r| r.cmd == cmd)
                        .and_then(|r| r.device.clone())
                };
                if let Some(id) = pick(&model.outputs) {
                    self.select_device(Flow::Render, &id);
                } else if let Some(id) = pick(&model.inputs) {
                    self.select_device(Flow::Capture, &id);
                }
                if self.read(|s| s.reconnect.is_pending() || s.notice.is_some()) {
                    flyout::show(Anchor::Auto);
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
                    let mut t = self.tray.borrow_mut();
                    t.added = false;
                    t.key = None;
                }
                self.sync_tray();
            }
            TIMER_PROMOTE => self.promote_tick(),
            TIMER_NOTICE => {
                self.kill_timer(TIMER_NOTICE);
                self.st.borrow_mut().notice = None;
                flyout::on_change();
            }
            TIMER_EQ => self.write_eq(),
            TIMER_SAVE => self.flush_config(),
            TIMER_DISCONNECT => self.drain_disconnect(),
            TIMER_RECONNECT => {
                self.drain_reconnect();
                if self.read(|s| s.reconnect.is_pending()) {
                    // Bounded fallback in case a driver misses its endpoint notification.
                    self.refresh(DIRTY_ALL);
                    flyout::on_change();
                } else {
                    self.kill_timer(TIMER_RECONNECT);
                }
            }
            _ => {}
        }
    }

    fn shutdown(&self) {
        self.cancel_reconnect();
        self.flush_config();
        self.write_eq();
        self.kill_timer(TIMER_TRAY);
        let mut t = self.tray.borrow_mut();
        if t.added {
            self.tray_remove();
            t.added = false;
        }
        if let Some(h) = t.hicon.take() {
            trayicon::destroy(h);
        }
    }
}

fn tray_icon_px() -> u32 {
    let px = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) };
    px.max(16) as u32
}

/// One half of the tray icon and the tooltip line that goes with it.
fn tray_half(view: &FlowView) -> (HalfSpec, tip::Line) {
    let head = format!("{}: ", view.flow.title());
    match view.current().filter(|s| s.is_connected()) {
        Some(slot) => {
            let vol = slot.volume;
            let state = if vol.is_some_and(|v| v.muted) {
                IconState::Muted
            } else {
                IconState::Normal
            };
            let tail = match vol {
                Some(v) if v.muted => " \u{2014} muted".to_string(),
                Some(v) => format!(" \u{2014} {}%", pct(v.level)),
                None => String::new(),
            };
            let half = HalfSpec::new(&slot.code, slot.color, vol.map_or(1.0, |v| v.level), state);
            let line = tip::Line {
                head,
                label: slot.label.clone(),
                tail,
            };
            (half, line)
        }
        None => {
            let line = tip::Line {
                head,
                label: "no device".into(),
                tail: String::new(),
            };
            (HalfSpec::no_device(), line)
        }
    }
}

/// What the tray icon shows: the input on top of the output, each as the short code and colour
/// of the current device with its volume, and the same in words for the tooltip.
fn tray_spec(views: &[FlowView; 2]) -> (IconSpec, String) {
    let (input, input_line) = tray_half(&views[fi(Flow::Capture)]);
    let (output, output_line) = tray_half(&views[fi(Flow::Render)]);
    let notes: Vec<String> = [Flow::Capture, Flow::Render]
        .into_iter()
        .filter_map(|flow| {
            let note = views[fi(flow)].comms_note.as_ref()?;
            Some(format!("{} for calls: {note}", flow.title()))
        })
        .collect();
    let tip = tip::compose(&[input_line, output_line], &notes);
    (IconSpec { input, output }, tip)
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
    bluetooth: Vec<MenuRow>,
}

impl MenuModel {
    fn new(st: &State, autostart: bool) -> MenuModel {
        MenuModel {
            dark: st.theme.dark,
            autostart,
            outputs: menu_rows(&st.views[0], CMD_OUTPUT, &st.reconnect),
            inputs: menu_rows(&st.views[1], CMD_INPUT, &st.reconnect),
            bluetooth: bluetooth_rows(&st.views),
        }
    }
}

/// One row per connected Bluetooth device: a headset's output and microphone are one device.
fn bluetooth_rows(views: &[FlowView; 2]) -> Vec<MenuRow> {
    let mut seen: Vec<String> = Vec::new();
    let mut rows = Vec::new();
    for slot in views.iter().flat_map(FlowView::rows) {
        let Some(id) = slot.connected_id().filter(|_| slot.can_disconnect) else {
            continue;
        };
        let device = crate::audio::adapter_of(&slot.name)
            .unwrap_or(&slot.name)
            .to_lowercase();
        if seen.contains(&device) {
            continue;
        }
        seen.push(device);
        rows.push(MenuRow {
            cmd: CMD_DISCONNECT + rows.len() as u32,
            text: slot.label.clone(),
            enabled: true,
            checked: false,
            device: Some(id.to_string()),
        });
    }
    rows
}

fn menu_rows(view: &FlowView, base: u32, reconnect: &Reconnect) -> Vec<MenuRow> {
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
                let status = slot
                    .id
                    .as_deref()
                    .and_then(|id| reconnect.status(id, Instant::now()))
                    .unwrap_or_else(|| slot.status().into());
                text.push_str(&format!(" ({})", status.to_lowercase()));
            }
            let connecting = slot
                .id
                .as_deref()
                .is_some_and(|id| reconnect.connecting(id));
            MenuRow {
                cmd: base + i as u32,
                text,
                enabled: slot.selectable() && !connecting,
                checked: view.is_current(slot),
                device: slot.id.clone().filter(|_| slot.selectable() && !connecting),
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

/// A "Disconnect Bluetooth" submenu, greyed when no Bluetooth device is connected.
unsafe fn add_disconnect(menu: HMENU, rows: &[MenuRow]) {
    const TITLE: &str = "Disconnect Bluetooth";
    let Some(sub) = (!rows.is_empty()).then(|| CreatePopupMenu().ok()).flatten() else {
        add_item(menu, 0, TITLE, MF_GRAYED);
        return;
    };
    for r in rows {
        add_item(sub, r.cmd, &r.text, MENU_ITEM_FLAGS(0));
    }
    let text = sys::wide(TITLE);
    let _ = AppendMenuW(
        menu,
        MF_STRING | MF_POPUP,
        sub.0 as usize,
        sys::pcwstr(&text),
    );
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
    let dev = |id: &str, name: &str, alias: &str, icon: &str, color: &str, short: &str| DeviceCfg {
        id: id.into(),
        name: name.into(),
        alias: alias.into(),
        short: short.into(),
        icon: icon.into(),
        color: color.into(),
        eq: None,
    };
    let mut config = Config {
        outputs: vec![
            dev(
                "demo-out-laptop",
                "Laptop Speakers (Contoso Audio)",
                "Laptop",
                "laptop",
                "blue",
                "",
            ),
            dev(
                "demo-out-room",
                "Speakers (Living Room Speaker)",
                "Living room",
                "speaker",
                "purple",
                "ST",
            ),
            dev(
                "demo-out-buds",
                "Headphones (Aurora Earbuds)",
                "Aurora Buds",
                "earbuds",
                "orange",
                "AB",
            ),
            dev(
                "demo-out-over",
                "Headphones (Nimbus Over-Ear)",
                "Nimbus",
                "headphones",
                "teal",
                "",
            ),
        ],
        inputs: vec![
            dev(
                "demo-in-buds",
                "Headset (Aurora Earbuds)",
                "Aurora Buds",
                "earbuds",
                "orange",
                "AB",
            ),
            dev(
                "demo-in-over",
                "Headset (Nimbus Over-Ear)",
                "Nimbus",
                "headset",
                "teal",
                "",
            ),
            dev(
                "demo-in-cam",
                "Microphone (USB Webcam)",
                "Webcam",
                "webcam",
                "green",
                "",
            ),
            dev(
                "demo-in-laptop",
                "Microphone Array (Contoso Audio)",
                "Laptop",
                "laptop",
                "blue",
                "",
            ),
        ],
        ..Config::default()
    };
    config.outputs[2].eq = Some(config::EqCfg {
        enabled: true,
        bands: eq::PRESETS[1].gains.to_vec(),
    });
    config
}

/// Demo data without windows or tray icons, for documentation screenshots.
pub fn demo_state(dark: bool) -> State {
    let config = demo_config();
    let snapshot = Fake::demo().refresh(DIRTY_ALL);
    let views = [
        model::build_view(Flow::Render, &config, &snapshot),
        model::build_view(Flow::Capture, &config, &snapshot),
    ];
    let eq = eq::Probe::demo(config.outputs.iter().map(|d| d.id.as_str()));
    State {
        config,
        config_path: None,
        config_mtime: None,
        snapshot,
        views,
        theme: Theme::for_mode(dark),
        warning: None,
        notice: None,
        eq,
        reconnect: Reconnect::default(),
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

/// Version 0.1 showed a second tray icon for the input; Windows keeps listing it in the taskbar
/// settings until the record it made for it is deleted.
fn forget_second_icon() {
    let removed = sys::exe_path().map_or(0, |exe| sys::remove_legacy_tray_entries(&exe));
    if removed > 0 {
        crate::trace!("removed {removed} stale tray icon record(s) of an older version");
    }
}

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
    let eq = if opts.demo {
        eq::Probe::demo(config.outputs.iter().map(|d| d.id.as_str()))
    } else {
        eq::Probe::default()
    };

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
            eq,
            reconnect: Reconnect::default(),
        }),
        tray: RefCell::new(TrayIcon {
            added: false,
            hicon: None,
            key: None,
        }),
        readd_tray: Cell::new(false),
        promote_tries: Cell::new(0),
        refreshing: Cell::new(false),
        deferred: Cell::new(0),
        last_eq: RefCell::new(None),
        pending_save: Cell::new(false),
        reconnect_worker: RefCell::new(None),
        disconnect_worker: RefCell::new(None),
    });
    APP.with(|a| *a.borrow_mut() = Some(app.clone()));

    flyout::create(hwnd);
    app.rebuild();
    app.refresh_eq_probe();
    app.schedule_promotion();
    if !opts.demo {
        forget_second_icon();
    }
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
mod reconnect_tests {
    use super::*;

    #[test]
    fn menu_offers_connect_and_retry_but_not_duplicate_requests() {
        let mut st = demo_state(false);
        let find = |rows: Vec<MenuRow>| rows.into_iter().find(|r| r.cmd == CMD_OUTPUT + 3).unwrap();
        let row = find(menu_rows(&st.views[0], CMD_OUTPUT, &st.reconnect));
        assert!(row.enabled);
        assert_eq!(row.device.as_deref(), Some("demo-out-over"));
        assert!(row.text.contains("connect bluetooth"));
        let token = st.reconnect.begin(
            Target {
                flow: Flow::Render,
                id: "demo-out-over".into(),
                label: "Headphones".into(),
            },
            Instant::now(),
        );
        let row = find(menu_rows(&st.views[0], CMD_OUTPUT, &st.reconnect));
        assert!(!row.enabled && row.device.is_none());
        assert!(row.text.contains("connecting"));
        st.reconnect.complete(token, Err("Driver error".into()));
        let row = find(menu_rows(&st.views[0], CMD_OUTPUT, &st.reconnect));
        assert!(row.enabled && row.text.contains("failed - retry"));
    }

    #[test]
    fn disconnect_lists_each_connected_bluetooth_device_once() {
        let st = demo_state(false);
        let rows = bluetooth_rows(&st.views);
        let ids: Vec<_> = rows.iter().filter_map(|r| r.device.as_deref()).collect();
        // The earbuds' output and microphone are one device; the unplugged headphones are absent.
        assert_eq!(ids, ["demo-out-buds"]);
        assert_eq!(rows[0].cmd, CMD_DISCONNECT);
    }
}
