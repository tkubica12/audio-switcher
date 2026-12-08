//! Command line handling. The tray app takes no arguments; the options exist for scripts and
//! diagnostics.

use std::path::PathBuf;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

use crate::audio::{self, Backend, Flow, Role, DIRTY_ALL};
use crate::{app, log, sheet, shot, sys, theme};

pub enum Command {
    Run(app::Options),
    Version,
    Help,
    List,
    Quit,
    IconSheet(String),
    Shots(PathBuf),
}

pub fn parse(args: &[String]) -> Result<Command, String> {
    let mut demo = false;
    let mut config_path = None;
    let mut command = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--version" | "-V" => command = Some(Command::Version),
            "--help" | "-h" | "/?" => command = Some(Command::Help),
            "--list" => command = Some(Command::List),
            "--quit" => command = Some(Command::Quit),
            "--demo" => demo = true,
            "--log" => log::enable(),
            "--theme" => match it.next().map(String::as_str) {
                Some("light") => theme::force(Some(false)),
                Some("dark") => theme::force(Some(true)),
                _ => return Err("--theme needs 'light' or 'dark'".to_string()),
            },
            "--config" => {
                let path = it.next().ok_or("--config needs a file path")?;
                config_path = Some(PathBuf::from(path));
            }
            "--icon-sheet" => {
                let path = it
                    .next()
                    .cloned()
                    .unwrap_or_else(|| "icons.bmp".to_string());
                command = Some(Command::IconSheet(path));
            }
            "--shots" => {
                let dir = it.next().ok_or("--shots needs a directory")?;
                command = Some(Command::Shots(PathBuf::from(dir)));
            }
            other => return Err(format!("Unknown option: {other}")),
        }
    }
    Ok(command.unwrap_or(Command::Run(app::Options { demo, config_path })))
}

pub fn dispatch(command: Command) -> i32 {
    match command {
        Command::Run(opts) => app::run(opts),
        Command::Version => {
            sys::attach_console();
            println!("audio-switcher {}", app::version());
            0
        }
        Command::Help => {
            sys::attach_console();
            print_help();
            0
        }
        Command::List => {
            sys::attach_console();
            list()
        }
        Command::Quit => {
            sys::attach_console();
            if app::quit_running() {
                println!("Asked the running audio-switcher to exit.");
                0
            } else {
                println!("audio-switcher is not running.");
                1
            }
        }
        Command::IconSheet(path) => {
            sys::attach_console();
            match sheet::write(&path) {
                Ok(()) => {
                    println!("wrote {path}");
                    0
                }
                Err(e) => {
                    eprintln!("icon sheet failed: {e}");
                    1
                }
            }
        }
        Command::Shots(dir) => {
            sys::attach_console();
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            match shot::write_all(&dir) {
                Ok(files) => {
                    files.iter().for_each(|f| println!("wrote {f}"));
                    0
                }
                Err(e) => {
                    eprintln!("screenshots failed: {e}");
                    1
                }
            }
        }
    }
}

pub fn print_help() {
    println!(
        "audio-switcher {}\n\
         A tray icon with the current input and output, and a one-click flyout to switch them.\n\
         \n\
         USAGE:\n    audio-switcher [OPTIONS]\n\
         \n\
         OPTIONS:\n\
         \x20   --config <FILE>   Use FILE instead of %APPDATA%\\audio-switcher\\config.toml\n\
         \x20   --list            Print every audio endpoint (state, default roles, volume) and exit\n\
         \x20   --quit            Ask the running instance to exit (exit code 1 if none is running)\n\
         \x20   --log             Write diagnostics to %LOCALAPPDATA%\\audio-switcher\\log.txt\n\
         \x20   --theme <MODE>    Use the 'light' or 'dark' palette instead of the Windows setting\n\
         \x20   -V, --version     Print the version and exit\n\
         \x20   -h, --help        Print this help and exit",
        app::version()
    );
}

/// Prints every endpoint the way the app sees it; handy for choosing devices and for bug reports.
fn list() -> i32 {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let backend = match audio::wasapi::Wasapi::new(HWND::default(), 0x8000) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let snap = backend.refresh(DIRTY_ALL);
    for flow in Flow::ALL {
        println!("{}:", flow.title().to_uppercase());
        let mut endpoints: Vec<_> = snap.endpoints.iter().filter(|e| e.flow == flow).collect();
        endpoints.sort_by_key(|e| (!e.state.is_active(), e.name.to_lowercase()));
        for e in endpoints {
            let marks: String = [
                (Role::Console, 'C'),
                (Role::Multimedia, 'M'),
                (Role::Communications, 'V'),
            ]
            .iter()
            .map(|(role, mark)| {
                if snap.default_id(flow, *role) == Some(e.id.as_str()) {
                    *mark
                } else {
                    '.'
                }
            })
            .collect();
            let volume = snap
                .volume(&e.id)
                .map(|v| {
                    format!(
                        "{:>3.0}%{}",
                        v.level * 100.0,
                        if v.muted { " muted" } else { "" }
                    )
                })
                .unwrap_or_default();
            println!(
                "  {marks} {:<14} ff={} {}  {}  [{}]{}",
                e.state.label(),
                e.form_factor,
                e.name,
                volume,
                e.id,
                if e.can_reconnect {
                    " [Bluetooth reconnect]"
                } else {
                    ""
                }
            );
        }
    }
    0
}
