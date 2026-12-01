//! Device glyphs (Segoe Fluent Icons code points), accent colours and the heuristics
//! that pick them when the user has not chosen any.

use crate::audio::{form_factor as ff, Flow};

pub type Rgb = [u8; 3];

#[derive(Debug, PartialEq, Eq)]
pub struct IconKind {
    /// Value used in `config.toml`.
    pub key: &'static str,
    pub label: &'static str,
    pub glyph: char,
    /// What the tray icon shows for a device of this kind until the user picks a code.
    pub code: &'static str,
}

pub const ICONS: &[IconKind] = &[
    IconKind {
        key: "laptop",
        label: "Laptop",
        glyph: '\u{E7F8}',
        code: "NB",
    },
    IconKind {
        key: "speaker",
        label: "Speaker",
        glyph: '\u{E7F5}',
        code: "SP",
    },
    IconKind {
        key: "headphones",
        label: "Headphones",
        glyph: '\u{E7F6}',
        code: "PH",
    },
    IconKind {
        key: "headset",
        label: "Headset",
        glyph: '\u{E95B}',
        code: "HS",
    },
    IconKind {
        key: "earbuds",
        label: "Earbuds",
        glyph: '\u{F4C0}',
        code: "EB",
    },
    IconKind {
        key: "microphone",
        label: "Microphone",
        glyph: '\u{E720}',
        code: "MI",
    },
    IconKind {
        key: "webcam",
        label: "Webcam",
        glyph: '\u{E8B8}',
        code: "CM",
    },
    IconKind {
        key: "monitor",
        label: "Monitor",
        glyph: '\u{E7F4}',
        code: "MO",
    },
    IconKind {
        key: "usb",
        label: "USB",
        glyph: '\u{E88E}',
        code: "US",
    },
    IconKind {
        key: "bluetooth",
        label: "Bluetooth",
        glyph: '\u{E702}',
        code: "BT",
    },
    IconKind {
        key: "car",
        label: "Car",
        glyph: '\u{E804}',
        code: "CR",
    },
    IconKind {
        key: "home",
        label: "Home",
        glyph: '\u{E80F}',
        code: "HM",
    },
    IconKind {
        key: "projector",
        label: "Projector",
        glyph: '\u{E95D}',
        code: "PJ",
    },
    IconKind {
        key: "devices",
        label: "Other",
        glyph: '\u{E772}',
        code: "AU",
    },
];

/// Longest tray code: the icon has room for two characters per device.
pub const CODE_LEN: usize = 2;

/// A tray code as typed by the user: ASCII letters and digits only, upper case, at most two.
pub fn normalize_short(s: &str) -> String {
    s.chars()
        .filter(char::is_ascii_alphanumeric)
        .take(CODE_LEN)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// The code the tray icon shows: the user's own, or the one that belongs to the glyph.
pub fn tray_code(short: &str, icon: &IconKind) -> String {
    let own = normalize_short(short);
    if own.is_empty() {
        icon.code.to_string()
    } else {
        own
    }
}

pub fn icon_by_key(key: &str) -> Option<&'static IconKind> {
    let key = key.trim();
    ICONS.iter().find(|i| i.key.eq_ignore_ascii_case(key))
}

fn icon(key: &str) -> &'static IconKind {
    icon_by_key(key).expect("built-in icon key")
}

pub fn default_icon(flow: Flow) -> &'static IconKind {
    match flow {
        Flow::Render => icon("speaker"),
        Flow::Capture => icon("microphone"),
    }
}

/// Picks a glyph from the endpoint name and form factor.
pub fn auto_icon(name: &str, flow: Flow, form_factor: u32) -> &'static IconKind {
    let n = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| n.contains(w));
    if has(&["earbud", "buds", "airpods", "liberty"]) {
        icon("earbuds")
    } else if has(&["webcam", "camera", " cam"]) {
        icon("webcam")
    } else if has(&["hands-free", "headset"]) {
        icon("headset")
    } else if has(&["headphone"]) {
        icon("headphones")
    } else if has(&["hdmi", "displayport", "display", "monitor", " tv", "lcd"]) {
        icon("monitor")
    } else if has(&[
        "surface",
        "laptop",
        "built-in",
        "internal",
        "realtek",
        "high definition audio",
        "smart sound",
    ]) {
        icon("laptop")
    } else if has(&["microphone", "mikrofon", "micro", " mic"]) {
        icon("microphone")
    } else if has(&["speaker"]) {
        icon("speaker")
    } else {
        match form_factor {
            ff::SPEAKERS => icon("speaker"),
            ff::HEADPHONES => icon("headphones"),
            ff::MICROPHONE => icon("microphone"),
            ff::HEADSET => icon("headset"),
            ff::SPDIF | ff::HDMI => icon("monitor"),
            _ => default_icon(flow),
        }
    }
}

