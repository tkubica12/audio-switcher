//! View-model: which configured devices are connected right now, and what the tray icons
//! and the flyout should show for each flow. Pure functions over `Config` + `Snapshot`.

use crate::audio::{adapter_of, DevState, Endpoint, Flow, Role, Snapshot, Volume};
use crate::config::{Config, DeviceCfg};
use crate::icons::{self, IconKind, Rgb};

#[derive(Clone, Debug, PartialEq)]
pub enum Presence {
    Connected,
    /// Known to Windows but currently unavailable (Bluetooth off, USB unplugged, ...).
    NotConnected(DevState),
    /// Neither the id nor the name was found.
    Missing,
}

#[derive(Clone, Debug)]
pub struct Slot {
    /// Index into the configured list; `None` for the synthetic "current device" row.
    pub cfg_index: Option<usize>,
    /// The endpoint this slot resolved to (connected or not).
    pub id: Option<String>,
    pub presence: Presence,
    pub label: String,
    pub name: String,
    pub icon: &'static IconKind,
    pub color: Rgb,
    /// The two characters the tray icon shows for this device.
    pub code: String,
    pub volume: Option<Volume>,
    pub can_reconnect: bool,
    /// Connected through a Bluetooth driver that accepts one-shot connection requests.
    pub can_disconnect: bool,
}

impl Slot {
    pub fn is_connected(&self) -> bool {
        self.presence == Presence::Connected
    }

    pub fn connected_id(&self) -> Option<&str> {
        self.id.as_deref().filter(|_| self.is_connected())
    }

    pub fn selectable(&self) -> bool {
        self.is_connected() || self.can_reconnect
    }

    pub fn status(&self) -> &'static str {
        match self.presence {
            Presence::Connected => "",
            Presence::NotConnected(DevState::Disabled) => "Disabled",
            Presence::NotConnected(_) if self.can_reconnect => "Connect Bluetooth",
            Presence::NotConnected(_) => "Not connected",
            Presence::Missing => "Not found",
        }
    }
}

fn norm(s: &str) -> String {
    s.trim().to_lowercase()
}

fn find_match<'a>(
    cfg: &DeviceCfg,
    endpoints: &[&'a Endpoint],
    claimed: &[String],
) -> Option<&'a Endpoint> {
    let free = |e: &&&'a Endpoint| !claimed.contains(&e.id);
    let name = norm(&cfg.name);
    let adapter = adapter_of(&cfg.name).map(norm);
    let unique_adapter = |active: bool| {
        let adapter = adapter.as_ref()?;
        let mut found = endpoints
            .iter()
            .filter(free)
            .filter(|e| e.state.is_active() == active)
            .filter(|e| e.adapter().map(norm).as_ref() == Some(adapter));
        let first = found.next()?;
        found.next().is_none().then_some(*first)
    };
    let by = |active: bool, pred: &dyn Fn(&Endpoint) -> bool| {
        endpoints
            .iter()
            .filter(free)
            .find(|e| e.state.is_active() == active && pred(e))
            .copied()
    };
    // Connected devices win over remembered ones, so a re-enumerated USB device is
    // found under its new id while the stale id still exists as "not present".
    by(true, &|e| !cfg.id.is_empty() && e.id == cfg.id)
        .or_else(|| by(true, &|e| !name.is_empty() && norm(&e.name) == name))
        .or_else(|| unique_adapter(true))
        .or_else(|| by(false, &|e| !cfg.id.is_empty() && e.id == cfg.id))
        .or_else(|| by(false, &|e| !name.is_empty() && norm(&e.name) == name))
        .or_else(|| unique_adapter(false))
}

