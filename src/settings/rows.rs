//! Pure data model behind the settings window: which devices are listed and
//! in which order, and how an edit changes the device list in the config.

use crate::audio::{DevState, Endpoint, Flow, Role, Snapshot};
use crate::config::DeviceCfg;
use crate::icons::{self, IconKind, Rgb, ICONS, PALETTE};
use crate::model::{self, Presence};

/// One line of the settings device list.
#[derive(Clone, Debug)]
pub struct Row {
    /// Position in the configured list; `None` for devices that are not selected.
    pub cfg_index: Option<usize>,
    pub id: Option<String>,
    pub name: String,
    pub alias: String,
    pub presence: Presence,
    pub icon: &'static IconKind,
    pub color: Rgb,
    /// Configured icon key, empty when automatic.
    pub icon_key: String,
    /// Configured colour, empty when automatic.
    pub color_key: String,
    /// Configured tray code, empty when automatic.
    pub short: String,
    /// The two characters the tray indicator shows for this device.
    pub code: String,
    /// The device is the current default (apps and system sounds).
    pub current: bool,
}

impl Row {
    pub fn selected(&self) -> bool {
        self.cfg_index.is_some()
    }

    pub fn label(&self) -> &str {
        if self.alias.is_empty() {
            &self.name
        } else {
            &self.alias
        }
    }

    pub fn status(&self) -> &'static str {
        match &self.presence {
            Presence::Connected => "Connected",
            Presence::NotConnected(DevState::Disabled) => "Disabled",
            Presence::NotConnected(DevState::NotPresent) => "Not present",
            Presence::NotConnected(_) => "Not connected",
            Presence::Missing => "Not found",
        }
    }
}

fn state_rank(state: DevState) -> u8 {
    match state {
        DevState::Active => 0,
        DevState::Unplugged => 1,
        DevState::Disabled => 2,
        DevState::NotPresent => 3,
    }
}

/// Selected devices first, in configured order, then every other endpoint of
/// the flow: connected ones first, then by name.
pub fn build_rows(
    flow: Flow,
    cfgs: &[DeviceCfg],
    snap: &Snapshot,
    show_not_present: bool,
) -> Vec<Row> {
    let current = snap.default_id(flow, Role::Console);
    let is_current = |id: Option<&str>| matches!((id, current), (Some(a), Some(b)) if a == b);

    let mut rows: Vec<Row> = Vec::new();
    for slot in model::resolve(flow, cfgs, snap) {
        let Some(index) = slot.cfg_index else {
            continue;
        };
        let Some(cfg) = cfgs.get(index) else {
            continue;
        };
        rows.push(Row {
            cfg_index: Some(index),
            current: is_current(slot.id.as_deref()),
            id: slot.id,
            name: slot.name,
            alias: cfg.alias.clone(),
            presence: slot.presence,
            icon: slot.icon,
            color: slot.color,
            icon_key: cfg.icon.clone(),
            color_key: cfg.color.clone(),
            short: cfg.short.clone(),
            code: slot.code,
        });
    }

    let mut others: Vec<&Endpoint> = snap
        .endpoints
        .iter()
        .filter(|e| e.flow == flow)
        .filter(|e| !rows.iter().any(|r| r.id.as_deref() == Some(e.id.as_str())))
        .filter(|e| show_not_present || e.state != DevState::NotPresent)
        .collect();
    others.sort_by_key(|e| (state_rank(e.state), e.name.to_lowercase()));

    for e in others {
        let icon = icons::auto_icon(&e.name, flow, e.form_factor);
        rows.push(Row {
            cfg_index: None,
            id: Some(e.id.clone()),
            name: e.name.clone(),
            alias: String::new(),
            presence: if e.state.is_active() {
                Presence::Connected
            } else {
                Presence::NotConnected(e.state)
            },
            icon,
            color: icons::auto_color(&e.name),
            icon_key: String::new(),
            color_key: String::new(),
            short: String::new(),
            code: icons::tray_code("", icon),
            current: is_current(Some(e.id.as_str())),
        });
    }
    rows
}

