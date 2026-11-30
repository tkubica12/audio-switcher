//! In-memory backend for `--demo`: generic device names, no machine identities.

use std::cell::RefCell;

use super::{
    form_factor as ff, Backend, DevState, Endpoint, Flow, Role, Snapshot, Volume, DIRTY_ALL,
};

pub struct Fake {
    snapshot: RefCell<Snapshot>,
}

fn endpoint(id: &str, name: &str, flow: Flow, state: DevState, form_factor: u32) -> Endpoint {
    Endpoint {
        id: id.to_string(),
        name: name.to_string(),
        flow,
        state,
        form_factor,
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
        }
    }
}

impl Backend for Fake {
    fn refresh(&self, _dirty: u32) -> Snapshot {
        let _ = DIRTY_ALL;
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
}
