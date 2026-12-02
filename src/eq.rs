//! Per-output equalizer through Equalizer APO (<https://sourceforge.net/projects/equalizerapo/>).
//!
//! Equalizer APO processes the audio inside the Windows audio engine. This module only writes
//! its configuration: `audio-switcher.txt` with one `Device:` section per equalized output,
//! included once from Equalizer APO's `config.txt`. Equalizer APO reloads both files on change.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use windows_registry::LOCAL_MACHINE;

use crate::config::EqCfg;

/// Centre frequencies of the ten bands, in Hz.
pub const BANDS: [u32; 10] = [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
/// Largest boost or cut of one band, in dB.
pub const MAX_GAIN: f32 = 12.0;
/// Gains are kept in half-decibel steps.
pub const STEP: f32 = 0.5;
pub const FILE: &str = "audio-switcher.txt";
pub const DOWNLOAD_URL: &str = "https://sourceforge.net/projects/equalizerapo/";

const MAIN: &str = "config.txt";
const BACKUP: &str = "config.txt.audio-switcher.bak";
const MARKER: &str = "# Per-output equalizer managed by audio-switcher";

/// Equalizer APO's pre-mix and post-mix effect CLSIDs, as registered for an enabled device.
const APO_CLSIDS: [&str; 2] = [
    "{EACD2258-FCAC-4FF4-B36D-419E924A6D79}",
    "{EC1CC9CE-FAED-4822-828A-82A81A6F018F}",
];
/// `PKEY_AudioEndpoint_Disable_SysFx`: set when "Audio enhancements" are off for the device.
const SYSFX_DISABLED: &str = "{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5";

pub type Gains = [f32; 10];

pub struct Preset {
    pub title: &'static str,
    pub gains: Gains,
}

pub const PRESETS: [Preset; 5] = [
    Preset {
        title: "Flat",
        gains: [0.0; 10],
    },
    Preset {
        title: "Bass boost",
        gains: [6.0, 5.0, 4.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    },
    Preset {
        title: "Treble boost",
        gains: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0, 4.0, 5.0, 6.0],
    },
    Preset {
        title: "Vocal",
        gains: [-2.0, -2.0, -1.0, 0.0, 2.0, 3.0, 3.0, 2.0, 0.0, -1.0],
    },
    Preset {
        title: "Loudness",
        gains: [5.0, 4.0, 2.0, 0.0, -1.0, 0.0, 0.0, 1.0, 3.0, 4.0],
    },
];

/// Clamps a gain to the allowed range and rounds it to the step; NaN becomes 0.
pub fn snap(gain: f32) -> f32 {
    if !gain.is_finite() {
        return 0.0;
    }
    let snapped = (gain.clamp(-MAX_GAIN, MAX_GAIN) / STEP).round() * STEP;
    // Avoids a "-0" in the files.
    snapped + 0.0
}

/// Ten valid gains from whatever the config file contains.
pub fn normalize(bands: &[f32]) -> Gains {
    let mut gains = [0.0; 10];
    for (g, b) in gains.iter_mut().zip(bands) {
        *g = snap(*b);
    }
    gains
}

pub fn is_flat(gains: &Gains) -> bool {
    gains.iter().all(|g| *g == 0.0)
}

/// The preset these gains are equal to, if any.
pub fn preset_of(gains: &Gains) -> Option<usize> {
    PRESETS.iter().position(|p| p.gains == *gains)
}

/// The gains that should be applied for a device, or `None` when its equalizer is off or flat.
pub fn active(cfg: Option<&EqCfg>) -> Option<Gains> {
    let cfg = cfg.filter(|c| c.enabled)?;
    let gains = normalize(&cfg.bands);
    (!is_flat(&gains)).then_some(gains)
}

/// The endpoint GUID of an MMDevice id such as `{0.0.0.00000000}.{guid}`.
pub fn guid_of(id: &str) -> &str {
    id.rsplit('.').next().unwrap_or(id)
}

fn is_guid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 38
        && b[0] == b'{'
        && b[37] == b'}'
        && b[1..37].iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

// ---- installation --------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Install {
    pub install_dir: PathBuf,
    pub config_dir: PathBuf,
}

impl Install {
    pub fn device_selector(&self) -> PathBuf {
        self.install_dir.join("DeviceSelector.exe")
    }

    pub fn editor(&self) -> PathBuf {
        self.install_dir.join("Editor.exe")
    }

    pub fn our_file(&self) -> PathBuf {
        self.config_dir.join(FILE)
    }
}

