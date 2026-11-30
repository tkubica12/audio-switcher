//! Developer tool: `--icon-sheet <file.bmp>` renders a contact sheet of the tray indicators
//! at the sizes Windows uses, on light and dark taskbar colours.

use std::path::Path;

use windows::Win32::UI::WindowsAndMessaging::{DrawIconEx, DI_NORMAL};

use crate::audio::Flow;
use crate::gfx::{Bitmap, Shot};
use crate::icons::{icon_by_key, PALETTE};
use crate::trayicon::{destroy, render, IconSpec, IconState};

fn spec(flow: Flow, key: &str, color: usize, level: f32, state: IconState) -> IconSpec {
    IconSpec {
        flow,
        glyph: icon_by_key(key).map(|i| i.glyph).unwrap_or('\u{E7F5}'),
        color: PALETTE[color % PALETTE.len()].1,
        level,
        state,
    }
}

fn samples() -> Vec<IconSpec> {
    use IconState::*;
    let o = Flow::Render;
    let i = Flow::Capture;
    vec![
        spec(o, "laptop", 0, 1.0, Normal),
        spec(o, "speaker", 3, 0.62, Normal),
        spec(o, "earbuds", 1, 0.30, Normal),
        spec(o, "headphones", 2, 0.08, Normal),
        spec(o, "monitor", 5, 0.5, Muted),
        spec(o, "speaker", 0, 0.0, NoDevice),
        spec(i, "earbuds", 1, 1.0, Normal),
        spec(i, "headset", 2, 0.70, Normal),
        spec(i, "webcam", 5, 0.40, Normal),
        spec(i, "microphone", 0, 0.20, Normal),
        spec(i, "laptop", 4, 0.5, Muted),
        spec(i, "microphone", 0, 0.0, NoDevice),
    ]
}

const LIGHT_TASKBAR: u32 = 0x00F3F3F3;
const DARK_TASKBAR: u32 = 0x001F1F1F;

fn draw(bitmap: &Bitmap, spec: &IconSpec, size: u32, x: u32, y: u32) {
    if let Some(icon) = render(spec, size) {
        unsafe {
            let _ = DrawIconEx(
                bitmap.dc(),
                x as i32,
                y as i32,
                icon,
                size as i32,
                size as i32,
                0,
                None,
                DI_NORMAL,
            );
        }
        destroy(icon);
    }
}

pub fn write(path: &str) -> Result<(), String> {
    let sizes = [16u32, 20, 24, 32];
    let specs = samples();
    let pad = 8u32;
    let cell = 32 + pad;
    let cols = specs.len() as u32;
    let rows = sizes.len() as u32 * 2;
    let (w, h) = (cols * cell + pad, rows * cell + pad);

    let mut bitmap = Bitmap::new(w, h).ok_or("cannot create the bitmap")?;
    for (row, size) in sizes.iter().enumerate() {
        for (variant, bg) in [LIGHT_TASKBAR, DARK_TASKBAR].into_iter().enumerate() {
            let y = pad + (row as u32 * 2 + variant as u32) * cell;
            let top = y.saturating_sub(pad / 2);
            let bottom = (y + cell - pad / 2).min(h);
            bitmap.pixels_mut()[(top * w) as usize..(bottom * w) as usize].fill(bg);
            for (col, s) in specs.iter().enumerate() {
                draw(&bitmap, s, *size, pad + col as u32 * cell, y);
            }
        }
    }
    bitmap.shot().write_bmp(Path::new(path))
}

/// The indicators at documentation size, outputs above inputs, on a taskbar colour.
pub fn strip(dark: bool) -> Option<Shot> {
    const SIZE: u32 = 64;
    const PAD: u32 = 16;
    let specs = samples();
    let per_row = (specs.len() / 2) as u32;
    let cell = SIZE + PAD;
    let mut bitmap = Bitmap::new(per_row * cell + PAD, 2 * cell + PAD)?;
    bitmap
        .pixels_mut()
        .fill(if dark { DARK_TASKBAR } else { LIGHT_TASKBAR });
    for (i, s) in specs.iter().enumerate() {
        let (col, row) = (i as u32 % per_row, i as u32 / per_row);
        draw(&bitmap, s, SIZE, PAD + col * cell, PAD + row * cell);
    }
    Some(bitmap.shot())
}
