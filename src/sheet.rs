//! Developer tool: `--icon-sheet <file.bmp>` renders a contact sheet of the tray indicator at
//! the sizes Windows uses, on light and dark taskbar colours, plus every drawable character
//! and the different ways of drawing the letters side by side.

use std::path::Path;

use windows::Win32::UI::WindowsAndMessaging::{DrawIconEx, DI_NORMAL};

use crate::gfx::{Bitmap, Shot};
use crate::icons::{Rgb, PALETTE};
use crate::trayicon::{destroy, render_with, HalfSpec, IconSpec, IconState, TextKind};

fn color(i: usize) -> Rgb {
    PALETTE[i % PALETTE.len()].1
}

fn half(code: &str, color_index: usize, level: f32, state: IconState) -> HalfSpec {
    HalfSpec::new(code, color(color_index), level, state)
}

fn icon(input: HalfSpec, output: HalfSpec) -> IconSpec {
    IconSpec { input, output }
}

/// Typical indicators: every state, every level range, light and dark ink.
pub fn samples() -> Vec<IconSpec> {
    use IconState::*;
    let none = HalfSpec::no_device;
    vec![
        icon(half("NB", 0, 0.78, Normal), half("NB", 0, 0.32, Normal)),
        icon(half("UG", 1, 1.0, Normal), half("ST", 2, 0.49, Normal)),
        icon(half("SC", 3, 0.07, Normal), half("SC", 3, 0.39, Normal)),
        icon(half("1M", 4, 0.5, Normal), half("1M", 4, 0.0, Normal)),
        icon(half("PH", 5, 0.3, Normal), half("PH", 5, 0.62, Normal)),
        icon(half("MI", 6, 0.8, Normal), half("SP", 7, 1.0, Normal)),
        icon(half("NB", 0, 0.5, Muted), half("ST", 2, 0.49, Normal)),
        icon(half("UG", 1, 1.0, Normal), half("NB", 0, 0.32, Muted)),
        icon(none(), half("ST", 2, 0.49, Normal)),
        icon(half("UG", 1, 0.5, Normal), none()),
        icon(none(), none()),
    ]
}

/// Every drawable character, two per chip, four per icon.
fn alphabet() -> Vec<IconSpec> {
    let chars: Vec<char> = ('A'..='Z').chain('0'..='9').chain(['-']).collect();
    let codes: Vec<String> = chars.chunks(2).map(|c| c.iter().collect()).collect();
    codes
        .chunks(2)
        .enumerate()
        .map(|(i, pair)| {
            let top = half(&pair[0], 2 * i, 0.6, IconState::Normal);
            let bottom = match pair.get(1) {
                Some(code) => half(code, 2 * i + 1, 0.6, IconState::Normal),
                None => HalfSpec::no_device(),
            };
            icon(top, bottom)
        })
        .collect()
}

const LIGHT_TASKBAR: u32 = 0x00F3F3F3;
const DARK_TASKBAR: u32 = 0x001F1F1F;

fn draw(bitmap: &Bitmap, spec: &IconSpec, size: u32, text: Option<TextKind>, x: u32, y: u32) {
    if let Some(icon) = render_with(spec, size, text) {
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

struct Row<'a> {
    background: u32,
    size: u32,
    text: Option<TextKind>,
    specs: &'a [IconSpec],
}

pub fn write(path: &str) -> Result<(), String> {
    let samples = samples();
    let alphabet = alphabet();
    let mut rows = Vec::new();
    for background in [LIGHT_TASKBAR, DARK_TASKBAR] {
        let mut add = |size, text, specs| {
            rows.push(Row {
                background,
                size,
                text,
                specs,
            })
        };
        for size in [16, 20, 24, 28, 32, 40] {
            add(size, None, &samples[..]);
        }
        for size in [16, 20, 24] {
            add(size, None, &alphabet[..]);
        }
        for (size, text) in [
            (16, TextKind::Pixel4x5),
            (16, TextKind::Vector),
            (20, TextKind::Pixel4x5),
            (20, TextKind::Pixel5x7),
            (20, TextKind::Vector),
            (24, TextKind::Pixel5x7),
            (24, TextKind::Vector),
            (28, TextKind::Pixel5x7),
            (28, TextKind::Vector),
        ] {
            add(size, Some(text), &samples[..]);
        }
    }

    let pad = 8u32;
    let cell = 40 + pad;
    let cols = rows.iter().map(|r| r.specs.len()).max().unwrap_or(0) as u32;
    let (w, h) = (cols * cell + pad, rows.len() as u32 * cell + pad);
    let mut bitmap = Bitmap::new(w, h).ok_or("cannot create the bitmap")?;
    for (i, row) in rows.iter().enumerate() {
        let y = pad + i as u32 * cell;
        let top = if i == 0 { 0 } else { y - pad / 2 };
        let bottom = if i + 1 == rows.len() {
            h
        } else {
            y + cell - pad / 2
        };
        bitmap.pixels_mut()[(top * w) as usize..(bottom * w) as usize].fill(row.background);
        for (col, spec) in row.specs.iter().enumerate() {
            draw(
                &bitmap,
                spec,
                row.size,
                row.text,
                pad + col as u32 * cell,
                y,
            );
        }
    }
    bitmap.shot().write_bmp(Path::new(path))
}

/// Nearest-neighbour enlargement, so every pixel of a small icon stays visible.
fn magnify(shot: &Shot, zoom: u32) -> Shot {
    let zoom = zoom as usize;
    let mut pixels = Vec::with_capacity(shot.pixels.len() * zoom * zoom);
    for row in shot.pixels.chunks_exact(shot.width as usize) {
        let wide: Vec<u32> = row.iter().flat_map(|&p| [p].repeat(zoom)).collect();
        for _ in 0..zoom {
            pixels.extend_from_slice(&wide);
        }
    }
    Shot {
        width: shot.width * zoom as u32,
        height: shot.height * zoom as u32,
        pixels,
    }
}

/// Some of the indicators as a 150 % display shows them (24 px), enlarged four times: two kinds of
/// device, two headsets told apart by their codes, a muted output and a missing input.
pub fn strip(dark: bool) -> Option<Shot> {
    const SIZE: u32 = 24;
    const PAD: u32 = 8;
    const PICK: [usize; 6] = [0, 1, 2, 3, 7, 8];
    let all = samples();
    let specs: Vec<&IconSpec> = PICK.iter().map(|&i| &all[i]).collect();
    let cell = SIZE + PAD;
    let mut bitmap = Bitmap::new(specs.len() as u32 * cell + PAD, SIZE + 2 * PAD)?;
    bitmap
        .pixels_mut()
        .fill(if dark { DARK_TASKBAR } else { LIGHT_TASKBAR });
    for (i, s) in specs.iter().enumerate() {
        draw(&bitmap, s, SIZE, None, PAD + i as u32 * cell, PAD);
    }
    Some(magnify(&bitmap.shot(), 4))
}
