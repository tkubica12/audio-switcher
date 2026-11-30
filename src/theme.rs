//! Light/dark palette and system accent colour.

use std::sync::atomic::{AtomicU8, Ordering};

use windows_registry::CURRENT_USER;

use crate::gfx::{hex, rgb, rgba, Color};
use crate::icons::Rgb;

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    /// Opaque window background.
    pub bg: Color,
    /// Hover overlay for rows and buttons.
    pub hover: Color,
    pub pressed: Color,
    /// Hairlines and borders.
    pub stroke: Color,
    pub text: Color,
    pub text2: Color,
    pub text_dim: Color,
    pub accent: Color,
    pub on_accent: Color,
    /// Unfilled part of sliders and toggles.
    pub track: Color,
    /// Background of the current row.
    pub selected: Color,
}

const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

/// 0 follows Windows, 1 forces the light and 2 the dark palette (`--theme`).
static FORCED: AtomicU8 = AtomicU8::new(0);

pub fn force(dark: Option<bool>) {
    let value = match dark {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    };
    FORCED.store(value, Ordering::Relaxed);
}

fn light_flag(name: &str) -> bool {
    CURRENT_USER
        .open(PERSONALIZE)
        .and_then(|k| k.get_u32(name))
        .map(|v| v != 0)
        .unwrap_or(true)
}

/// True when apps (and so our windows) use the light theme.
pub fn apps_use_light() -> bool {
    light_flag("AppsUseLightTheme")
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let f = |x: u8, y: u8| {
        (x as f32 + (y as f32 - x as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [f(a[0], b[0]), f(a[1], b[1]), f(a[2], b[2])]
}

/// Accent colour as Windows would use it for filled controls in the given theme.
pub fn accent_for_controls(dark: bool) -> Rgb {
    let palette = CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent")
        .and_then(|k| k.get_value("AccentPalette"))
        .ok()
        .map(|v| v.to_vec())
        .filter(|b| b.len() >= 20);
    // The palette is Light3, Light2, Light1, Base, Dark1, ... as RGBA quadruples.
    if let Some(p) = palette {
        let idx = if dark { 1 } else { 4 };
        return [p[idx * 4], p[idx * 4 + 1], p[idx * 4 + 2]];
    }
    let base = CURRENT_USER
        .open(r"Software\Microsoft\Windows\DWM")
        .and_then(|k| k.get_u32("AccentColor"))
        .map(|abgr| [abgr as u8, (abgr >> 8) as u8, (abgr >> 16) as u8])
        .unwrap_or([0x00, 0x78, 0xD4]);
    if dark {
        mix(base, [255, 255, 255], 0.35)
    } else {
        mix(base, [0, 0, 0], 0.15)
    }
}

impl Theme {
    pub fn current() -> Theme {
        match FORCED.load(Ordering::Relaxed) {
            1 => Theme::for_mode(false),
            2 => Theme::for_mode(true),
            _ => Theme::for_mode(!apps_use_light()),
        }
    }

    pub fn for_mode(dark: bool) -> Theme {
        let accent_rgb = accent_for_controls(dark);
        let accent = rgb(accent_rgb, 1.0);
        if dark {
            Theme {
                dark,
                bg: hex(0x2B2B2B),
                hover: rgba(255, 255, 255, 0.08),
                pressed: rgba(255, 255, 255, 0.05),
                stroke: rgba(255, 255, 255, 0.10),
                text: hex(0xFFFFFF),
                text2: rgba(255, 255, 255, 0.72),
                text_dim: rgba(255, 255, 255, 0.40),
                accent,
                on_accent: hex(0x000000),
                track: rgba(255, 255, 255, 0.34),
                selected: rgb(accent_rgb, 0.16),
            }
        } else {
            Theme {
                dark,
                bg: hex(0xF3F3F3),
                hover: rgba(0, 0, 0, 0.045),
                pressed: rgba(0, 0, 0, 0.03),
                stroke: rgba(0, 0, 0, 0.09),
                text: hex(0x1A1A1A),
                text2: rgba(0, 0, 0, 0.62),
                text_dim: rgba(0, 0, 0, 0.36),
                accent,
                on_accent: hex(0xFFFFFF),
                track: rgba(0, 0, 0, 0.30),
                selected: rgb(accent_rgb, 0.10),
            }
        }
    }
}
