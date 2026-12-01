//! Renders the single tray indicator into an `HICON`: two stacked chips, the default input on
//! top and the default output below. Each chip shows a two-letter device code on the device
//! colour and a small volume meter. Also home of the chip shape the flyout shares.

use std::cell::RefCell;
use std::ffi::c_void;

use windows::core::Interface;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DCRenderTarget, ID2D1RenderTarget, ID2D1SolidColorBrush, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyIcon, HICON, ICONINFO};

use crate::audio::Flow;
use crate::gfx::{gfx, rgb, rgba, Align, Canvas, Color, Font, Rect};
use crate::icons::{Rgb, NEUTRAL};
use crate::pixfont;

const RED: Rgb = [0xE5, 0x48, 0x4D];
const MUTED_GREY: Rgb = [0x6B, 0x70, 0x78];
const WHITE: Rgb = [0xFF, 0xFF, 0xFF];
const DARK_INK: Rgb = [0x14, 0x14, 0x14];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IconState {
    Normal,
    Muted,
    NoDevice,
}

/// What one half of the indicator shows.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct HalfSpec {
    /// Upper-case ASCII; a trailing space marks a one-character code.
    code: [u8; 2],
    color: Rgb,
    /// 0.0 ..= 1.0 in steps of 0.05, so equal specs draw equal icons.
    level: f32,
    state: IconState,
}

impl HalfSpec {
    pub fn new(code: &str, color: Rgb, level: f32, state: IconState) -> HalfSpec {
        let mut bytes = [b' '; 2];
        let mut n = 0;
        let usable = code
            .chars()
            .filter(|c| c.is_ascii() && pixfont::is_drawable(c.to_ascii_uppercase() as u8));
        for ch in usable.take(2) {
            bytes[n] = ch.to_ascii_uppercase() as u8;
            n += 1;
        }
        if n == 0 {
            bytes = *b"--";
        }
        HalfSpec {
            code: bytes,
            color,
            level: (level.clamp(0.0, 1.0) * 20.0).round() / 20.0,
            state,
        }
    }

    /// No connected default device.
    pub fn no_device() -> HalfSpec {
        HalfSpec::new("--", NEUTRAL, 0.0, IconState::NoDevice)
    }
}

/// The whole indicator: the default input above the default output.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct IconSpec {
    pub input: HalfSpec,
    pub output: HalfSpec,
}

/// Rounded square for outputs, circle for inputs: the shape alone tells them apart.
pub fn chip_shape(c: &Canvas, r: Rect, flow: Flow, fill: Color) {
    match flow {
        Flow::Render => c.fill_round(r, r.w * 0.24, fill),
        Flow::Capture => c.fill_circle(r.cx(), r.cy(), r.w / 2.0, fill),
    }
}

/// Which half of the indicator a vertical screen position falls on, given the icon's
/// screen rectangle: input on top, output below.
pub fn flow_at(y: i32, top: i32, bottom: i32) -> Flow {
    if y < top + (bottom - top) / 2 {
        Flow::Capture
    } else {
        Flow::Render
    }
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    [f(a[0], b[0]), f(a[1], b[1]), f(a[2], b[2])]
}

/// Relative luminance as defined by WCAG.
fn luminance(c: Rgb) -> f32 {
    let lin = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// White on the chip, unless dark ink is clearly easier to read (light colours).
pub fn ink_for(fill: Rgb) -> Rgb {
    if contrast(DARK_INK, fill) > 1.3 * contrast(WHITE, fill) {
        DARK_INK
    } else {
        WHITE
    }
}

fn chip_fill(half: &HalfSpec) -> Rgb {
    match half.state {
        IconState::Normal => half.color,
        IconState::Muted => mix(half.color, MUTED_GREY, 0.62),
        IconState::NoDevice => NEUTRAL,
    }
}

/// How the two characters are drawn.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextKind {
    /// Bitmap letters, 4×5 pixels: below 20 px.
    Pixel4x5,
    /// Bitmap letters, 5×7 pixels: 20 to 27 px.
    Pixel5x7,
    /// Segoe UI Semibold through DirectWrite: from 28 px on.
    Vector,
}

/// Where everything goes for one icon size, in whole pixels.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Layout {
    size: u32,
    chip_h: u32,
    radius: f32,
    text: TextKind,
    letter_gap: u32,
    meter_x: u32,
    meter_w: u32,
    meter_h: u32,
    /// Horizontal span `[left, right)` the letters are centred in.
    text_span: (u32, u32),
}

