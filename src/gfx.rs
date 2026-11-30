//! Direct2D / DirectWrite plumbing: factories, text formats, a window surface and a
//! small canvas with the handful of drawing primitives the UI needs.
//!
//! All coordinates handed to [`Canvas`] are in DIPs. Window surfaces apply the window
//! DPI to the render target, so layout code never multiplies by a scale factor.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;

use windows::core::{w, BOOL, HRESULT, PCWSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1RenderTarget, ID2D1SolidColorBrush,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection, IDWriteTextFormat,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows_numerics::{Matrix3x2, Vector2};

use crate::icons::Rgb;
use crate::sys::{wide, wide_nul_free};

pub type Color = D2D1_COLOR_F;

const D2DERR_RECREATE_TARGET: HRESULT = HRESULT(0x8899000Cu32 as i32);

pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

pub fn rgb(c: Rgb, a: f32) -> Color {
    rgba(c[0], c[1], c[2], a)
}

/// `0xRRGGBB`, opaque.
pub fn hex(v: u32) -> Color {
    rgba((v >> 16) as u8, (v >> 8) as u8, v as u8, 1.0)
}

pub fn with_alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

/// Rectangle in DIPs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }

    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    pub fn inset(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(
            self.x + dx,
            self.y + dy,
            (self.w - 2.0 * dx).max(0.0),
            (self.h - 2.0 * dy).max(0.0),
        )
    }

    pub fn to_d2d(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.right(),
            bottom: self.bottom(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Face {
    Ui,
    Icon,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug)]
pub struct Font {
    pub face: Face,
    pub size: f32,
    pub weight: i32,
}

impl Font {
    pub const fn ui(size: f32) -> Font {
        Font {
            face: Face::Ui,
            size,
            weight: 400,
        }
    }

    pub const fn semibold(size: f32) -> Font {
        Font {
            face: Face::Ui,
            size,
            weight: 600,
        }
    }

    pub const fn icons(size: f32) -> Font {
        Font {
            face: Face::Icon,
            size,
            weight: 400,
        }
    }
}

type FormatKey = (Face, u32, i32, Align);

pub struct Gfx {
    pub d2d: ID2D1Factory,
    pub dwrite: IDWriteFactory,
    ui_family: Vec<u16>,
    icon_family: Vec<u16>,
    formats: RefCell<HashMap<FormatKey, IDWriteTextFormat>>,
}

thread_local! {
    static GFX: &'static Gfx = Box::leak(Box::new(Gfx::new()));
}

/// Per-thread graphics singleton (the UI is single-threaded).
pub fn gfx() -> &'static Gfx {
    GFX.with(|g| *g)
}

impl Gfx {
    fn new() -> Gfx {
        let d2d: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }
                .expect("Direct2D is not available");
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
            .expect("DirectWrite is not available");
        let ui_family = pick_family(&dwrite, &["Segoe UI Variable Text", "Segoe UI", "Tahoma"]);
        let icon_family = pick_family(&dwrite, &["Segoe Fluent Icons", "Segoe MDL2 Assets"]);
        Gfx {
            d2d,
            dwrite,
            ui_family,
            icon_family,
            formats: RefCell::new(HashMap::new()),
        }
    }

    pub fn format(&self, font: Font, align: Align) -> IDWriteTextFormat {
        let key = (font.face, (font.size * 10.0) as u32, font.weight, align);
        if let Some(f) = self.formats.borrow().get(&key) {
            return f.clone();
        }
        let family = match font.face {
            Face::Ui => &self.ui_family,
            Face::Icon => &self.icon_family,
        };
        let fmt = unsafe {
            self.dwrite.CreateTextFormat(
                PCWSTR(family.as_ptr()),
                None::<&IDWriteFontCollection>,
                DWRITE_FONT_WEIGHT(font.weight),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font.size,
                w!("en-us"),
            )
        }
        .expect("cannot create text format");
        unsafe {
            let _ = fmt.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            if font.face == Face::Ui {
                if let Ok(sign) = self.dwrite.CreateEllipsisTrimmingSign(&fmt) {
                    let trimming = DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        delimiter: 0,
                        delimiterCount: 0,
                    };
                    let _ = fmt.SetTrimming(&trimming, &sign);
                }
            }
        }
        self.formats.borrow_mut().insert(key, fmt.clone());
        fmt
    }

    /// Width of `text` in DIPs when laid out on a single line.
    pub fn text_width(&self, text: &str, font: Font) -> f32 {
        let fmt = self.format(font, Align::Left);
        let chars = wide_nul_free(text);
        let Ok(layout) = (unsafe { self.dwrite.CreateTextLayout(&chars, &fmt, 10_000.0, 200.0) })
        else {
            return text.chars().count() as f32 * font.size * 0.55;
        };
        let mut m = DWRITE_TEXT_METRICS::default();
        if unsafe { layout.GetMetrics(&mut m) }.is_err() {
            return 0.0;
        }
        m.widthIncludingTrailingWhitespace
    }
}