fn make_slot(
    flow: Flow,
    index: Option<usize>,
    cfg: Option<&DeviceCfg>,
    endpoint: Option<&Endpoint>,
    snap: &Snapshot,
) -> Slot {
    let stored_name = cfg.map(|c| c.name.as_str()).unwrap_or_default();
    let name = endpoint.map(|e| e.name.as_str()).unwrap_or(stored_name);
    let alias = cfg.map(|c| c.alias.trim()).unwrap_or_default();
    let form_factor = endpoint.map(|e| e.form_factor).unwrap_or(0);
    let icon = cfg
        .and_then(|c| icons::icon_by_key(&c.icon))
        .unwrap_or_else(|| icons::auto_icon(name, flow, form_factor));
    // The colour follows the stored name so it does not change when the device renames.
    let color = match cfg {
        Some(c) => icons::parse_color(&c.color).unwrap_or_else(|| {
            icons::auto_color(if stored_name.is_empty() {
                name
            } else {
                stored_name
            })
        }),
        None => icons::NEUTRAL,
    };
    let presence = match endpoint {
        Some(e) if e.state.is_active() => Presence::Connected,
        Some(e) => Presence::NotConnected(e.state),
        None => Presence::Missing,
    };
    let volume = endpoint
        .filter(|e| e.state.is_active())
        .and_then(|e| snap.volume(&e.id));
    let code = icons::tray_code(cfg.map(|c| c.short.as_str()).unwrap_or_default(), icon);
    Slot {
        cfg_index: index,
        id: endpoint.map(|e| e.id.clone()),
        presence,
        label: if alias.is_empty() {
            name.to_string()
        } else {
            alias.to_string()
        },
        name: name.to_string(),
        icon,
        color,
        code,
        volume,
        can_reconnect: endpoint.is_some_and(|e| e.can_reconnect && e.state == DevState::Unplugged),
        can_disconnect: endpoint.is_some_and(|e| e.can_reconnect && e.state.is_active()),
    }
}

