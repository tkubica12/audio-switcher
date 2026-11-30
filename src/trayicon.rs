//! Renders the two tray indicators (a coloured chip with the device glyph, a volume
//! bar and a mute slash) into `HICON`s, plus the chip shape shared with the flyout.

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
use crate::gfx::{gfx, rgb, rgba, Canvas, Color, Rect};
use crate::icons::{Rgb, NEUTRAL};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IconState {
    Normal,
    Muted,
    NoDevice,
}

#[derive(Clone, Copy, Debug)]
pub struct IconSpec {
    pub flow: Flow,
    pub glyph: char,
    pub color: Rgb,
    /// 0.0 ..= 1.0
    pub level: f32,
    pub state: IconState,
}

/// Rounded square for outputs, circle for inputs: the shape alone tells them apart.
pub fn chip_shape(c: &Canvas, r: Rect, flow: Flow, fill: Color) {
    match flow {
        Flow::Render => c.fill_round(r, r.w * 0.24, fill),
        Flow::Capture => c.fill_circle(r.cx(), r.cy(), r.w / 2.0, fill),
    }
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    [f(a[0], b[0]), f(a[1], b[1]), f(a[2], b[2])]
}

const RED: Rgb = [0xE5, 0x48, 0x4D];

/// Draws the indicator into a square of `s` pixels.
fn draw_indicator(c: &Canvas, spec: &IconSpec, s: f32) {
    let full = Rect::new(0.0, 0.0, s, s);
    let fill = match spec.state {
        IconState::Normal => spec.color,
        IconState::Muted => mix(spec.color, [0x6B, 0x70, 0x78], 0.62),
        IconState::NoDevice => NEUTRAL,
    };
    chip_shape(c, full, spec.flow, rgb(fill, 1.0));

    let has_bar = spec.state == IconState::Normal;
    // The bar takes the lower part of the chip; the glyph sits in the rest.
    let glyph_box = if has_bar {
        Rect::new(0.0, -0.05 * s, s, s * 0.88)
    } else {
        Rect::new(0.0, 0.0, s, s)
    };
    let ink_alpha = match spec.state {
        IconState::Normal => 1.0,
        IconState::Muted => 0.92,
        IconState::NoDevice => 0.55,
    };
    c.glyph(
        spec.glyph,
        glyph_box,
        s * 0.60,
        rgba(255, 255, 255, ink_alpha),
    );

    if has_bar {
        let thick = (s * 0.11).round().max(2.0);
        let x0 = (s * 0.20).round();
        let w = (s * 0.60).round();
        let y0 = (s * 0.80).round() - if s >= 28.0 { 1.0 } else { 0.0 };
        c.fill_rect(Rect::new(x0, y0, w, thick), rgba(255, 255, 255, 0.35));
        let filled = (w * spec.level.clamp(0.0, 1.0)).round();
        if filled > 0.0 {
            c.fill_rect(Rect::new(x0, y0, filled, thick), rgba(255, 255, 255, 1.0));
        }
    } else if spec.state == IconState::Muted {
        let a = s * 0.17;
        let b = s * 0.83;
        let width = (s * 0.11).max(1.6);
        c.line(
            a,
            b,
            b,
            a,
            width + (s * 0.07).max(1.0),
            rgba(255, 255, 255, 0.9),
        );
        c.line(a, b, b, a, width, rgb(RED, 1.0));
    }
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

    fn render(&self, spec: &IconSpec) -> Option<HICON> {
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
            draw_indicator(&Canvas::new(&base, &self.brush), spec, s as f32);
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
    RENDERER.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.as_ref().map(|r| r.size) != Some(size) {
            *slot = Renderer::new(size);
        }
        slot.as_ref().and_then(|r| r.render(spec))
    })
}

pub fn destroy(icon: HICON) {
    if !icon.is_invalid() {
        let _ = unsafe { DestroyIcon(icon) };
    }
}
