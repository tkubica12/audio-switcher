#![windows_subsystem = "windows"]

mod app;
mod audio;
mod cli;
mod config;
mod eq;
mod flyout;
mod gfx;
mod icons;
mod log;
mod model;
mod pixfont;
mod reconnect;
mod settings;
mod sheet;
mod shot;
mod sys;
mod theme;
mod tip;
mod trayicon;
mod ui;

fn main() {
    log::enable_from_env();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match cli::parse(&args) {
        Ok(c) => c,
        Err(message) => {
            sys::attach_console();
            eprintln!("{message}\n");
            cli::print_help();
            std::process::exit(2);
        }
    };
    let code = cli::dispatch(command);
    std::process::exit(code);
}