impl Layout {
    fn new(size: u32, text: Option<TextKind>) -> Layout {
        let size = size.max(16);
        // Two chips with a gap of at least two pixels between them.
        let chip_h = (size - 2) / 2;
        let text = text.unwrap_or(match size {
            0..=19 => TextKind::Pixel4x5,
            20..=27 => TextKind::Pixel5x7,
            _ => TextKind::Vector,
        });
        let margin = ((size as f32 * 0.08).round() as u32).max(1);
        let meter_w = match size {
            0..=21 => 2,
            22..=27 => 3,
            _ => (size as f32 * 0.1).round() as u32,
        };
        let meter_h = match text {
            TextKind::Pixel4x5 => 5,
            TextKind::Pixel5x7 => 7,
            TextKind::Vector => ((chip_h as f32 * 0.62).round() as u32).max(5),
        };
        let meter_x = size - margin - meter_w;
        Layout {
            size,
            chip_h,
            radius: (size as f32 * 0.09).max(1.0),
            text,
            letter_gap: if text == TextKind::Pixel5x7 && size >= 24 {
                2
            } else {
                1
            },
            meter_x,
            meter_w,
            meter_h: meter_h.min(chip_h),
            text_span: (margin, meter_x - margin),
        }
    }

    fn input_top(&self) -> u32 {
        0
    }

    fn output_top(&self) -> u32 {
        self.size - self.chip_h
    }
}

fn draw_pixels(c: &Canvas, rows: &[u8], width: u32, x: u32, y: u32, color: Color) {
    let lit = |bits: u8, dx: u32| bits >> (width - 1 - dx) & 1 == 1;
    for (dy, &bits) in rows.iter().enumerate() {
        let mut dx = 0;
        while dx < width {
            if !lit(bits, dx) {
                dx += 1;
                continue;
            }
            let start = dx;
            while dx < width && lit(bits, dx) {
                dx += 1;
            }
            let run = Rect::new(
                (x + start) as f32,
                (y + dy as u32) as f32,
                (dx - start) as f32,
                1.0,
            );
            c.fill_rect(run, color);
        }
    }
}

fn draw_code(c: &Canvas, code: &[u8; 2], top: u32, l: &Layout, color: Color) {
    let mut chars = [0u8; 2];
    let mut n = 0;
    for &b in code.iter().filter(|b| **b != b' ') {
        chars[n] = b;
        n += 1;
    }
    if n == 0 {
        return;
    }
    let chars = &chars[..n];
    let (left, right) = l.text_span;
    match l.text {
        TextKind::Pixel4x5 | TextKind::Pixel5x7 => {
            let (gw, gh) = if l.text == TextKind::Pixel4x5 {
                (4, 5)
            } else {
                (5, 7)
            };
            let n = n as u32;
            let width = n * gw + (n - 1) * l.letter_gap;
            let x0 = left + (right - left).saturating_sub(width) / 2;
            let y0 = top + l.chip_h.saturating_sub(gh) / 2;
            for (i, &ch) in chars.iter().enumerate() {
                let x = x0 + i as u32 * (gw + l.letter_gap);
                if gw == 4 {
                    draw_pixels(c, &pixfont::glyph_4x5(ch), 4, x, y0, color);
                } else {
                    draw_pixels(c, &pixfont::glyph_5x7(ch), 5, x, y0, color);
                }
            }
        }
        TextKind::Vector => {
            let text = std::str::from_utf8(chars).unwrap_or("--");
            let span = (right - left) as f32;
            let mut em = l.chip_h as f32 * 0.88;
            let width = gfx().text_width(text, Font::semibold(em));
            if width > span {
                em *= span / width;
            }
            // Capitals sit low in a line box; lift them to the optical middle of the chip.
            let area = Rect::new(left as f32, top as f32 - em * 0.06, span, l.chip_h as f32);
            c.text(text, area, Font::semibold(em), Align::Center, color);
        }
    }
}

/// Filled rows of a meter `h` pixels tall: any sound shows a pixel, anything below full
/// leaves a gap, so the ends of the scale stay distinguishable.
fn meter_rows(level: f32, h: u32) -> u32 {
    let level = level.clamp(0.0, 1.0);
    let rows = (level * h as f32).round() as u32;
    if level > 0.0 && rows == 0 {
        1
    } else if level < 1.0 && rows >= h {
        h - 1
    } else {
        rows
    }
}

fn draw_meter(c: &Canvas, level: f32, top: u32, l: &Layout, ink: Rgb) {
    let y = top + (l.chip_h - l.meter_h) / 2;
    let (x, w, h) = (l.meter_x as f32, l.meter_w as f32, l.meter_h as f32);
    c.fill_rect(Rect::new(x, y as f32, w, h), rgb(ink, 0.35));
    let rows = meter_rows(level, l.meter_h);
    if rows > 0 {
        let r = rows as f32;
        c.fill_rect(Rect::new(x, y as f32 + h - r, w, r), rgb(ink, 1.0));
    }
}

