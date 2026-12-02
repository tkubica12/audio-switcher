//! `config.toml`: which devices to show, in which order, and a few options.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::audio::{Flow, Role};

pub const CONFIG_VERSION: u32 = 1;

const HEADER: &str = "# audio-switcher configuration.\n\
# Devices are listed in the order they are shown. They are matched by `id` first and by\n\
# `name` second, so a device that re-appears under a new id is still found.\n\
# Comments added by hand are not preserved when the Settings window saves this file.\n\n";

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct DeviceCfg {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub alias: String,
    /// The one or two characters shown for the device in the tray icon; empty means automatic
    /// (chosen from the icon).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub short: String,
    /// One of the keys in `icons::ICONS`; empty means automatic.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// Palette name or `#RRGGBB`; empty means automatic.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    /// Per-output equalizer, applied through Equalizer APO.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq: Option<EqCfg>,
}

/// Ten-band graphic equalizer for one output; gains in dB at `eq::BANDS`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct EqCfg {
    pub enabled: bool,
    pub bands: Vec<f32>,
}

impl Default for EqCfg {
    fn default() -> Self {
        EqCfg {
            enabled: true,
            bands: vec![0.0; 10],
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct General {
    /// Windows roles that are switched together: console, multimedia, communications.
    pub roles: Vec<String>,
    /// Also offer endpoints that Windows reports as "not present" in Settings.
    pub show_not_present: bool,
    /// Ask Windows 11 to keep the tray icon visible on the taskbar.
    pub promote_tray_icons: bool,
}

impl Default for General {
    fn default() -> General {
        General {
            roles: Role::ALL.iter().map(|r| r.key().to_string()).collect(),
            show_not_present: false,
            promote_tray_icons: true,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub general: General,
    #[serde(rename = "output")]
    pub outputs: Vec<DeviceCfg>,
    #[serde(rename = "input")]
    pub inputs: Vec<DeviceCfg>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            version: CONFIG_VERSION,
            general: General::default(),
            outputs: Vec::new(),
            inputs: Vec::new(),
        }
    }
}

impl Config {
    /// The roles to switch; an empty or unreadable list means all of them.
    pub fn roles(&self) -> Vec<Role> {
        let mut roles: Vec<Role> = Role::ALL
            .into_iter()
            .filter(|r| {
                self.general
                    .roles
                    .iter()
                    .any(|k| Role::from_key(k) == Some(*r))
            })
            .collect();
        if roles.is_empty() {
            roles = Role::ALL.to_vec();
        }
        roles
    }

    pub fn set_roles(&mut self, roles: &[Role]) {
        self.general.roles = Role::ALL
            .into_iter()
            .filter(|r| roles.contains(r))
            .map(|r| r.key().to_string())
            .collect();
    }

    pub fn devices(&self, flow: Flow) -> &Vec<DeviceCfg> {
        match flow {
            Flow::Render => &self.outputs,
            Flow::Capture => &self.inputs,
        }
    }

    pub fn devices_mut(&mut self, flow: Flow) -> &mut Vec<DeviceCfg> {
        match flow {
            Flow::Render => &mut self.outputs,
            Flow::Capture => &mut self.inputs,
        }
    }
}

pub fn default_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("audio-switcher").join("config.toml")
}

pub struct Loaded {
    pub config: Config,
    /// The file exists but could not be used; the defaults are in effect.
    pub warning: Option<String>,
    pub existed: bool,
}

pub fn parse(text: &str) -> Result<Config, String> {
    toml::from_str::<Config>(text).map_err(|e| e.message().to_string())
}

pub fn load(path: &Path) -> Loaded {
    match fs::read_to_string(path) {
        Ok(text) => match parse(&text) {
            Ok(config) => Loaded {
                config,
                warning: None,
                existed: true,
            },
            Err(e) => Loaded {
                config: Config::default(),
                warning: Some(format!(
                    "{} is not valid ({e}); using defaults",
                    path.display()
                )),
                existed: true,
            },
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Loaded {
            config: Config::default(),
            warning: None,
            existed: false,
        },
        Err(e) => Loaded {
            config: Config::default(),
            warning: Some(format!("cannot read {}: {e}", path.display())),
            existed: true,
        },
    }
}

pub fn modified(path: &Path) -> Option<std::time::SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Writes the file atomically and keeps the previous version as `config.toml.bak`.
pub fn save(path: &Path, config: &Config) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let body = toml::to_string(config).map_err(|e| io::Error::other(e.to_string()))?;
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, format!("{HEADER}{body}"))?;
    if path.exists() {
        let _ = fs::copy(path, path.with_extension("toml.bak"));
    }
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str, name: &str, alias: &str) -> DeviceCfg {
        DeviceCfg {
            id: id.into(),
            name: name.into(),
            alias: alias.into(),
            ..DeviceCfg::default()
        }
    }

