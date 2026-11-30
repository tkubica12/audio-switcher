//! Small Win32 helpers shared by the UI modules.

use std::path::{Path, PathBuf};

use windows::core::{w, PCSTR, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, ERROR_CLASS_ALREADY_EXISTS, GENERIC_WRITE, HANDLE,
    HINSTANCE, HWND, POINT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Console::{
    AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
    STD_OUTPUT_HANDLE,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowW, LoadCursorW, LoadIconW, PostMessageW, RegisterClassExW,
    ASFW_ANY, HICON, IDC_ARROW, SW_SHOWNORMAL, WM_CLOSE, WNDCLASSEXW, WNDCLASS_STYLES, WNDPROC,
};
use windows_registry::{Type, CURRENT_USER};

/// UTF-16, NUL terminated.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16 without the terminating NUL.
pub fn wide_nul_free(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

pub fn pcwstr(buf: &[u16]) -> PCWSTR {
    PCWSTR(buf.as_ptr())
}

pub fn loword(v: usize) -> u32 {
    (v & 0xFFFF) as u32
}

pub fn hiword(v: usize) -> u32 {
    ((v >> 16) & 0xFFFF) as u32
}

pub fn get_x(lparam: isize) -> i32 {
    (lparam & 0xFFFF) as i16 as i32
}

pub fn get_y(lparam: isize) -> i32 {
    ((lparam >> 16) & 0xFFFF) as i16 as i32
}

pub fn dpi_of_window(hwnd: HWND) -> u32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        96
    } else {
        dpi
    }
}

pub fn dpi_of_monitor(mon: HMONITOR) -> u32 {
    let (mut x, mut y) = (0u32, 0u32);
    match unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut x, &mut y) } {
        Ok(()) if x > 0 => x,
        _ => 96,
    }
}

/// Monitor geometry: full rectangle, work area and DPI.
#[derive(Clone, Copy, Debug)]
pub struct MonitorGeom {
    pub full: windows::Win32::Foundation::RECT,
    pub work: windows::Win32::Foundation::RECT,
    pub dpi: u32,
}

fn geom_of(mon: HMONITOR) -> MonitorGeom {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let _ = unsafe { GetMonitorInfoW(mon, &mut info) };
    MonitorGeom {
        full: info.rcMonitor,
        work: info.rcWork,
        dpi: dpi_of_monitor(mon),
    }
}

pub fn monitor_at(pt: POINT) -> MonitorGeom {
    geom_of(unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) })
}

/// Opens a URL, folder or file with the shell's default handler.
pub fn shell_open(target: &str) {
    let t = wide(target);
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            pcwstr(&t),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn exe_path() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

pub fn hinstance() -> HINSTANCE {
    unsafe { GetModuleHandleW(PCWSTR::null()) }
        .map(|m| m.into())
        .unwrap_or_default()
}

/// Registers a window class with an arrow cursor and, optionally, the embedded app icon.
pub fn register_class(name: &str, proc: WNDPROC, style: WNDCLASS_STYLES, app_icon: bool) -> bool {
    let name = wide(name);
    let inst = hinstance();
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style,
            lpfnWndProc: proc,
            hInstance: inst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: if app_icon {
                // Resource id 1 is the icon embedded by build.rs (MAKEINTRESOURCE).
                LoadIconW(Some(inst), PCWSTR(std::ptr::without_provenance::<u16>(1)))
                    .unwrap_or_default()
            } else {
                HICON::default()
            },
            lpszClassName: pcwstr(&name),
            ..Default::default()
        };
        RegisterClassExW(&wc) != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS
    }
}

/// The GUI-subsystem exe has no console; borrow the parent's so that `--help`,
/// `--list` and friends can print when started from a terminal.
pub fn attach_console() {
    unsafe {
        let usable = |std: windows::Win32::System::Console::STD_HANDLE| {
            GetStdHandle(std)
                .map(|h| !h.is_invalid() && !h.0.is_null())
                .unwrap_or(false)
        };
        let (out_ok, err_ok) = (usable(STD_OUTPUT_HANDLE), usable(STD_ERROR_HANDLE));
        if out_ok && err_ok {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            return;
        }
        let Ok(console) = CreateFileW(
            w!("CONOUT$"),
            GENERIC_WRITE.0,
            FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) else {
            return;
        };
        if !out_ok {
            let _ = SetStdHandle(STD_OUTPUT_HANDLE, console);
        }
        if !err_ok {
            let _ = SetStdHandle(STD_ERROR_HANDLE, console);
        }
    }
}