/// A red cross where the meter would be.
fn draw_muted_mark(c: &Canvas, top: u32, l: &Layout) {
    let red = rgb(RED, 1.0);
    if l.text == TextKind::Vector {
        let side = (l.meter_w + 2) as f32;
        let cx = l.meter_x as f32 + l.meter_w as f32 / 2.0;
        let cy = top as f32 + l.chip_h as f32 / 2.0;
        let (a, b) = (side / 2.0, side / 2.0);
        let width = (l.size as f32 * 0.06).max(1.5);
        c.line(cx - a, cy - b, cx + a, cy + b, width, red);
        c.line(cx - a, cy + b, cx + a, cy - b, width, red);
    } else {
        // A bigger cross where the bitmap letters leave room for it.
        let side: u32 = if l.size >= 22 { 5 } else { 3 };
        let x = l.meter_x + l.meter_w - side;
        let y = top + (l.chip_h - side) / 2;
        for d in 0..side {
            for dx in [d, side - 1 - d] {
                c.fill_rect(Rect::new((x + dx) as f32, (y + d) as f32, 1.0, 1.0), red);
            }
        }
    }
}

fn draw_half(c: &Canvas, half: &HalfSpec, top: u32, l: &Layout) {
    let fill = chip_fill(half);
    let chip = Rect::new(0.0, top as f32, l.size as f32, l.chip_h as f32);
    c.fill_round(chip, l.radius, rgb(fill, 1.0));
    let (ink, alpha) = match half.state {
        IconState::Normal => (ink_for(fill), 1.0),
        IconState::Muted => (WHITE, 0.92),
        IconState::NoDevice => (WHITE, 0.55),
    };
    draw_code(c, &half.code, top, l, rgb(ink, alpha));
    match half.state {
        IconState::Normal => draw_meter(c, half.level, top, l, ink),
        IconState::Muted => draw_muted_mark(c, top, l),
        IconState::NoDevice => {}
    }
}

fn draw_icon(c: &Canvas, spec: &IconSpec, l: &Layout) {
    draw_half(c, &spec.input, l.input_top(), l);
    draw_half(c, &spec.output, l.output_top(), l);
}

struct Renderer {
    size: u32,
    dc: HDC,
    dib: HBITMAP,
    previous: HGDIOBJ,
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
}

impl Renderer {
    fn new(size: u32) -> Option<Renderer> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size as i32,
                    biHeight: -(size as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let Ok(dib) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(dc);
                return None;
            };
            let previous = SelectObject(dc, dib.into());
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt = gfx().d2d.CreateDCRenderTarget(&props).ok()?;
            let brush = rt.CreateSolidColorBrush(&rgba(0, 0, 0, 1.0), None).ok()?;
            Some(Renderer {
                size,
                dc,
                dib,
                previous,
                rt,
                brush,
            })
        }
    }

    fn render(&self, spec: &IconSpec, layout: &Layout) -> Option<HICON> {
        let s = self.size as i32;
        unsafe {
            let area = RECT {
                left: 0,
                top: 0,
                right: s,
                bottom: s,
            };
            self.rt.BindDC(self.dc, &area).ok()?;
            let base: ID2D1RenderTarget = self.rt.cast().ok()?;
            base.BeginDraw();
            base.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            base.Clear(Some(&rgba(0, 0, 0, 0.0)));
            draw_icon(&Canvas::new(&base, &self.brush), spec, layout);
            base.EndDraw(None, None).ok()?;

            // A bitmap must not be selected into a DC while an icon is built from it.
            SelectObject(self.dc, self.previous);
            let mask_bytes = vec![0u8; (s as usize).div_ceil(16) * 2 * s as usize];
            let mask = CreateBitmap(s, s, 1, 1, Some(mask_bytes.as_ptr() as *const c_void));
            let info = ICONINFO {
                fIcon: true.into(),
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: mask,
                hbmColor: self.dib,
            };
            let icon = CreateIconIndirect(&info).ok();
            let _ = DeleteObject(mask.into());
            SelectObject(self.dc, self.dib.into());
            icon
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.dib.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

thread_local! {
    static RENDERER: RefCell<Option<Renderer>> = const { RefCell::new(None) };
}

/// Renders the indicator at `size`×`size` pixels. The caller owns the icon.
pub fn render(spec: &IconSpec, size: u32) -> Option<HICON> {
    render_with(spec, size, None)
}

/// Like [`render`], optionally forcing how the letters are drawn (contact sheet only).
pub fn render_with(spec: &IconSpec, size: u32, text: Option<TextKind>) -> Option<HICON> {
    let size = size.max(16);
    let layout = Layout::new(size, text);
    RENDERER.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.as_ref().map(|r| r.size) != Some(size) {
            *slot = Renderer::new(size);
        }
        slot.as_ref().and_then(|r| r.render(spec, &layout))
    })
}