/// Resolves the configured list of one flow against what Windows reports now.
pub fn resolve(flow: Flow, cfgs: &[DeviceCfg], snap: &Snapshot) -> Vec<Slot> {
    let endpoints: Vec<&Endpoint> = snap.endpoints.iter().filter(|e| e.flow == flow).collect();
    let mut claimed: Vec<String> = Vec::new();
    cfgs.iter()
        .enumerate()
        .map(|(index, cfg)| {
            let endpoint = find_match(cfg, &endpoints, &claimed);
            if let Some(e) = endpoint {
                claimed.push(e.id.clone());
            }
            make_slot(flow, Some(index), Some(cfg), endpoint, snap)
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct FlowView {
    pub flow: Flow,
    pub slots: Vec<Slot>,
    /// The current default device when it is not in the user's list.
    pub extra: Option<Slot>,
    /// Console-role default, which is what the tray icon represents.
    pub current_id: Option<String>,
    /// Label of the communications default when it differs and that role is switched.
    pub comms_note: Option<String>,
}

impl FlowView {
    /// The extra row first, then the configured rows.
    pub fn rows(&self) -> impl Iterator<Item = &Slot> {
        self.extra.iter().chain(self.slots.iter())
    }

    pub fn current(&self) -> Option<&Slot> {
        let id = self.current_id.as_deref()?;
        self.rows().find(|s| s.connected_id() == Some(id))
    }

    pub fn is_current(&self, slot: &Slot) -> bool {
        slot.connected_id().is_some() && slot.connected_id() == self.current_id.as_deref()
    }
}

pub fn build_view(flow: Flow, config: &Config, snap: &Snapshot) -> FlowView {
    let slots = resolve(flow, config.devices(flow), snap);
    let current_id = snap.default_id(flow, Role::Console).map(str::to_string);
    let extra = current_id
        .as_deref()
        .filter(|id| !slots.iter().any(|s| s.connected_id() == Some(id)))
        .and_then(|id| snap.endpoint(id))
        .map(|e| make_slot(flow, None, None, Some(e), snap));
    let comms_note = (config.roles().contains(&Role::Communications))
        .then(|| snap.default_id(flow, Role::Communications))
        .flatten()
        .filter(|id| Some(*id) != current_id.as_deref())
        .map(|id| {
            slots
                .iter()
                .find(|s| s.connected_id() == Some(id))
                .map(|s| s.label.clone())
                .or_else(|| snap.endpoint(id).map(|e| e.name.clone()))
                .unwrap_or_else(|| "another device".to_string())
        });
    FlowView {
        flow,
        slots,
        extra,
        current_id,
        comms_note,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{Endpoint, Volume};

    #[test]
    fn only_supported_unplugged_devices_offer_reconnect() {
        for (state, supported, selectable) in [
            (DevState::Unplugged, true, true),
            (DevState::Unplugged, false, false),
            (DevState::Disabled, true, false),
            (DevState::NotPresent, true, false),
            (DevState::Active, false, true),
            (DevState::Active, true, true),
        ] {
            let mut device = ep("bt", "Headphones (Paired)", Flow::Render, state);
            device.can_reconnect = supported;
            let s = snap(vec![device]);
            let slots = resolve(Flow::Render, &[cfg("bt", "")], &s);
            assert_eq!(slots[0].selectable(), selectable, "{state:?}");
            assert_eq!(slots[0].connected_id().is_some(), state == DevState::Active);
            assert_eq!(
                slots[0].can_disconnect,
                supported && state == DevState::Active
            );
        }
    }

    fn ep(id: &str, name: &str, flow: Flow, state: DevState) -> Endpoint {
        Endpoint {
            id: id.into(),
            name: name.into(),
            flow,
            state,
            form_factor: 0,
            can_reconnect: false,
        }
    }

    fn cfg(id: &str, name: &str) -> DeviceCfg {
        DeviceCfg {
            id: id.into(),
            name: name.into(),
            ..DeviceCfg::default()
        }
    }

    fn snap(endpoints: Vec<Endpoint>) -> Snapshot {
        Snapshot {
            endpoints,
            ..Snapshot::default()
        }
    }

    #[test]
    fn matches_by_id_then_name_then_adapter() {
        let s = snap(vec![
            ep("id1", "Speakers (Acme)", Flow::Render, DevState::Active),
            ep(
                "id2-new",
                "Headphones (Beta Buds)",
                Flow::Render,
                DevState::Active,
            ),
            ep("id3", "Headphones (Gamma)", Flow::Render, DevState::Active),
        ]);
        let slots = resolve(
            Flow::Render,
            &[
                cfg("id1", "Old name"),
                cfg("id2-old", "Headphones (Beta Buds)"),
                cfg("id-x", "Gamma Headphones (Gamma)"),
            ],
            &s,
        );
        assert_eq!(slots[0].id.as_deref(), Some("id1"));
        assert_eq!(slots[1].id.as_deref(), Some("id2-new"));
        assert_eq!(slots[2].id.as_deref(), Some("id3"));
        assert!(slots.iter().all(Slot::is_connected));
    }

    #[test]
    fn active_wins_over_stale_twin() {
        let s = snap(vec![
            ep(
                "old",
                "Microphone (USB Cam)",
                Flow::Capture,
                DevState::NotPresent,
            ),
            ep("new", "Mikrofon (USB Cam)", Flow::Capture, DevState::Active),
        ]);
        let slots = resolve(Flow::Capture, &[cfg("old", "Microphone (USB Cam)")], &s);
        assert_eq!(slots[0].id.as_deref(), Some("new"));
        assert!(slots[0].is_connected());
    }

    #[test]
    fn disconnected_and_missing_are_kept_not_replaced() {
        let s = snap(vec![
            ep("a", "Headphones (Beta)", Flow::Render, DevState::Unplugged),
            ep("b", "Speakers (Acme)", Flow::Render, DevState::Active),
        ]);
        let slots = resolve(
            Flow::Render,
            &[
                cfg("a", "Headphones (Beta)"),
                cfg("gone", "Headphones (Delta)"),
            ],
            &s,
        );
        assert_eq!(
            slots[0].presence,
            Presence::NotConnected(DevState::Unplugged)
        );
        assert_eq!(slots[0].status(), "Not connected");
        assert_eq!(slots[1].presence, Presence::Missing);
        assert_eq!(slots[1].label, "Headphones (Delta)");
        assert_eq!(slots[1].connected_id(), None);
    }

    #[test]
    fn same_endpoint_is_not_used_twice() {
        let s = snap(vec![ep(
            "a",
            "Speakers (Acme)",
            Flow::Render,
            DevState::Active,
        )]);
        let slots = resolve(
            Flow::Render,
            &[cfg("a", "Speakers (Acme)"), cfg("a", "Speakers (Acme)")],
            &s,
        );
        assert!(slots[0].is_connected());
        assert_eq!(slots[1].presence, Presence::Missing);
    }

    #[test]
    fn flows_do_not_mix() {
        let s = snap(vec![ep(
            "a",
            "Speakers (Acme)",
            Flow::Capture,
            DevState::Active,
        )]);
        let slots = resolve(Flow::Render, &[cfg("a", "Speakers (Acme)")], &s);
        assert_eq!(slots[0].presence, Presence::Missing);
    }

    #[test]
    fn view_marks_current_and_extra() {
        let mut s = snap(vec![
            ep("a", "Speakers (Acme)", Flow::Render, DevState::Active),
            ep("b", "Cable Input (Virtual)", Flow::Render, DevState::Active),
            ep("c", "Headphones (Beta)", Flow::Render, DevState::Active),
        ]);
        s.defaults.insert((Flow::Render, Role::Console), "b".into());
        s.defaults
            .insert((Flow::Render, Role::Communications), "c".into());
        s.volumes.insert(
            "b".into(),
            Volume {
                level: 0.5,
                muted: false,
            },
        );
        let config = Config {
            outputs: vec![
                DeviceCfg {
                    alias: "Desk".into(),
                    ..cfg("a", "Speakers (Acme)")
                },
                DeviceCfg {
                    alias: "Buds".into(),
                    ..cfg("c", "Headphones (Beta)")
                },
            ],
            ..Config::default()
        };
        let view = build_view(Flow::Render, &config, &s);
        let extra = view
            .extra
            .as_ref()
            .expect("current device is not in the list");
        assert_eq!(extra.id.as_deref(), Some("b"));
        assert_eq!(
            extra.volume,
            Some(Volume {
                level: 0.5,
                muted: false
            })
        );
        assert_eq!(
            view.current().map(|s| s.label.as_str()),
            Some("Cable Input (Virtual)")
        );
        assert_eq!(view.comms_note.as_deref(), Some("Buds"));
        assert!(!view.is_current(&view.slots[0]));

        s.defaults.insert((Flow::Render, Role::Console), "a".into());
        let view = build_view(Flow::Render, &config, &s);
        assert!(view.extra.is_none());
        assert!(view.is_current(&view.slots[0]));
        assert_eq!(view.current().map(|s| s.label.as_str()), Some("Desk"));
    }

    #[test]
    fn tray_code_is_the_users_own_or_the_glyphs() {
        let mut s = snap(vec![
            ep("a", "Headphones (Acme)", Flow::Render, DevState::Active),
            ep("b", "Headphones (Beta)", Flow::Render, DevState::Active),
            ep("c", "Speakers (Gamma)", Flow::Render, DevState::Active),
        ]);
        s.defaults.insert((Flow::Render, Role::Console), "c".into());
        let config = Config {
            outputs: vec![
                DeviceCfg {
                    short: "sc".into(),
                    ..cfg("a", "Headphones (Acme)")
                },
                cfg("b", "Headphones (Beta)"),
            ],
            ..Config::default()
        };
        let view = build_view(Flow::Render, &config, &s);
        assert_eq!(view.slots[0].code, "SC");
        assert_eq!(view.slots[1].code, "PH");
        assert_eq!(view.extra.as_ref().map(|s| s.code.as_str()), Some("SP"));
    }

    #[test]
    fn comms_note_ignored_when_role_not_switched() {
        let mut s = snap(vec![
            ep("a", "Speakers (Acme)", Flow::Render, DevState::Active),
            ep("c", "Headphones (Beta)", Flow::Render, DevState::Active),
        ]);
        s.defaults.insert((Flow::Render, Role::Console), "a".into());
        s.defaults
            .insert((Flow::Render, Role::Communications), "c".into());
        let mut config = Config::default();
        config.set_roles(&[Role::Console, Role::Multimedia]);
        assert!(build_view(Flow::Render, &config, &s).comms_note.is_none());
    }
}
