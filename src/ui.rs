//! Widgets shared by the flyout and the settings window. Everything draws in DIPs onto a
//! [`Canvas`] and is styled after the Windows 11 controls.

use crate::audio::Flow;
use crate::gfx::{gfx, rgb, rgba, with_alpha, Align, Canvas, Color, Font, Rect};
use crate::icons::Rgb;
use crate::theme::Theme;
use crate::trayicon::chip_shape;

pub const FONT_TITLE: Font = Font::semibold(14.0);
pub const FONT_BODY: Font = Font::ui(14.0);
pub const FONT_SMALL: Font = Font::ui(12.0);
pub const FONT_SMALL_BOLD: Font = Font::semibold(12.0);

// Segoe Fluent Icons code points used by the chrome.
pub const G_SETTINGS: char = '\u{E713}';
pub const G_VOLUME: char = '\u{E767}';
pub const G_MUTE: char = '\u{E74F}';
pub const G_CHECK: char = '\u{E73E}';
pub const G_UP: char = '\u{E70E}';
pub const G_DOWN: char = '\u{E70D}';
pub const G_EDIT: char = '\u{E70F}';
pub const G_OPEN: char = '\u{E8A7}';
pub const G_FOLDER: char = '\u{E838}';
pub const G_LINK: char = '\u{E71B}';
pub const G_EQ: char = '\u{E9E9}';
pub const G_EJECT: char = '\u{F847}';

/// Pointer state of a widget.
#[derive(Clone, Copy, Default)]
pub struct Touch {
    pub hover: bool,
    pub down: bool,
    pub disabled: bool,
}

/// Device chip: a coloured rounded square (outputs) or circle (inputs) with its glyph.
/// A dimmed chip belongs to a device that is not connected right now.
pub fn chip(c: &Canvas, r: Rect, flow: Flow, color: Rgb, glyph: char, dim: bool) {
    chip_shape(c, r, flow, rgb(color, if dim { 0.42 } else { 1.0 }));
    c.glyph(
        glyph,
        r,
        (r.w * 0.56).round(),
        rgba(255, 255, 255, if dim { 0.85 } else { 1.0 }),
    );
}

/// Hover / pressed wash over a row or button background.
pub fn wash(c: &Canvas, t: &Theme, r: Rect, radius: f32, touch: Touch) {
    if touch.disabled {
        return;
    }
    if touch.down {
        c.fill_round(r, radius, t.pressed);
    } else if touch.hover {
        c.fill_round(r, radius, t.hover);
    }
}

pub fn separator(c: &Canvas, t: &Theme, x0: f32, x1: f32, y: f32) {
    c.fill_rect(Rect::new(x0, y, x1 - x0, 1.0), t.stroke);
}

const THUMB_R: f32 = 10.0;

/// Horizontal slider; `r` is the whole hit area (the thumb stays inside it).
pub fn slider(c: &Canvas, t: &Theme, r: Rect, value: f32, active: bool, muted: bool) {
    let v = value.clamp(0.0, 1.0);
    let (x0, x1) = (r.x + THUMB_R, r.right() - THUMB_R);
    let cy = r.cy();
    let track = Rect::new(x0, cy - 2.0, x1 - x0, 4.0);
    c.fill_round(track, 2.0, t.track);
    let x = x0 + (x1 - x0) * v;
    let fill = if muted { t.text_dim } else { t.accent };
    if x > x0 {
        c.fill_round(Rect::new(x0, cy - 2.0, x - x0, 4.0), 2.0, fill);
    }
    let ring = if t.dark {
        rgba(0x45, 0x45, 0x45, 1.0)
    } else {
        rgba(255, 255, 255, 1.0)
    };
    c.fill_circle(x, cy, THUMB_R, ring);
    c.stroke_circle(x, cy, THUMB_R - 0.5, 1.0, t.stroke);
    c.fill_circle(x, cy, if active { 7.0 } else { 6.0 }, fill);
}

/// Slider position (0..=1) for a pointer at `x`, snapped to whole percent.
pub fn slider_value_at(r: Rect, x: f32) -> f32 {
    let (x0, x1) = (r.x + THUMB_R, r.right() - THUMB_R);
    (((x - x0) / (x1 - x0)).clamp(0.0, 1.0) * 100.0).round() / 100.0
}

/// Vertical slider centred on zero; `value` is -1 (bottom) ..= 1 (top) and the fill runs
/// from the centre line to the thumb.
pub fn vslider(c: &Canvas, t: &Theme, r: Rect, value: f32, active: bool, disabled: bool) {
    let v = value.clamp(-1.0, 1.0);
    let (y0, y1) = (r.y + THUMB_R, r.bottom() - THUMB_R);
    let cx = r.cx();
    c.fill_round(Rect::new(cx - 2.0, y0, 4.0, y1 - y0), 2.0, t.track);
    let mid = (y0 + y1) / 2.0;
    c.fill_rect(Rect::new(cx - 7.0, mid - 0.5, 14.0, 1.0), t.text_dim);
    let y = mid - (y1 - y0) / 2.0 * v;
    let fill = if disabled { t.text_dim } else { t.accent };
    if (y - mid).abs() > 0.5 {
        let (top, bottom) = if y < mid { (y, mid) } else { (mid, y) };
        c.fill_round(Rect::new(cx - 2.0, top, 4.0, bottom - top), 2.0, fill);
    }
    let ring = if t.dark {
        rgba(0x45, 0x45, 0x45, 1.0)
    } else {
        rgba(255, 255, 255, 1.0)
    };
    c.fill_circle(cx, y, THUMB_R, ring);
    c.stroke_circle(cx, y, THUMB_R - 0.5, 1.0, t.stroke);
    c.fill_circle(cx, y, if active { 7.0 } else { 6.0 }, fill);
}