fn pick_family(dw: &IDWriteFactory, candidates: &[&str]) -> Vec<u16> {
    let mut coll: Option<IDWriteFontCollection> = None;
    let _ = unsafe { dw.GetSystemFontCollection(&mut coll, false) };
    if let Some(coll) = coll {
        for name in candidates {
            let family = wide(name);
            let (mut index, mut exists) = (0u32, BOOL(0));
            let found =
                unsafe { coll.FindFamilyName(PCWSTR(family.as_ptr()), &mut index, &mut exists) }
                    .is_ok()
                    && exists.as_bool();
            if found {
                return family;
            }
        }
    }
    wide(candidates.last().copied().unwrap_or("Segoe UI"))
}

/// Drawing primitives on top of a render target and one reusable brush.
pub struct Canvas<'a> {
    rt: &'a ID2D1RenderTarget,
    brush: &'a ID2D1SolidColorBrush,
}

impl<'a> Canvas<'a> {
    pub fn new(rt: &'a ID2D1RenderTarget, brush: &'a ID2D1SolidColorBrush) -> Canvas<'a> {
        Canvas { rt, brush }
    }

    fn paint(&self, c: Color) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&c) };
        self.brush
    }

    pub fn clear(&self, c: Color) {
        unsafe { self.rt.Clear(Some(&c)) };
    }

    pub fn fill_rect(&self, r: Rect, c: Color) {
        unsafe { self.rt.FillRectangle(&r.to_d2d(), self.paint(c)) };
    }

    pub fn fill_round(&self, r: Rect, radius: f32, c: Color) {
        let rr = D2D1_ROUNDED_RECT {
            rect: r.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { self.rt.FillRoundedRectangle(&rr, self.paint(c)) };
    }

    pub fn stroke_round(&self, r: Rect, radius: f32, width: f32, c: Color) {
        let rr = D2D1_ROUNDED_RECT {
            rect: r.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.rt
                .DrawRoundedRectangle(&rr, self.paint(c), width, None)
        };
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, radius: f32, c: Color) {
        let e = D2D1_ELLIPSE {
            point: Vector2::new(cx, cy),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { self.rt.FillEllipse(&e, self.paint(c)) };
    }

    pub fn stroke_circle(&self, cx: f32, cy: f32, radius: f32, width: f32, c: Color) {
        let e = D2D1_ELLIPSE {
            point: Vector2::new(cx, cy),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { self.rt.DrawEllipse(&e, self.paint(c), width, None) };
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, c: Color) {
        unsafe {
            self.rt.DrawLine(
                Vector2::new(x0, y0),
                Vector2::new(x1, y1),
                self.paint(c),
                width,
                None,
            )
        };
    }

    pub fn push_clip(&self, r: Rect) {
        unsafe {
            self.rt
                .PushAxisAlignedClip(&r.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE)
        };
    }

    pub fn pop_clip(&self) {
        unsafe { self.rt.PopAxisAlignedClip() };
    }

    /// Single line of text, vertically centred in `r`, trimmed with an ellipsis.
    pub fn text(&self, s: &str, r: Rect, font: Font, align: Align, c: Color) {
        if s.is_empty() || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let fmt = gfx().format(font, align);
        let chars = wide_nul_free(s);
        unsafe {
            self.rt.DrawText(
                &chars,
                &fmt,
                &r.to_d2d(),
                self.paint(c),
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            )
        };
    }

    /// One icon-font glyph centred in `r`.
    pub fn glyph(&self, ch: char, r: Rect, size: f32, c: Color) {
        let mut buf = [0u8; 4];
        self.text(
            ch.encode_utf8(&mut buf),
            r,
            Font::icons(size),
            Align::Center,
            c,
        );
    }
}

/// A GDI memory bitmap with a Direct2D device-context render target bound to it. Windows
/// are painted by drawing here and copying the pixels out with `BitBlt`, so they present
/// through plain GDI redirection: there is no swap chain whose occlusion state could leave
/// a window blank, and the same code renders offscreen for screenshots.
pub struct Bitmap {
    dc: HDC,
    dib: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut c_void,
    size: (u32, u32),
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
}

impl Bitmap {
    pub fn new(w: u32, h: u32) -> Option<Bitmap> {
        let (w, h) = (w.max(1), h.max(1));
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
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
            // Software rendering keeps the GPU asleep and is plenty fast for a few rows of UI.
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let made = gfx().d2d.CreateDCRenderTarget(&props).and_then(|rt| {
                let brush = rt.CreateSolidColorBrush(&rgba(0, 0, 0, 1.0), None)?;
                Ok((rt, brush))
            });
            match made {
                Ok((rt, brush)) => Some(Bitmap {
                    dc,
                    dib,
                    previous,
                    bits,
                    size: (w, h),
                    rt,
                    brush,
                }),
                Err(e) => {
                    crate::trace!("render target ({w}x{h}): {e}");
                    SelectObject(dc, previous);
                    let _ = DeleteObject(dib.into());
                    let _ = DeleteDC(dc);
                    None
                }
            }
        }
    }

    /// Runs `draw` over the whole bitmap at `dpi`. Returns `false` when the device was lost
    /// and the bitmap must be rebuilt.
    pub fn draw(&self, dpi: u32, draw: impl FnOnce(&Canvas)) -> bool {
        let area = RECT {
            left: 0,
            top: 0,
            right: self.size.0 as i32,
            bottom: self.size.1 as i32,
        };
        unsafe {
            if let Err(e) = self.rt.BindDC(self.dc, &area) {
                crate::trace!("BindDC: {e}");
                return false;
            }
            let base: &ID2D1RenderTarget = &self.rt;
            base.SetDpi(dpi as f32, dpi as f32);
            base.BeginDraw();
            base.SetTransform(&Matrix3x2::identity());
            draw(&Canvas::new(base, &self.brush));
            match base.EndDraw(None, None) {
                Ok(()) => true,
                Err(e) => {
                    crate::trace!("EndDraw: {e}");
                    e.code() != D2DERR_RECREATE_TARGET
                }
            }
        }
    }

    /// Copies the bitmap to the top-left corner of `to`.
    pub fn blit(&self, to: HDC) {
        unsafe {
            let _ = BitBlt(
                to,
                0,
                0,
                self.size.0 as i32,
                self.size.1 as i32,
                Some(self.dc),
                0,
                0,
                SRCCOPY,
            );
        }
    }

    /// The pixels as `0x00RRGGBB`, row by row from the top.
    pub fn pixels(&self) -> &[u32] {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts(
                self.bits as *const u32,
                self.size.0 as usize * self.size.1 as usize,
            )
        }
    }

    pub fn pixels_mut(&mut self) -> &mut [u32] {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(
                self.bits as *mut u32,
                self.size.0 as usize * self.size.1 as usize,
            )
        }
    }

    /// The memory DC, for GDI calls such as `DrawIconEx`.
    pub fn dc(&self) -> HDC {
        self.dc
    }

    pub fn shot(&self) -> Shot {
        Shot {
            width: self.size.0,
            height: self.size.1,
            pixels: self.pixels().to_vec(),
        }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.dib.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// A finished image: `0x00RRGGBB` pixels, row by row from the top.
pub struct Shot {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

impl Shot {
    /// Writes a plain 32-bit bottom-up BMP.
    pub fn write_bmp(&self, path: &Path) -> Result<(), String> {
        let (w, h) = (self.width as usize, self.height as usize);
        let mut out = Vec::with_capacity(54 + w * h * 4);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&((54 + w * h * 4) as u32).to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(w as i32).to_le_bytes());
        out.extend_from_slice(&(h as i32).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&[0; 24]);
        for row in self.pixels.chunks_exact(w).rev() {
            for p in row {
                out.extend_from_slice(&p.to_le_bytes());
            }
        }
        std::fs::write(path, out).map_err(|e| e.to_string())
    }
}

/// Renders `draw` offscreen into a `w`×`h` pixel image (screenshots).
pub fn render_offscreen(w: u32, h: u32, dpi: u32, draw: impl FnOnce(&Canvas)) -> Option<Shot> {
    let bitmap = Bitmap::new(w, h)?;
    bitmap.draw(dpi, draw).then(|| bitmap.shot())
}

/// A window's drawing surface. The bitmap is created lazily and can be dropped while the
/// window is hidden.
pub struct Surface {
    hwnd: HWND,
    bitmap: Option<Bitmap>,
}

impl Surface {
    pub fn new(hwnd: HWND) -> Surface {
        Surface { hwnd, bitmap: None }
    }

    pub fn release(&mut self) {
        self.bitmap = None;
    }

    /// Draws the window's client area and copies it to `hdc` (the DC from `BeginPaint`).
    /// Returns `false` when the device was lost and the caller should repaint.
    pub fn paint(&mut self, hdc: HDC, dpi: u32, draw: impl FnOnce(&Canvas)) -> bool {
        let mut rc = RECT::default();
        if unsafe { GetClientRect(self.hwnd, &mut rc) }.is_err() {
            return true;
        }
        let size = (
            (rc.right - rc.left).max(1) as u32,
            (rc.bottom - rc.top).max(1) as u32,
        );
        if self.bitmap.as_ref().map(|b| b.size) != Some(size) {
            self.bitmap = Bitmap::new(size.0, size.1);
        }
        let Some(bitmap) = self.bitmap.as_ref() else {
            return true;
        };
        if !bitmap.draw(dpi, draw) {
            self.bitmap = None;
            return false;
        }
        bitmap.blit(hdc);
        true
    }
}