/// Finds Equalizer APO through the registry key its installer writes.
pub fn detect() -> Option<Install> {
    let key = LOCAL_MACHINE.open(r"SOFTWARE\EqualizerAPO").ok()?;
    let install_dir = PathBuf::from(key.get_string("InstallPath").ok()?);
    let config_dir = key
        .get_string("ConfigPath")
        .map(PathBuf::from)
        .unwrap_or_else(|_| install_dir.join("config"));
    config_dir.is_dir().then_some(Install {
        install_dir,
        config_dir,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Equalizer APO is not installed.
    NotInstalled,
    /// Installed, but not enabled for this device in its Device Selector.
    NotEnabled,
    /// Enabled, but Windows bypasses it because audio enhancements are off for the device.
    EnhancementsOff,
    Ready,
}

impl Status {
    pub fn text(self) -> &'static str {
        match self {
            Status::NotInstalled => "Equalizer APO is not installed",
            Status::NotEnabled => "Tick it in the Device Selector, then restart Windows",
            Status::EnhancementsOff => "Audio enhancements are off for this device in Windows",
            Status::Ready => "Applied by Equalizer APO",
        }
    }
}

/// Whether Equalizer APO is registered as an effect of the render endpoint `guid`.
fn probe_device(guid: &str) -> Status {
    let path = format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\{guid}\FxProperties"
    );
    let Ok(key) = LOCAL_MACHINE.open(&path) else {
        return Status::NotEnabled;
    };
    let Ok(values) = key.values() else {
        return Status::NotEnabled;
    };
    let mut enabled = false;
    let mut sysfx_off = false;
    for (name, value) in values {
        if name.eq_ignore_ascii_case(SYSFX_DISABLED) {
            sysfx_off = u32::try_from(value).is_ok_and(|v| v != 0);
        } else if let Ok(texts) = Vec::<String>::try_from(value) {
            enabled |= texts
                .iter()
                .any(|t| APO_CLSIDS.iter().any(|c| t.trim().eq_ignore_ascii_case(c)));
        }
    }
    match (enabled, sysfx_off) {
        (false, _) => Status::NotEnabled,
        (true, true) => Status::EnhancementsOff,
        (true, false) => Status::Ready,
    }
}

/// What the Equalizer pages show: whether Equalizer APO can apply an equalizer per device.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Probe {
    pub install: Option<Install>,
    /// Endpoint GUID (lowercase) and its status.
    pub devices: Vec<(String, Status)>,
    /// The last failure to write the configuration.
    pub error: Option<String>,
}

impl Probe {
    /// Looks up Equalizer APO and its state for the given endpoint ids.
    pub fn scan<'a>(ids: impl Iterator<Item = &'a str>) -> Probe {
        let install = detect();
        let devices = match install {
            Some(_) => ids
                .map(|id| guid_of(id).to_lowercase())
                .filter(|g| is_guid(g))
                .map(|g| {
                    let status = probe_device(&g);
                    (g, status)
                })
                .collect(),
            None => Vec::new(),
        };
        Probe {
            install,
            devices,
            error: None,
        }
    }

    /// Pretends Equalizer APO is installed and enabled everywhere (screenshots).
    pub fn demo<'a>(ids: impl Iterator<Item = &'a str>) -> Probe {
        Probe {
            install: Some(Install {
                install_dir: PathBuf::from(r"C:\Program Files\EqualizerAPO"),
                config_dir: PathBuf::from(r"C:\Program Files\EqualizerAPO\config"),
            }),
            devices: ids
                .map(|id| (guid_of(id).to_lowercase(), Status::Ready))
                .collect(),
            error: None,
        }
    }

    pub fn installed(&self) -> bool {
        self.install.is_some()
    }

    pub fn status(&self, id: &str) -> Status {
        if self.install.is_none() {
            return Status::NotInstalled;
        }
        let guid = guid_of(id).to_lowercase();
        self.devices
            .iter()
            .find(|(g, _)| *g == guid)
            .map_or(Status::NotEnabled, |(_, s)| *s)
    }
}

// ---- configuration files -------------------------------------------------------------------

pub struct Entry {
    pub label: String,
    pub guid: String,
    pub gains: Gains,
}

fn number(v: f32) -> String {
    let v = v + 0.0;
    if v.fract() == 0.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

fn push_line(out: &mut String, line: &str) {
    out.push_str(line);
    out.push_str("\r\n");
}

/// The content of `audio-switcher.txt`.
pub fn render(entries: &[Entry]) -> String {
    let mut out = String::new();
    push_line(
        &mut out,
        "# Generated by audio-switcher. Change it in Settings > Equalizer;",
    );
    push_line(&mut out, "# edits made here are overwritten.");
    for e in entries {
        if !is_guid(&e.guid) || is_flat(&e.gains) {
            continue;
        }
        let label: String = e
            .label
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        push_line(&mut out, "");
        push_line(&mut out, &format!("# {}", label.trim()));
        push_line(&mut out, &format!("Device: {}", e.guid));
        // Keeps the loudest band at its current level, so boosts cannot clip.
        let peak = e.gains.iter().fold(0.0f32, |m, g| m.max(*g));
        if peak > 0.0 {
            push_line(&mut out, &format!("Preamp: {} dB", number(-peak)));
        }
        let points: Vec<String> = BANDS
            .iter()
            .zip(e.gains)
            .map(|(f, g)| format!("{f} {}", number(g)))
            .collect();
        push_line(&mut out, &format!("GraphicEQ: {}", points.join("; ")));
    }
    push_line(&mut out, "");
    push_line(&mut out, "Device: all");
    out
}

fn command_of<'a>(line: &'a str, command: &str) -> Option<&'a str> {
    let (head, rest) = line.trim().split_once(':')?;
    head.trim()
        .eq_ignore_ascii_case(command)
        .then_some(rest.trim())
}

