//! Developer tool: `--shots <dir>` renders documentation screenshots of the windows with demo
//! data. The windows are drawn offscreen, so the images carry exact colours and no personal
//! data, and are then placed on a backdrop with the corners, border and shadow Windows gives
//! a window.

use std::path::Path;

use crate::app;
use crate::audio::Flow;
use crate::flyout;
use crate::gfx::{self, Align, Rect, Shot};
use crate::settings::{self, Tab};
use crate::sheet;
use crate::theme::Theme;
use crate::ui;

/// 200 % scaling keeps the images crisp on high-density displays.
const DPI: u32 = 192;

/// Writes `flyout-light.bmp` and friends into `dir`; returns the files written.
pub fn write_all(dir: &Path) -> Result<Vec<String>, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut written = Vec::new();
    for (dark, name) in [(false, "light"), (true, "dark")] {
        let strip = sheet::strip(dark).ok_or("cannot render the tray icons")?;
        save(&strip, dir, &format!("tray-{name}"), &mut written)?;

        let mut st = app::demo_state(dark);
        let flyout =
            flyout::render(&st, DPI, Some((Flow::Render, 1))).ok_or("cannot render the flyout")?;
        save(
            &frame(&flyout, dark),
            dir,
            &format!("flyout-{name}"),
            &mut written,
        )?;

        let token = st.reconnect.begin(
            crate::reconnect::Target {
                flow: Flow::Render,
                id: "demo-out-over".into(),
                label: "Nimbus".into(),
            },
            std::time::Instant::now(),
        );
        for state in ["connecting", "failed"] {
            if state == "failed" {
                st.reconnect
                    .complete(token, Err("Device is unavailable".into()));
            }
            let page = flyout::render(&st, DPI, None).ok_or("cannot render Bluetooth status")?;
            save(
                &frame(&page, dark),
                dir,
                &format!("bluetooth-{state}-{name}"),
                &mut written,
            )?;
        }
        st.reconnect.cancel();

        let pages = [
            ("outputs", Tab::Outputs, None),
            ("inputs", Tab::Inputs, None),
            ("general", Tab::General, None),
            ("picker", Tab::Outputs, Some(1)),
            ("equalizer", Tab::Equalizer, Some(2)),
        ];
        for (stem, tab, device) in pages {
            let page = settings::render(&st, tab, DPI, device).ok_or("cannot render settings")?;
            let window = titled(&page, dark).ok_or("cannot render the title bar")?;
            save(
                &frame(&window, dark),
                dir,
                &format!("settings-{stem}-{name}"),
                &mut written,
            )?;
        }
    }
    Ok(written)
}

/// Adds a Windows 11 style title bar above a client-area image.
fn titled(client: &Shot, dark: bool) -> Option<Shot> {
    let s = DPI as f32 / 96.0;
    let theme = Theme::for_mode(dark);
    let width = client.width as f32 / s;
    let bar = gfx::render_offscreen(client.width, (32.0 * s).round() as u32, DPI, |c| {
        c.clear(theme.bg);
        let title = Rect::new(16.0, 0.0, 400.0, 32.0);
        c.text(
            "audio-switcher \u{2013} Settings",
            title,
            ui::FONT_SMALL,
            Align::Left,
            theme.text,
        );
        for (i, glyph) in ['\u{E921}', '\u{E922}', '\u{E8BB}'].into_iter().enumerate() {
            let cell = Rect::new(width - 46.0 * (3 - i) as f32, 0.0, 46.0, 32.0);
            c.glyph(glyph, cell, 10.0, theme.text);
        }
    })?;
    let mut pixels = bar.pixels;
    pixels.extend_from_slice(&client.pixels);
    Some(Shot {
        width: client.width,
        height: bar.height + client.height,
        pixels,
    })
}

fn save(shot: &Shot, dir: &Path, stem: &str, written: &mut Vec<String>) -> Result<(), String> {
    let path = dir.join(format!("{stem}.bmp"));
    shot.write_bmp(&path)?;
    written.push(path.display().to_string());
    Ok(())
}

/// Signed distance from a point to a rounded rectangle centred on `(cx, cy)`.
fn rounded_distance(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, radius: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - radius);
    let qy = (py - cy).abs() - (hy - radius);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
}

/// Puts a window image on a flat backdrop with rounded corners, a hairline border and a
/// soft shadow.
fn frame(win: &Shot, dark: bool) -> Shot {
    let s = DPI as f32 / 96.0;
    let margin = (32.0 * s) as u32;
    let (w, h) = (win.width + 2 * margin, win.height + 2 * margin);
    let backdrop: [f32; 3] = if dark {
        [0x18 as f32, 0x20 as f32, 0x2c as f32]
    } else {
        [0xcf as f32, 0xdc as f32, 0xec as f32]
    };
    let (border, border_alpha) = if dark { (255.0, 0.16) } else { (0.0, 0.24) };
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    let (hx, hy) = (win.width as f32 / 2.0, win.height as f32 / 2.0);
    let radius = 8.0 * s;
    let blur = 22.0 * s;
    let drop = 8.0 * s;

    let mut pixels = vec![0u32; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let t = (1.0 - rounded_distance(px, py, cx, cy + drop, hx, hy, radius) / blur)
                .clamp(0.0, 1.0);
            let shadow = 0.40 * t * t * (3.0 - 2.0 * t);
            let mut c = backdrop.map(|v| v * (1.0 - shadow));

            let d = rounded_distance(px, py, cx, cy, hx, hy, radius);
            let cover = (0.5 - d).clamp(0.0, 1.0);
            if cover > 0.0 {
                let (wx, wy) = (x.wrapping_sub(margin), y.wrapping_sub(margin));
                let p = win
                    .pixels
                    .get((wy * win.width + wx) as usize)
                    .copied()
                    .unwrap_or(0);
                let ring = (1.0 + d).clamp(0.0, 1.0) * border_alpha;
                let src = [(p >> 16) & 0xff, (p >> 8) & 0xff, p & 0xff]
                    .map(|v| v as f32 * (1.0 - ring) + border * ring);
                for i in 0..3 {
                    c[i] = c[i] * (1.0 - cover) + src[i] * cover;
                }
            }
            pixels[(y * w + x) as usize] =
                ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32;
        }
    }
    Shot {
        width: w,
        height: h,
        pixels,
    }
}