pub const PALETTE: &[(&str, Rgb)] = &[
    ("blue", [0x2F, 0x6F, 0xDE]),
    ("orange", [0xE8, 0x76, 0x2B]),
    ("teal", [0x0E, 0x9F, 0x8E]),
    ("purple", [0x8B, 0x5C, 0xF6]),
    ("pink", [0xD6, 0x33, 0x6C]),
    ("green", [0x2F, 0x9E, 0x44]),
    ("amber", [0xC9, 0x8A, 0x00]),
    ("slate", [0x5B, 0x6B, 0x7F]),
];

/// Chip colour for muted, unavailable and "not in your list" devices.
pub const NEUTRAL: Rgb = [0x7A, 0x80, 0x8A];

pub fn parse_color(s: &str) -> Option<Rgb> {
    let s = s.trim();
    if let Some((_, rgb)) = PALETTE.iter().find(|(n, _)| n.eq_ignore_ascii_case(s)) {
        return Some(*rgb);
    }
    let hex = s.strip_prefix('#')?;
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let v = u32::from_str_radix(hex, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// Config value for a colour: the palette name when it is one, `#RRGGBB` otherwise.
pub fn color_to_string(rgb: Rgb) -> String {
    match PALETTE.iter().find(|(_, c)| *c == rgb) {
        Some((name, _)) => (*name).to_string(),
        None => format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]),
    }
}

/// A stable palette colour derived from the name, so unconfigured devices still differ.
pub fn auto_color(name: &str) -> Rgb {
    let mut hash: u32 = 0x811C_9DC5;
    for b in name.trim().to_lowercase().bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    PALETTE[(hash as usize) % PALETTE.len()].1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_heuristics() {
        let pick = |n: &str, f: Flow, ff: u32| auto_icon(n, f, ff).key;
        assert_eq!(
            pick("Headphones (Acme Buds Pro)", Flow::Render, 3),
            "earbuds"
        );
        assert_eq!(pick("Headset (Acme Over-Ear)", Flow::Capture, 5), "headset");
        assert_eq!(
            pick("Headphones (Acme Over-Ear)", Flow::Render, 3),
            "headphones"
        );
        assert_eq!(pick("Microphone (USB Webcam)", Flow::Capture, 4), "webcam");
        assert_eq!(pick("DISPLAY (HDMI Monitor)", Flow::Render, 9), "monitor");
        assert_eq!(
            pick("Speakers (Realtek High Definition Audio)", Flow::Render, 1),
            "laptop"
        );
        assert_eq!(pick("Speakers (Living Room)", Flow::Render, 1), "speaker");
        assert_eq!(pick("Line In (Acme)", Flow::Capture, 4), "microphone");
        assert_eq!(pick("Something", Flow::Render, 0), "speaker");
        assert_eq!(pick("Something", Flow::Capture, 0), "microphone");
    }

    #[test]
    fn colours() {
        assert_eq!(parse_color("Blue"), Some([0x2F, 0x6F, 0xDE]));
        assert_eq!(parse_color("#ff8000"), Some([0xFF, 0x80, 0x00]));
        assert_eq!(parse_color("#ff80"), None);
        assert_eq!(parse_color("nonsense"), None);
        assert_eq!(color_to_string([0x2F, 0x6F, 0xDE]), "blue");
        assert_eq!(color_to_string([1, 2, 3]), "#010203");
        assert_eq!(auto_color("Same"), auto_color(" same "));
    }

    #[test]
    fn icon_keys_are_unique() {
        for (i, a) in ICONS.iter().enumerate() {
            assert!(ICONS.iter().skip(i + 1).all(|b| b.key != a.key));
        }
    }

    #[test]
    fn every_icon_has_a_valid_default_code() {
        for i in ICONS {
            assert_eq!(normalize_short(i.code), i.code, "{}", i.key);
            assert_eq!(i.code.len(), CODE_LEN, "{}", i.key);
        }
    }

    #[test]
    fn tray_codes_are_normalised_and_fall_back_to_the_glyph() {
        assert_eq!(normalize_short(" ph "), "PH");
        assert_eq!(normalize_short("1m-extra"), "1M");
        assert_eq!(normalize_short("s"), "S");
        assert_eq!(normalize_short("\u{10C}t"), "T");
        assert_eq!(normalize_short("-- "), "");
        let headset = icon_by_key("headset").unwrap();
        assert_eq!(tray_code("", headset), "HS");
        assert_eq!(tray_code("??", headset), "HS");
        assert_eq!(tray_code("sc", headset), "SC");
    }
}