/// Adds a device to the end of the list with the first palette colour that no
/// other device of the flow uses yet. Already selected ids are ignored.
pub fn select(list: &mut Vec<DeviceCfg>, id: &str, name: &str) {
    if list.iter().any(|d| !d.id.is_empty() && d.id == id) {
        return;
    }
    let used: Vec<Rgb> = list
        .iter()
        .filter_map(|d| icons::parse_color(&d.color))
        .collect();
    let color = PALETTE
        .iter()
        .map(|(_, c)| *c)
        .find(|c| !used.contains(c))
        .unwrap_or(PALETTE[list.len() % PALETTE.len()].1);
    list.push(DeviceCfg {
        id: id.to_owned(),
        name: name.to_owned(),
        color: icons::color_to_string(color),
        ..DeviceCfg::default()
    });
}

pub fn deselect(list: &mut Vec<DeviceCfg>, index: usize) -> bool {
    if index < list.len() {
        list.remove(index);
        true
    } else {
        false
    }
}

/// Moves a device one place up and returns its new index.
pub fn move_up(list: &mut [DeviceCfg], index: usize) -> Option<usize> {
    if index == 0 || index >= list.len() {
        return None;
    }
    list.swap(index, index - 1);
    Some(index - 1)
}

/// Moves a device one place down and returns its new index.
pub fn move_down(list: &mut [DeviceCfg], index: usize) -> Option<usize> {
    if index + 1 >= list.len() {
        return None;
    }
    list.swap(index, index + 1);
    Some(index + 1)
}

pub fn set_alias(list: &mut [DeviceCfg], index: usize, alias: &str) {
    if let Some(d) = list.get_mut(index) {
        d.alias = alias.trim().to_owned();
    }
}

/// An empty key restores the automatic icon.
pub fn set_icon(list: &mut [DeviceCfg], index: usize, key: &str) {
    if let Some(d) = list.get_mut(index) {
        d.icon = key.to_owned();
    }
}

/// An empty colour restores the automatic colour.
pub fn set_color(list: &mut [DeviceCfg], index: usize, color: &str) {
    if let Some(d) = list.get_mut(index) {
        d.color = color.to_owned();
    }
}

/// The tray code is kept as the indicator will draw it; empty restores the icon's own code.
pub fn set_short(list: &mut [DeviceCfg], index: usize, short: &str) {
    if let Some(d) = list.get_mut(index) {
        d.short = icons::normalize_short(short);
    }
}

/// Icon picker cell 0 is "Auto", cells 1.. are the known icons.
pub fn icon_key_for_cell(cell: usize) -> &'static str {
    cell.checked_sub(1)
        .and_then(|i| ICONS.get(i))
        .map_or("", |i| i.key)
}

