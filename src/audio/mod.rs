//! Audio device model and the backend abstraction.
//!
//! The UI only ever talks to [`Backend`]. The real implementation sits on top of
//! the Windows Core Audio APIs ([`wasapi`]); [`fake`] is an in-memory stand-in used
//! by `--demo` for screenshots and UI tests.

pub mod bluetooth;
pub mod fake;
pub mod policy;
pub mod wasapi;

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Flow {
    Render,
    Capture,
}

impl Flow {
    pub const ALL: [Flow; 2] = [Flow::Render, Flow::Capture];

    pub fn title(self) -> &'static str {
        match self {
            Flow::Render => "Output",
            Flow::Capture => "Input",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Console,
    Multimedia,
    Communications,
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Console, Role::Multimedia, Role::Communications];

    pub fn key(self) -> &'static str {
        match self {
            Role::Console => "console",
            Role::Multimedia => "multimedia",
            Role::Communications => "communications",
        }
    }

    pub fn from_key(s: &str) -> Option<Role> {
        Role::ALL
            .into_iter()
            .find(|r| r.key().eq_ignore_ascii_case(s.trim()))
    }

    pub fn title(self) -> &'static str {
        match self {
            Role::Console => "Default device (apps, system sounds)",
            Role::Multimedia => "Default for media (music, video)",
            Role::Communications => "Default communications device (calls)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevState {
    Active,
    Disabled,
    NotPresent,
    Unplugged,
}

impl DevState {
    pub fn from_bits(bits: u32) -> DevState {
        if bits & 1 != 0 {
            DevState::Active
        } else if bits & 2 != 0 {
            DevState::Disabled
        } else if bits & 8 != 0 {
            DevState::Unplugged
        } else {
            DevState::NotPresent
        }
    }

    pub fn is_active(self) -> bool {
        self == DevState::Active
    }

    pub fn label(self) -> &'static str {
        match self {
            DevState::Active => "Connected",
            DevState::Disabled => "Disabled",
            DevState::NotPresent => "Not present",
            DevState::Unplugged => "Not connected",
        }
    }
}

/// Values of `PKEY_AudioEndpoint_FormFactor` we care about.
pub mod form_factor {
    pub const SPEAKERS: u32 = 1;
    pub const HEADPHONES: u32 = 3;
    pub const MICROPHONE: u32 = 4;
    pub const HEADSET: u32 = 5;
    pub const SPDIF: u32 = 8;
    pub const HDMI: u32 = 9;
}

#[derive(Clone, Debug, PartialEq)]
pub struct Endpoint {
    pub id: String,
    /// Windows friendly name, `Description (Adapter)`.
    pub name: String,
    pub flow: Flow,
    pub state: DevState,
    pub form_factor: u32,
    /// The audio adapter supports the Bluetooth one-shot reconnect request.
    pub can_reconnect: bool,
}

impl Endpoint {
    /// The parenthesised adapter part of the friendly name, if any.
    pub fn adapter(&self) -> Option<&str> {
        adapter_of(&self.name)
    }
}

/// `"Headphones (Acme X1)"` -> `Some("Acme X1")`.
pub fn adapter_of(name: &str) -> Option<&str> {
    let name = name.trim();
    if !name.ends_with(')') {
        return None;
    }
    let mut depth = 0i32;
    for (i, c) in name.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' => {
                depth -= 1;
                if depth == 0 {
                    let inner = name[i + 1..name.len() - 1].trim();
                    return (!inner.is_empty()).then_some(inner);
                }
            }
            _ => {}
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Volume {
    pub level: f32,
    pub muted: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub endpoints: Vec<Endpoint>,
    pub defaults: HashMap<(Flow, Role), String>,
    pub volumes: HashMap<String, Volume>,
}

impl Snapshot {
    pub fn endpoint(&self, id: &str) -> Option<&Endpoint> {
        self.endpoints.iter().find(|e| e.id == id)
    }

    pub fn default_id(&self, flow: Flow, role: Role) -> Option<&str> {
        self.defaults.get(&(flow, role)).map(String::as_str)
    }

    pub fn volume(&self, id: &str) -> Option<Volume> {
        self.volumes.get(id).copied()
    }
}

pub const DIRTY_TOPOLOGY: u32 = 1;
pub const DIRTY_DEFAULTS: u32 = 2;
pub const DIRTY_VOLUME: u32 = 4;
pub const DIRTY_ALL: u32 = DIRTY_TOPOLOGY | DIRTY_DEFAULTS | DIRTY_VOLUME;

pub trait Backend {
    /// Re-read the parts of the state selected by `dirty` and return the full state.
    fn refresh(&self, dirty: u32) -> Snapshot;
    /// Returns and clears the change flags raised by the notification callbacks.
    fn take_dirty(&self) -> u32;
    /// Makes `id` the default device for all given roles.
    fn set_default(&self, id: &str, roles: &[Role]) -> Result<(), String>;
    /// Sets the master volume (0.0..=1.0) and returns the value read back.
    fn set_volume(&self, id: &str, level: f32) -> Option<Volume>;
    fn set_mute(&self, id: &str, muted: bool) -> Option<Volume>;
    /// Starts a connection attempt; success is not evidence that the endpoint is active.
    fn reconnect(&self, id: &str) -> Result<bluetooth::Completion, String>;
    /// Notify a pending selection if its paired Bluetooth link becomes available.
    fn discover_link(&self, probe: crate::reconnect::LinkProbe) -> Result<(), String>;
    /// Asks the Bluetooth driver to drop the connection of an active endpoint's device.
    fn disconnect(&self, id: &str) -> Result<bluetooth::Completion, String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_extraction() {
        assert_eq!(adapter_of("Speakers (Acme Audio)"), Some("Acme Audio"));
        assert_eq!(adapter_of("Headset (Foo (2- Bar))"), Some("Foo (2- Bar)"));
        assert_eq!(
            adapter_of("Speakers (Realtek(R) Audio)"),
            Some("Realtek(R) Audio")
        );
        assert_eq!(adapter_of("Plain name"), None);
        assert_eq!(adapter_of("Empty ()"), None);
    }

    #[test]
    fn state_bits() {
        assert_eq!(DevState::from_bits(1), DevState::Active);
        assert_eq!(DevState::from_bits(8), DevState::Unplugged);
        assert_eq!(DevState::from_bits(4), DevState::NotPresent);
        assert_eq!(DevState::from_bits(2), DevState::Disabled);
    }
}
