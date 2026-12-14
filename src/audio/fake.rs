//! In-memory backend for `--demo`: generic device names, no machine identities.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use super::{
    form_factor as ff, Backend, DevState, Endpoint, Flow, Role, Snapshot, Volume, DIRTY_ALL,
};

pub struct Fake {
    snapshot: RefCell<Snapshot>,
    connecting: RefCell<Option<(String, Instant)>>,
}

fn endpoint(id: &str, name: &str, flow: Flow, state: DevState, form_factor: u32) -> Endpoint {
    Endpoint {
        id: id.to_string(),
        name: name.to_string(),
        flow,
        state,
        form_factor,
        can_reconnect: id.ends_with("-buds") || id.ends_with("-over"),
    }
}

impl Fake {
    pub fn demo() -> Fake {
        use DevState::{Active, Unplugged};
        use Flow::{Capture, Render};
        let endpoints = vec![
            endpoint(
                "demo-out-laptop",
                "Laptop Speakers (Contoso Audio)",
                Render,
                Active,
                ff::SPEAKERS,
            ),
            endpoint(
                "demo-out-room",
                "Speakers (Living Room Speaker)",
                Render,
                Active,
                ff::SPEAKERS,
            ),
            endpoint(
                "demo-out-buds",
                "Headphones (Aurora Earbuds)",
                Render,
                Active,
                ff::HEADPHONES,
            ),
            endpoint(
                "demo-out-over",
                "Headphones (Nimbus Over-Ear)",
                Render,
                Unplugged,
                ff::HEADPHONES,
            ),
            endpoint(
                "demo-out-monitor",
                "DISPLAY (HDMI Monitor)",
                Render,
                Active,
                ff::HDMI,
            ),
            endpoint(
                "demo-out-cable",
                "Cable Input (Virtual Audio Cable)",
                Render,
                Active,
                ff::SPEAKERS,
            ),
            endpoint(
                "demo-in-laptop",
                "Microphone Array (Contoso Audio)",
                Capture,
                Active,
                ff::MICROPHONE,
            ),
            endpoint(
                "demo-in-buds",
                "Headset (Aurora Earbuds)",
                Capture,
                Active,
                ff::HEADSET,
            ),
            endpoint(
                "demo-in-over",
                "Headset (Nimbus Over-Ear)",
                Capture,
                Unplugged,
                ff::HEADSET,
            ),
            endpoint(
                "demo-in-cam",
                "Microphone (USB Webcam)",
                Capture,
                Active,
                ff::MICROPHONE,
            ),
            endpoint(
                "demo-in-line",
                "Line In (Contoso Audio)",
                Capture,
                Active,
                ff::MICROPHONE,
            ),
        ];
        let mut snapshot = Snapshot {
            endpoints,
            ..Snapshot::default()
        };
        for role in Role::ALL {
            snapshot
                .defaults
                .insert((Flow::Render, role), "demo-out-buds".to_string());
            snapshot
                .defaults
                .insert((Flow::Capture, role), "demo-in-buds".to_string());
        }
        for (id, level, muted) in [
            ("demo-out-laptop", 0.42, false),
            ("demo-out-room", 0.65, false),
            ("demo-out-buds", 0.58, false),
            ("demo-out-monitor", 1.0, false),
            ("demo-out-cable", 1.0, false),
            ("demo-in-laptop", 0.72, false),
            ("demo-in-buds", 0.80, false),
            ("demo-in-cam", 0.60, false),
            ("demo-in-line", 0.50, false),
        ] {
            snapshot
                .volumes
                .insert(id.to_string(), Volume { level, muted });
        }
        Fake {
            snapshot: RefCell::new(snapshot),
            connecting: RefCell::new(None),
        }
    }
}

impl Backend for Fake {
    fn refresh(&self, _dirty: u32) -> Snapshot {
        let _ = DIRTY_ALL;
        let mut pending = self.connecting.borrow_mut();
        if pending
            .as_ref()
            .is_some_and(|(_, at)| Instant::now() >= *at)
        {
            let (id, _) = pending.take().unwrap();
            let mut snapshot = self.snapshot.borrow_mut();
            if let Some(e) = snapshot.endpoints.iter_mut().find(|e| e.id == id) {
                e.state = DevState::Active;
                snapshot.volumes.insert(
                    id,
                    Volume {
                        level: 0.3,
                        muted: false,
                    },
                );
            }
        }
        self.snapshot.borrow().clone()
    }

    fn take_dirty(&self) -> u32 {
        0
    }

    fn set_default(&self, id: &str, roles: &[Role]) -> Result<(), String> {
        let mut snapshot = self.snapshot.borrow_mut();
        let flow = snapshot
            .endpoint(id)
            .map(|e| e.flow)
            .ok_or_else(|| "unknown device".to_string())?;
        for &role in roles {
            snapshot.defaults.insert((flow, role), id.to_string());
        }
        Ok(())
    }

    fn set_volume(&self, id: &str, level: f32) -> Option<Volume> {
        let mut snapshot = self.snapshot.borrow_mut();
        let volume = snapshot.volumes.get_mut(id)?;
        volume.level = level.clamp(0.0, 1.0);
        Some(*volume)
    }

    fn set_mute(&self, id: &str, muted: bool) -> Option<Volume> {
        let mut snapshot = self.snapshot.borrow_mut();
        let volume = snapshot.volumes.get_mut(id)?;
        volume.muted = muted;
        Some(*volume)
    }

    fn reconnect(&self, id: &str) -> Result<super::bluetooth::Completion, String> {
        if !self
            .snapshot
            .borrow()
            .endpoint(id)
            .is_some_and(|e| e.can_reconnect)
        {
            return Err("This device does not support Bluetooth reconnect.".into());
        }
        *self.connecting.borrow_mut() =
            Some((id.into(), Instant::now() + Duration::from_millis(1500)));
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = tx.send(Ok(()));
        Ok(rx)
    }

    fn discover_link(&self, _probe: crate::reconnect::LinkProbe) -> Result<(), String> {
        Err("Bluetooth discovery is not available in demo mode.".into())
    }

    fn disconnect(&self, id: &str) -> Result<super::bluetooth::Completion, String> {
        let mut snapshot = self.snapshot.borrow_mut();
        let Some(adapter) = snapshot
            .endpoint(id)
            .filter(|e| e.can_reconnect && e.state.is_active())
            .map(|e| e.adapter().unwrap_or(&e.name).to_string())
        else {
            return Err("This device is not a connected Bluetooth device.".into());
        };
        // The driver drops the whole device: its output and its microphone.
        for e in &mut snapshot.endpoints {
            if e.adapter().unwrap_or(&e.name) == adapter {
                e.state = DevState::Unplugged;
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = tx.send(Ok(()));
        Ok(rx)
    }
}