fn includes(line: &str, file: &str) -> bool {
    command_of(line, "Include").is_some_and(|f| f.eq_ignore_ascii_case(file))
}

fn is_stock_preamp(line: &str) -> bool {
    command_of(line, "Preamp").is_some_and(|v| v.replace(' ', "").eq_ignore_ascii_case("-6dB"))
}

/// `config.txt` with our include added, or `None` when it is already included.
///
/// Equalizer APO's installer ships an example (`Preamp: -6 dB` and `Include: example.txt`)
/// that would otherwise colour every device; it is commented out.
pub fn patch_main(text: &str) -> Option<String> {
    let (bom, body) = match text.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", text),
    };
    let lines: Vec<&str> = body.lines().collect();
    if lines.iter().any(|l| includes(l, FILE)) {
        return None;
    }
    let nl = if body.contains("\r\n") || !body.contains('\n') {
        "\r\n"
    } else {
        "\n"
    };
    let example = lines.iter().any(|l| includes(l, "example.txt"));
    let mut out = String::from(bom);
    for line in &lines {
        if includes(line, "example.txt") || (example && is_stock_preamp(line)) {
            out.push_str("# ");
        }
        out.push_str(line);
        out.push_str(nl);
    }
    if lines.last().is_some_and(|l| !l.trim().is_empty()) {
        out.push_str(nl);
    }
    // A `Device:` line above would otherwise make Equalizer APO skip the include.
    for line in [MARKER, "Device: all", &format!("Include: {FILE}")] {
        out.push_str(line);
        out.push_str(nl);
    }
    Some(out)
}

/// Replaces a file without readers ever seeing it half written.
fn write_atomic(path: &Path, content: &str) -> io::Result<()> {
    let name = path
        .file_name()
        .map_or_else(Default::default, |n| n.to_string_lossy());
    let tmp = path.with_file_name(format!("{name}.audio-switcher.tmp"));
    fs::write(&tmp, content)?;
    let mut attempt = 0;
    loop {
        match fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            // Equalizer APO may be reading the file right now.
            Err(_) if attempt < 5 => {
                attempt += 1;
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
        }
    }
}