/// Owns the named mutex that makes the app a singleton.
pub struct InstanceLock(#[allow(dead_code)] HANDLE);

/// `Some` when this is the first instance with `name`.
pub fn lock_instance(name: &str) -> Option<InstanceLock> {
    let name = wide(name);
    let handle = unsafe { CreateMutexW(None, false, pcwstr(&name)) }.ok()?;
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return None;
    }
    Some(InstanceLock(handle))
}

fn find_instance(class: &str) -> Option<HWND> {
    let class = wide(class);
    unsafe { FindWindowW(pcwstr(&class), PCWSTR::null()) }.ok()
}

/// Asks the already running instance (found by window class) to do something.
pub fn post_to_instance(class: &str, message: u32) -> bool {
    let Some(hwnd) = find_instance(class) else {
        return false;
    };
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        PostMessageW(Some(hwnd), message, WPARAM(0), Default::default()).is_ok()
    }
}

/// Asks the running instance to close its window, which removes its tray icons and exits.
pub fn close_instance(class: &str) -> bool {
    let Some(hwnd) = find_instance(class) else {
        return false;
    };
    unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), Default::default()).is_ok() }
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const RUN_VALUE: &str = "audio-switcher";

/// True when the Run entry exists and Windows has not been told to disable it.
pub fn autostart_enabled() -> bool {
    let present = CURRENT_USER
        .open(RUN_KEY)
        .and_then(|k| k.get_string(RUN_VALUE))
        .is_ok();
    if !present {
        return false;
    }
    // Task Manager and Settings flag a disabled entry with an odd first byte.
    CURRENT_USER
        .open(APPROVED_KEY)
        .and_then(|k| k.get_value(RUN_VALUE))
        .ok()
        .and_then(|v| v.first().copied())
        .map(|b| b & 1 == 0)
        .unwrap_or(true)
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    let err = |e: windows::core::Error| e.message();
    if enabled {
        let exe = exe_path().ok_or("cannot locate the executable")?;
        let run = CURRENT_USER.create(RUN_KEY).map_err(err)?;
        run.set_string(RUN_VALUE, format!("\"{}\"", exe.display()))
            .map_err(err)?;
        if let Ok(approved) = CURRENT_USER.create(APPROVED_KEY) {
            let _ = approved.set_bytes(
                RUN_VALUE,
                Type::Bytes,
                &[2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            );
        }
    } else {
        if let Ok(run) = CURRENT_USER.create(RUN_KEY) {
            let _ = run.remove_value(RUN_VALUE);
        }
        if let Ok(approved) = CURRENT_USER.create(APPROVED_KEY) {
            let _ = approved.remove_value(RUN_VALUE);
        }
    }
    Ok(())
}

const NOTIFY_ICON_SETTINGS: &str = r"Control Panel\NotifyIconSettings";

/// Windows 11 hides new tray icons in the overflow flyout. Marks our icons as promoted
/// (shown on the taskbar) unless the user already made a choice. Returns how many
/// entries of `exe` exist and how many were changed.
pub fn promote_tray_icons(exe: &Path) -> (usize, usize) {
    let Ok(root) = CURRENT_USER.create(NOTIFY_ICON_SETTINGS) else {
        return (0, 0);
    };
    let Ok(names) = root.keys() else {
        return (0, 0);
    };
    let (mut found, mut changed) = (0, 0);
    for name in names.collect::<Vec<_>>() {
        let Ok(key) = root.create(&name) else {
            continue;
        };
        let Ok(path) = key.get_string("ExecutablePath") else {
            continue;
        };
        if !Path::new(&path)
            .to_string_lossy()
            .eq_ignore_ascii_case(&exe.to_string_lossy())
        {
            continue;
        }
        found += 1;
        if key.get_u32("IsPromoted").is_err() && key.set_u32("IsPromoted", 1).is_ok() {
            changed += 1;
        }
    }
    (found, changed)
}

fn uxtheme_ordinal(ordinal: usize) -> Option<unsafe extern "system" fn() -> isize> {
    unsafe {
        let lib = LoadLibraryW(w!("uxtheme.dll")).ok()?;
        GetProcAddress(lib, PCSTR(ordinal as *const u8))
    }
}

/// Opts the process into dark (or light) native popup menus. Uses the undocumented
/// uxtheme ordinals every dark-mode-aware Win32 app relies on; harmless when missing.
pub fn set_menu_theme(dark: bool) {
    unsafe {
        if let Some(set_mode) = uxtheme_ordinal(135) {
            // 2 = force dark, 3 = force light.
            let set_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(set_mode);
            set_mode(if dark { 2 } else { 3 });
        }
        if let Some(flush) = uxtheme_ordinal(136) {
            flush();
        }
    }
}

pub fn set_dark_titlebar(hwnd: HWND, dark: bool) {
    let value: i32 = dark as i32;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(DWMWA_USE_IMMERSIVE_DARK_MODE.0),
            &value as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        )
    };
}