/// [`vslider`] value (-1..=1) for a pointer at `y`.
pub fn vslider_value_at(r: Rect, y: f32) -> f32 {
    let (y0, y1) = (r.y + THUMB_R, r.bottom() - THUMB_R);
    1.0 - 2.0 * ((y - y0) / (y1 - y0)).clamp(0.0, 1.0)
}

/// 20 DIP check box.
pub fn checkbox(c: &Canvas, t: &Theme, r: Rect, checked: bool, touch: Touch) {
    let b = Rect::new(r.cx() - 10.0, r.cy() - 10.0, 20.0, 20.0);
    if checked {
        let fill = if touch.disabled {
            with_alpha(t.accent, 0.4)
        } else {
            t.accent
        };
        c.fill_round(b, 4.0, fill);
        c.glyph(G_CHECK, b, 12.0, t.on_accent);
    } else {
        if touch.hover && !touch.disabled {
            c.fill_round(b, 4.0, t.hover);
        }
        c.stroke_round(
            b.inset(0.5, 0.5),
            3.5,
            1.0,
            if touch.disabled { t.text_dim } else { t.text2 },
        );
    }
}

/// 40x20 toggle switch.
pub fn toggle(c: &Canvas, t: &Theme, r: Rect, on: bool, touch: Touch) {
    let b = Rect::new(r.cx() - 20.0, r.cy() - 10.0, 40.0, 20.0);
    if on {
        c.fill_round(b, 10.0, t.accent);
        c.fill_circle(
            b.right() - 10.0,
            b.cy(),
            if touch.hover { 7.0 } else { 6.0 },
            t.on_accent,
        );
    } else {
        if touch.hover {
            c.fill_round(b, 10.0, t.hover);
        }
        c.stroke_round(b.inset(0.5, 0.5), 9.5, 1.0, t.text2);
        c.fill_circle(
            b.x + 10.0,
            b.cy(),
            if touch.hover { 7.0 } else { 6.0 },
            t.text2,
        );
    }
}

/// Width a [`button`] needs for its content.
pub fn button_width(glyph: Option<char>, label: &str) -> f32 {
    let text = if label.is_empty() {
        0.0
    } else {
        gfx().text_width(label, FONT_SMALL)
    };
    let icon = if glyph.is_some() { 16.0 } else { 0.0 };
    let gap = if glyph.is_some() && !label.is_empty() {
        6.0
    } else {
        0.0
    };
    (text + icon + gap + 24.0).ceil().max(32.0)
}

/// Push button; `accent` makes it the primary action.
pub fn button(
    c: &Canvas,
    t: &Theme,
    r: Rect,
    glyph: Option<char>,
    label: &str,
    touch: Touch,
    accent: bool,
) {
    let ink = if accent {
        let a = if touch.disabled {
            0.4
        } else if touch.down {
            0.8
        } else if touch.hover {
            0.9
        } else {
            1.0
        };
        c.fill_round(r, 4.0, with_alpha(t.accent, a));
        t.on_accent
    } else {
        let base = if t.dark {
            rgba(255, 255, 255, 0.06)
        } else {
            rgba(255, 255, 255, 0.75)
        };
        c.fill_round(r, 4.0, base);
        wash(c, t, r, 4.0, touch);
        c.stroke_round(r.inset(0.5, 0.5), 3.5, 1.0, t.stroke);
        if touch.disabled {
            t.text_dim
        } else {
            t.text
        }
    };
    let text_w = if label.is_empty() {
        0.0
    } else {
        gfx().text_width(label, FONT_SMALL)
    };
    let icon_w = if glyph.is_some() { 16.0 } else { 0.0 };
    let gap = if glyph.is_some() && !label.is_empty() {
        6.0
    } else {
        0.0
    };
    let mut x = r.cx() - (text_w + icon_w + gap) / 2.0;
    if let Some(g) = glyph {
        c.glyph(g, Rect::new(x, r.y, icon_w, r.h), 14.0, ink);
        x += icon_w + gap;
    }
    if !label.is_empty() {
        c.text(
            label,
            Rect::new(x, r.y, text_w + 2.0, r.h),
            FONT_SMALL,
            Align::Left,
            ink,
        );
    }
}

/// Borderless square button that only shows a glyph.
pub fn icon_button(
    c: &Canvas,
    t: &Theme,
    r: Rect,
    glyph: char,
    size: f32,
    color: Color,
    touch: Touch,
) {
    wash(c, t, r, 4.0, touch);
    c.glyph(
        glyph,
        r,
        size,
        if touch.disabled { t.text_dim } else { color },
    );
}