/// Colour picker cells are the palette followed by "Auto".
pub fn color_for_cell(cell: usize) -> String {
    PALETTE
        .get(cell)
        .map_or_else(String::new, |(_, c)| icons::color_to_string(*c))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn selected_devices_come_first_then_the_rest_by_state_and_name() {
        let mut s = snap(vec![
            ep("a", "Speakers (Acme)", Flow::Render, DevState::Active),
            ep("z", "Zeta (Zed)", Flow::Render, DevState::Active),
            ep("c", "Alpha (Aaa)", Flow::Render, DevState::Unplugged),
            ep("d", "Beta (Bbb)", Flow::Render, DevState::Active),
            ep("m", "Mic (Acme)", Flow::Capture, DevState::Active),
            ep("g", "Ghost (HDMI)", Flow::Render, DevState::NotPresent),
        ]);
        s.defaults.insert((Flow::Render, Role::Console), "a".into());
        let cfgs = vec![cfg("c", "Alpha (Aaa)"), cfg("a", "Speakers (Acme)")];

        let rows = build_rows(Flow::Render, &cfgs, &s, false);
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            ["Alpha (Aaa)", "Speakers (Acme)", "Beta (Bbb)", "Zeta (Zed)"]
        );
        assert_eq!(rows[0].cfg_index, Some(0));
        assert_eq!(rows[1].cfg_index, Some(1));
        assert!(!rows[2].selected());
        assert_eq!(rows[0].status(), "Not connected");
        assert!(rows[1].current && !rows[0].current);

        let all = build_rows(Flow::Render, &cfgs, &s, true);
        assert_eq!(all.last().map(|r| r.name.as_str()), Some("Ghost (HDMI)"));
        assert_eq!(all.last().map(|r| r.status()), Some("Not present"));
    }

    #[test]
    fn configured_device_that_is_gone_stays_listed() {
        let s = snap(vec![ep(
            "a",
            "Speakers (Acme)",
            Flow::Render,
            DevState::Active,
        )]);
        let cfgs = vec![cfg("lost", "Buds (Nimbus)")];
        let rows = build_rows(Flow::Render, &cfgs, &s, false);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].presence, Presence::Missing);
        assert_eq!(rows[0].name, "Buds (Nimbus)");
        assert_eq!(rows[0].status(), "Not found");
        assert!(!rows[1].selected());
    }

    #[test]
    fn selecting_picks_an_unused_colour_and_ignores_duplicates() {
        let mut list = Vec::new();
        select(&mut list, "a", "A (x)");
        select(&mut list, "b", "B (x)");
        select(&mut list, "a", "A (x)");
        assert_eq!(list.len(), 2);
        assert_ne!(list[0].color, list[1].color);
        assert!(!list[0].color.is_empty());
        assert!(list[0].icon.is_empty());

        for i in 0..PALETTE.len() * 2 {
            select(&mut list, &format!("d{i}"), "D (x)");
        }
        assert_eq!(list.len(), 2 + PALETTE.len() * 2);
    }

    #[test]
    fn reordering_and_removal_respect_the_bounds() {
        let mut list = vec![cfg("a", "A"), cfg("b", "B"), cfg("c", "C")];
        assert_eq!(move_up(&mut list, 0), None);
        assert_eq!(move_down(&mut list, 2), None);
        assert_eq!(move_down(&mut list, 5), None);
        assert_eq!(move_up(&mut list, 2), Some(1));
        assert_eq!(list[1].id, "c");
        assert_eq!(move_down(&mut list, 0), Some(1));
        assert_eq!(list[0].id, "c");
        assert!(deselect(&mut list, 1));
        assert!(!deselect(&mut list, 9));
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn empty_values_mean_automatic() {
        let mut list = vec![cfg("a", "A")];
        set_alias(&mut list, 0, "  Desk  ");
        set_icon(&mut list, 0, "headset");
        set_color(&mut list, 0, "#112233");
        assert_eq!(list[0].alias, "Desk");
        assert_eq!(list[0].icon, "headset");
        assert_eq!(list[0].color, "#112233");
        set_alias(&mut list, 0, "");
        set_icon(&mut list, 0, "");
        set_color(&mut list, 0, "");
        assert!(list[0].alias.is_empty() && list[0].icon.is_empty() && list[0].color.is_empty());
        set_alias(&mut list, 4, "ignored");
    }

    #[test]
    fn tray_codes_are_normalised_when_set() {
        let mut list = vec![cfg("a", "A")];
        set_short(&mut list, 0, " sc7 ");
        assert_eq!(list[0].short, "SC");
        set_short(&mut list, 0, "é!");
        assert_eq!(list[0].short, "");
        set_short(&mut list, 0, "1m");
        assert_eq!(list[0].short, "1M");
        set_short(&mut list, 3, "ignored");

        let s = snap(vec![ep(
            "a",
            "Speakers (Acme)",
            Flow::Render,
            DevState::Active,
        )]);
        let mut cfgs = vec![cfg("a", "Speakers (Acme)")];
        set_short(&mut cfgs, 0, "st");
        let rows = build_rows(Flow::Render, &cfgs, &s, false);
        assert_eq!(
            (rows[0].short.as_str(), rows[0].code.as_str()),
            ("ST", "ST")
        );
        cfgs[0].short.clear();
        let rows = build_rows(Flow::Render, &cfgs, &s, false);
        assert_eq!(rows[0].short, "");
        assert_eq!(rows[0].code, rows[0].icon.code);
    }

    #[test]
    fn picker_cells_map_to_config_values() {
        assert_eq!(icon_key_for_cell(0), "");
        assert_eq!(icon_key_for_cell(1), ICONS[0].key);
        assert_eq!(icon_key_for_cell(ICONS.len()), ICONS[ICONS.len() - 1].key);
        assert_eq!(icon_key_for_cell(ICONS.len() + 1), "");
        assert_eq!(color_for_cell(0), icons::color_to_string(PALETTE[0].1));
        assert_eq!(color_for_cell(PALETTE.len()), "");
    }
}