pub fn destroy(icon: HICON) {
    if !icon.is_invalid() {
        let _ = unsafe { DestroyIcon(icon) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::PALETTE;

    fn palette(name: &str) -> Rgb {
        PALETTE.iter().find(|(n, _)| *n == name).unwrap().1
    }

    #[test]
    fn codes_are_cleaned_up() {
        let code = |s: &str| HalfSpec::new(s, NEUTRAL, 1.0, IconState::Normal).code;
        assert_eq!(&code("ph"), b"PH");
        assert_eq!(&code("1m"), b"1M");
        assert_eq!(&code("s"), b"S ");
        assert_eq!(&code("abc"), b"AB");
        assert_eq!(&code("\u{10D}x"), b"X ");
        assert_eq!(&code(""), b"--");
        assert_eq!(&code("??"), b"--");
    }

    #[test]
    fn levels_are_quantised_so_equal_icons_compare_equal() {
        let at = |l: f32| HalfSpec::new("PH", NEUTRAL, l, IconState::Normal);
        assert_eq!(at(0.50), at(0.51));
        assert_ne!(at(0.50), at(0.60));
        assert_eq!(at(7.0), at(1.0));
        assert_eq!(at(-1.0), at(0.0));
    }

    #[test]
    fn meter_shows_any_sound_and_never_looks_full_below_100() {
        assert_eq!(meter_rows(0.0, 7), 0);
        assert_eq!(meter_rows(0.01, 7), 1);
        assert_eq!(meter_rows(0.5, 7), 4);
        assert_eq!(meter_rows(0.97, 7), 6);
        assert_eq!(meter_rows(1.0, 7), 7);
        assert_eq!(meter_rows(0.97, 5), 4);
    }

    #[test]
    fn ink_is_dark_only_on_light_colours() {
        for name in ["blue", "purple", "pink", "slate"] {
            assert_eq!(ink_for(palette(name)), WHITE, "{name}");
        }
        for name in ["orange", "teal", "green", "amber"] {
            assert_eq!(ink_for(palette(name)), DARK_INK, "{name}");
        }
        assert_eq!(ink_for(NEUTRAL), WHITE);
    }

    #[test]
    fn layout_fits_at_every_size_and_text_kind() {
        for size in 16..=64 {
            for text in [
                None,
                Some(TextKind::Pixel4x5),
                Some(TextKind::Pixel5x7),
                Some(TextKind::Vector),
            ] {
                if size < 20 && text == Some(TextKind::Pixel5x7) {
                    continue;
                }
                let l = Layout::new(size, text);
                let what = format!("size {size}, {text:?}");
                assert!(l.input_top() + l.chip_h + 2 <= l.output_top(), "{what}");
                assert_eq!(l.output_top() + l.chip_h, size, "{what}");
                assert!(l.meter_h <= l.chip_h, "{what}");
                assert!(l.meter_x + l.meter_w < size, "{what}");
                assert!(l.text_span.0 < l.text_span.1, "{what}");
                assert!(l.text_span.1 <= l.meter_x, "{what}");
                let (gw, gh) = match l.text {
                    TextKind::Pixel4x5 => (4, 5),
                    TextKind::Pixel5x7 => (5, 7),
                    TextKind::Vector => continue,
                };
                assert!(gh <= l.chip_h, "{what}");
                let two = 2 * gw + l.letter_gap;
                assert!(l.text_span.1 - l.text_span.0 >= two, "{what}");
            }
        }
    }

    #[test]
    fn pixel_fonts_are_used_where_a_vector_font_would_blur() {
        assert_eq!(Layout::new(16, None).text, TextKind::Pixel4x5);
        assert_eq!(Layout::new(20, None).text, TextKind::Pixel5x7);
        assert_eq!(Layout::new(24, None).text, TextKind::Pixel5x7);
        assert_eq!(Layout::new(28, None).text, TextKind::Vector);
    }

    #[test]
    fn halves_are_told_apart_by_height() {
        assert_eq!(flow_at(100, 100, 140), Flow::Capture);
        assert_eq!(flow_at(119, 100, 140), Flow::Capture);
        assert_eq!(flow_at(120, 100, 140), Flow::Render);
        assert_eq!(flow_at(139, 100, 140), Flow::Render);
    }
}