    #[test]
    fn round_trip() {
        let mut config = Config::default();
        config.outputs.push(device("a", "Speakers (Acme)", "Desk"));
        config.outputs.push(DeviceCfg {
            short: "SC".into(),
            icon: "earbuds".into(),
            color: "#112233".into(),
            ..device("b", "Headphones (Acme Buds)", "")
        });
        config.outputs.push(DeviceCfg {
            eq: Some(EqCfg {
                enabled: true,
                bands: vec![6.0, 4.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -1.5, -3.0],
            }),
            ..device("d", "Headphones (Other)", "")
        });
        config.inputs.push(device("c", "Microphone (Acme)", "Mic"));
        config.general.show_not_present = true;
        let text = toml::to_string(&config).unwrap();
        assert!(
            text.contains("[[output]]") && text.contains("[[input]]"),
            "{text}"
        );
        assert!(text.contains("[output.eq]"), "{text}");
        assert_eq!(parse(&text).unwrap(), config);
    }

    #[test]
    fn partial_files_use_defaults() {
        let config = parse("[[output]]\nid = \"x\"\nname = \"Speakers (Acme)\"\n").unwrap();
        assert_eq!(config.outputs.len(), 1);
        assert!(config.inputs.is_empty());
        assert_eq!(config.roles(), Role::ALL.to_vec());
        assert!(config.general.promote_tray_icons);
    }

    #[test]
    fn options_removed_in_later_versions_are_ignored() {
        let config = parse("[general]\nclose_on_switch = true\nshow_not_present = true\n").unwrap();
        assert!(config.general.show_not_present);
        let saved = toml::to_string(&config).unwrap();
        assert!(!saved.contains("close_on_switch"), "{saved}");
    }

    #[test]
    fn roles_fall_back_to_all() {
        let mut config = Config::default();
        config.general.roles = vec!["bogus".into()];
        assert_eq!(config.roles(), Role::ALL.to_vec());
        config.set_roles(&[Role::Communications, Role::Console]);
        assert_eq!(config.roles(), vec![Role::Console, Role::Communications]);
    }

    #[test]
    fn invalid_toml_is_reported() {
        assert!(parse("[[output]\nid =").is_err());
    }

    #[test]
    fn the_example_file_is_valid() {
        let config = parse(include_str!("../config.example.toml")).unwrap();
        assert_eq!(config.version, CONFIG_VERSION);
        assert_eq!(config.roles(), Role::ALL.to_vec());
        assert_eq!((config.outputs.len(), config.inputs.len()), (4, 4));
        let eq = config.outputs[2].eq.as_ref().expect("example equalizer");
        assert!(eq.enabled);
        assert_eq!(eq.bands[..4], [6.0, 5.0, 4.0, 2.0]);
        assert_eq!(config.outputs.iter().filter(|d| d.eq.is_some()).count(), 1);
        for d in config.outputs.iter().chain(&config.inputs) {
            assert!(!d.id.is_empty() && !d.name.is_empty());
            assert_eq!(
                crate::icons::normalize_short(&d.short),
                d.short,
                "tray code {}",
                d.short
            );
            assert!(
                crate::icons::icon_by_key(&d.icon).is_some(),
                "icon {}",
                d.icon
            );
            assert!(
                crate::icons::parse_color(&d.color).is_some(),
                "colour {}",
                d.color
            );
        }
    }

    #[test]
    fn save_and_load() {
        let dir = std::env::temp_dir().join(format!("audio-switcher-test-{}", std::process::id()));
        let path = dir.join("config.toml");
        let mut config = Config::default();
        config.inputs.push(device("c", "Microphone (Acme)", "Mic"));
        save(&path, &config).unwrap();
        config.inputs[0].alias = "Mic 2".into();
        save(&path, &config).unwrap();
        let loaded = load(&path);
        assert!(loaded.warning.is_none() && loaded.existed);
        assert_eq!(loaded.config, config);
        assert!(path.with_extension("toml.bak").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
