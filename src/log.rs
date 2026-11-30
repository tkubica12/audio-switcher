//! Diagnostic log, off unless `--log` is given or `AUDIO_SWITCHER_LOG=1` is set.
//! Lines go to `%LOCALAPPDATA%\audio-switcher\log.txt`, stamped with seconds since start.

use std::fmt::Arguments;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

static ENABLED: AtomicBool = AtomicBool::new(false);
static START: OnceLock<Instant> = OnceLock::new();
static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();

const MAX_BYTES: u64 = 1_000_000;

pub fn log_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|dir| PathBuf::from(dir).join("audio-switcher").join("log.txt"))
}

pub fn enable() {
    START.get_or_init(Instant::now);
    if let Some(path) = PATH.get_or_init(log_path) {
        if fs::metadata(path)
            .map(|m| m.len() > MAX_BYTES)
            .unwrap_or(false)
        {
            let _ = fs::remove_file(path);
        }
    }
    ENABLED.store(true, Ordering::Relaxed);
}

pub fn enable_from_env() {
    if std::env::var_os("AUDIO_SWITCHER_LOG").is_some_and(|v| v != "0") {
        enable();
    }
}

pub fn write(args: Arguments) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let Some(path) = PATH.get_or_init(log_path) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let seconds = START
            .get()
            .map(|s| s.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        let _ = writeln!(file, "[{seconds:9.3}] {args}");
    }
}

#[macro_export]
macro_rules! trace {
    ($($arg:tt)*) => {
        $crate::log::write(format_args!($($arg)*))
    };
}