/// Writes `audio-switcher.txt` when it changed and makes sure `config.txt` includes it.
pub fn apply(install: &Install, content: &str) -> io::Result<()> {
    let ours = install.our_file();
    if fs::read_to_string(&ours).ok().as_deref() != Some(content) {
        write_atomic(&ours, content)?;
        crate::trace!("wrote {}", ours.display());
    }
    let main = install.config_dir.join(MAIN);
    let text = match fs::read_to_string(&main) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", main.display()))),
    };
    if let Some(patched) = patch_main(&text) {
        let backup = install.config_dir.join(BACKUP);
        if !text.is_empty() && !backup.exists() {
            fs::write(&backup, &text)?;
        }
        write_atomic(&main, &patched)?;
        crate::trace!("added the include to {}", main.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUID: &str = "{00000000-0000-0000-0000-000000000001}";

    #[test]
    fn gains_are_clamped_snapped_and_padded() {
        let g = normalize(&[1.26, -0.2, 40.0, -13.0, f32::NAN, 0.74]);
        assert_eq!(g, [1.5, 0.0, 12.0, -12.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0]);
        assert!(g.iter().all(|v| v.to_bits() != (-0.0f32).to_bits()));
        assert_eq!(normalize(&[1.0; 14]), [1.0; 10]);
    }

    #[test]
    fn presets_are_valid_and_recognised() {
        for (i, p) in PRESETS.iter().enumerate() {
            assert_eq!(normalize(&p.gains), p.gains, "{}", p.title);
            assert_eq!(preset_of(&p.gains), Some(i));
        }
        assert_eq!(preset_of(&[1.0; 10]), None);
    }

    #[test]
    fn only_enabled_non_flat_equalizers_are_active() {
        let on = |bands: Vec<f32>| EqCfg {
            enabled: true,
            bands,
        };
        assert_eq!(active(None), None);
        assert_eq!(active(Some(&on(vec![0.0; 10]))), None);
        assert_eq!(active(Some(&on(vec![]))), None);
        let off = EqCfg {
            enabled: false,
            ..on(vec![3.0])
        };
        assert_eq!(active(Some(&off)), None);
        assert_eq!(active(Some(&on(vec![3.0]))).unwrap()[0], 3.0);
    }

    #[test]
    fn guid_is_the_last_part_of_the_id() {
        assert_eq!(guid_of(&format!("{{0.0.0.00000000}}.{GUID}")), GUID);
        assert!(is_guid(GUID));
        assert!(!is_guid("demo-out-laptop"));
        assert!(!is_guid("{00000000-0000-0000-0000-00000000001}\n"));
    }

    #[test]
    fn renders_one_section_per_device() {
        let text = render(&[
            Entry {
                label: "Laptop\r\nDevice: all".into(),
                guid: GUID.into(),
                gains: [6.0, 4.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -1.5, -3.0],
            },
            Entry {
                label: "Flat".into(),
                guid: "{11111111-2222-3333-4444-555555555555}".into(),
                gains: [0.0; 10],
            },
            Entry {
                label: "Cut".into(),
                guid: "{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}".into(),
                gains: [-2.0; 10],
            },
        ]);
        let lines: Vec<&str> = text.split("\r\n").collect();
        assert!(lines.contains(&"# Laptop  Device: all"), "{text}");
        assert!(
            lines.contains(&format!("Device: {GUID}").as_str()),
            "{text}"
        );
        assert!(lines.contains(&"Preamp: -6 dB"), "{text}");
        assert!(
            lines.contains(
                &"GraphicEQ: 31 6; 62 4.5; 125 0; 250 0; 500 0; 1000 0; 2000 0; 4000 0; 8000 -1.5; 16000 -3"
            ),
            "{text}"
        );
        assert!(
            !text.contains("11111111"),
            "flat devices are skipped: {text}"
        );
        let cut = text.split("{aaaaaaaa").nth(1).unwrap();
        assert!(!cut.contains("Preamp"), "cuts need no preamp: {text}");
        assert!(text.ends_with("\r\nDevice: all\r\n"), "{text}");
        assert!(!text.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn renders_a_harmless_file_without_devices() {
        let text = render(&[]);
        assert!(!text.contains("GraphicEQ") && text.contains("Device: all"));
    }

    #[test]
    fn patches_the_stock_config() {
        let stock = "\u{feff}Preamp: -6 dB\r\nInclude: example.txt\r\nGraphicEQ: 25 0; 40 0\r\n";
        let patched = patch_main(stock).unwrap();
        assert_eq!(
            patched,
            "\u{feff}# Preamp: -6 dB\r\n# Include: example.txt\r\nGraphicEQ: 25 0; 40 0\r\n\r\n\
             # Per-output equalizer managed by audio-switcher\r\nDevice: all\r\n\
             Include: audio-switcher.txt\r\n"
        );
        assert_eq!(patch_main(&patched), None);
    }

    #[test]
    fn keeps_the_users_own_settings() {
        let own = "Preamp: -6 dB\nDevice: Speakers\nInclude: mine.txt\n";
        let patched = patch_main(own).unwrap();
        assert!(patched.starts_with(own), "{patched}");
        assert!(patched.ends_with("Device: all\nInclude: audio-switcher.txt\n"));
        assert_eq!(patch_main("  include :  AUDIO-SWITCHER.TXT  "), None);
        assert_eq!(
            patch_main("# Include: audio-switcher.txt").map(|t| t.len() > 30),
            Some(true)
        );
        assert!(patch_main("").unwrap().starts_with(MARKER));
    }

    #[test]
    fn applies_to_a_config_directory() {
        let dir = std::env::temp_dir().join(format!("audio-switcher-eq-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let install = Install {
            install_dir: dir.clone(),
            config_dir: dir.clone(),
        };
        fs::write(dir.join(MAIN), "Preamp: -6 dB\r\nInclude: example.txt\r\n").unwrap();
        apply(&install, "Device: all\r\n").unwrap();
        apply(&install, "Device: all\r\n").unwrap();
        let main = fs::read_to_string(dir.join(MAIN)).unwrap();
        assert_eq!(main.matches("Include: audio-switcher.txt").count(), 1);
        assert_eq!(
            fs::read_to_string(dir.join(BACKUP)).unwrap(),
            "Preamp: -6 dB\r\nInclude: example.txt\r\n"
        );
        assert_eq!(
            fs::read_to_string(dir.join(FILE)).unwrap(),
            "Device: all\r\n"
        );
        let leftovers = fs::read_dir(&dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".tmp")
            })
            .count();
        assert_eq!(leftovers, 0);
        fs::remove_dir_all(&dir).unwrap();
    }
}
