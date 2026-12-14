//! Bounded connection intent, independent of driver acknowledgements and UI row indexes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use crate::audio::{DevState, Flow, Snapshot};

pub const TIMEOUT: Duration = Duration::from_secs(25);
const DISCOVERY_DELAY: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct Target {
    pub flow: Flow,
    pub id: String,
    pub label: String,
}

struct Pending {
    token: u64,
    target: Target,
    started: Instant,
    acknowledged: bool,
    link_ready: Option<Arc<AtomicBool>>,
}

/// Only the selection owns the flag. Dropping it stops discovery and invalidates late signals.
pub struct LinkProbe {
    pub id: String,
    deadline: Instant,
    ready: Weak<AtomicBool>,
}

impl LinkProbe {
    pub fn pending(&self, now: Instant) -> bool {
        now < self.deadline && self.ready.strong_count() != 0
    }

    pub fn signal(&self) -> bool {
        self.ready
            .upgrade()
            .is_some_and(|ready| !ready.swap(true, Ordering::Relaxed))
    }
}

#[derive(Default)]
pub struct Reconnect {
    next_token: u64,
    pending: Option<Pending>,
    failed: Option<String>,
}

pub enum Outcome {
    Discover(LinkProbe),
    Retry(u64, String),
    Connected(Target),
    Failed(Target, String),
}

impl Reconnect {
    pub fn begin(&mut self, target: Target, now: Instant) -> u64 {
        self.next_token += 1;
        self.failed = None;
        self.pending = Some(Pending {
            token: self.next_token,
            target,
            started: now,
            acknowledged: false,
            link_ready: None,
        });
        self.next_token
    }

    pub fn cancel(&mut self) {
        self.pending = None;
        self.failed = None;
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn connecting(&self, id: &str) -> bool {
        self.pending.as_ref().is_some_and(|p| p.target.id == id)
    }

    pub fn failed(&self, id: &str) -> bool {
        self.failed.as_deref() == Some(id)
    }

    pub fn status(&self, id: &str, now: Instant) -> Option<String> {
        if let Some(p) = self.pending.as_ref().filter(|p| p.target.id == id) {
            let remaining = TIMEOUT.saturating_sub(now.saturating_duration_since(p.started));
            Some(format!("Connecting... {}s", remaining.as_secs()))
        } else if self.failed(id) {
            Some("Failed - retry".into())
        } else {
            None
        }
    }

    fn fail(&mut self, message: String) -> Option<Outcome> {
        let p = self.pending.take()?;
        self.failed = Some(p.target.id.clone());
        Some(Outcome::Failed(p.target, message))
    }

    pub fn complete(&mut self, token: u64, result: Result<(), String>) -> Option<Outcome> {
        if let Some(p) = self.pending.as_mut().filter(|p| p.token == token) {
            if let Err(error) = result {
                return self.fail(error);
            }
            p.acknowledged = true;
        }
        // An accepted KS request does not mean the audio endpoint is connected.
        None
    }

    pub fn observe(&mut self, snapshot: &Snapshot, now: Instant) -> Option<Outcome> {
        let p = self.pending.as_mut()?;
        let elapsed = now.saturating_duration_since(p.started);
        if elapsed >= TIMEOUT {
            return self.fail("Timed out. Wake the device and check Bluetooth, then retry.".into());
        }
        let endpoint = snapshot
            .endpoint(&p.target.id)
            .filter(|e| e.flow == p.target.flow)?;
        match endpoint.state {
            DevState::Active => Some(Outcome::Connected(self.pending.take().unwrap().target)),
            DevState::Disabled => self.fail("The device was disabled in Windows.".into()),
            DevState::Unplugged
                if endpoint.flow == Flow::Render
                    && endpoint.can_reconnect
                    && p.acknowledged
                    && elapsed >= DISCOVERY_DELAY =>
            {
                if let Some(ready) = &p.link_ready {
                    if !ready.swap(false, Ordering::Relaxed) {
                        return None;
                    }
                    p.acknowledged = false;
                    Some(Outcome::Retry(p.token, p.target.id.clone()))
                } else {
                    let ready = p.link_ready.insert(Arc::new(AtomicBool::new(false)));
                    Some(Outcome::Discover(LinkProbe {
                        id: p.target.id.clone(),
                        deadline: p.started + TIMEOUT,
                        ready: Arc::downgrade(ready),
                    }))
                }
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::fake::Fake;
    use crate::audio::{Backend, Role, DIRTY_ALL};

    fn target() -> Target {
        Target {
            flow: Flow::Render,
            id: "demo-out-over".into(),
            label: "Headphones".into(),
        }
    }

    #[test]
    fn acknowledgement_and_another_connected_device_do_not_select_target() {
        let mut r = Reconnect::default();
        let now = Instant::now();
        let mut s = Fake::demo().refresh(DIRTY_ALL);
        let token = r.begin(target(), now);
        assert!(r.complete(token, Ok(())).is_none());
        assert!(r.observe(&s, now).is_none());
        assert!(r.connecting("demo-out-over"));
        s.endpoints
            .iter_mut()
            .find(|e| e.id == "demo-out-over")
            .unwrap()
            .state = DevState::Active;
        let Some(Outcome::Connected(t)) = r.observe(&s, now + Duration::from_secs(2)) else {
            panic!("the exact target is now connected");
        };
        assert_eq!(t.id, "demo-out-over");
        assert_eq!(t.flow, Flow::Render);
        assert!(!r.is_pending());
        assert!(r.observe(&s, now).is_none());
        assert_eq!(
            s.default_id(Flow::Render, Role::Console),
            Some("demo-out-buds")
        );
    }

    #[test]
    fn a_link_allows_a_serial_retry_but_only_active_audio_finishes_selection() {
        let mut r = Reconnect::default();
        let now = Instant::now();
        let later = now + DISCOVERY_DELAY;
        let mut s = Fake::demo().refresh(DIRTY_ALL);
        let token = r.begin(target(), now);
        r.complete(token, Ok(()));
        assert!(r.observe(&s, now).is_none());
        let Some(Outcome::Discover(probe)) = r.observe(&s, later) else {
            panic!("a stalled output should start discovery");
        };
        assert_eq!(probe.id, "demo-out-over");
        assert!(r.observe(&s, later).is_none());
        assert!(probe.signal());
        assert!(!probe.signal());
        assert!(matches!(
            r.observe(&s, later),
            Some(Outcome::Retry(t, id)) if t == token && id == "demo-out-over"
        ));
        assert!(r.is_pending());
        assert!(probe.signal());
        assert!(
            r.observe(&s, later).is_none(),
            "driver call still in flight"
        );
        r.complete(token, Ok(()));
        s.endpoints
            .iter_mut()
            .find(|e| e.id == probe.id)
            .unwrap()
            .state = DevState::Active;
        assert!(matches!(r.observe(&s, later), Some(Outcome::Connected(_))));
        assert!(!probe.pending(later));
    }

    #[test]
    fn cancellation_and_original_deadline_invalidate_discovery() {
        let mut r = Reconnect::default();
        let now = Instant::now();
        let s = Fake::demo().refresh(DIRTY_ALL);
        let start = |r: &mut Reconnect| {
            let token = r.begin(target(), now);
            r.complete(token, Ok(()));
            let Some(Outcome::Discover(probe)) = r.observe(&s, now + DISCOVERY_DELAY) else {
                panic!("expected discovery");
            };
            probe
        };
        let old = start(&mut r);
        r.cancel();
        let current = start(&mut r);
        assert!(!old.signal());
        assert!(r.observe(&s, now + DISCOVERY_DELAY).is_none());
        assert!(current.signal());
        assert!(!current.pending(now + TIMEOUT));
        assert!(matches!(
            r.observe(&s, now + TIMEOUT),
            Some(Outcome::Failed(..))
        ));
        assert!(!current.signal());
    }

    #[test]
    fn discovery_requires_an_acknowledged_supported_output() {
        let mut r = Reconnect::default();
        let now = Instant::now();
        let later = now + DISCOVERY_DELAY;
        let mut s = Fake::demo().refresh(DIRTY_ALL);
        let token = r.begin(target(), now);
        assert!(r.observe(&s, later).is_none());
        r.complete(token, Ok(()));
        s.endpoints
            .iter_mut()
            .find(|e| e.id == "demo-out-over")
            .unwrap()
            .can_reconnect = false;
        assert!(r.observe(&s, later).is_none());
        let token = r.begin(
            Target {
                flow: Flow::Capture,
                id: "demo-in-over".into(),
                ..target()
            },
            now,
        );
        r.complete(token, Ok(()));
        assert!(r.observe(&s, later).is_none());
    }

    #[test]
    fn timeout_is_bounded_and_late_connections_cannot_take_over() {
        let mut r = Reconnect::default();
        let now = Instant::now();
        let mut s = Fake::demo().refresh(DIRTY_ALL);
        r.begin(target(), now);
        assert!(r
            .observe(&s, now + TIMEOUT - Duration::from_millis(1))
            .is_none());
        assert!(matches!(
            r.observe(&s, now + TIMEOUT),
            Some(Outcome::Failed(..))
        ));
        assert!(r.failed("demo-out-over"));
        s.endpoints
            .iter_mut()
            .find(|e| e.id == "demo-out-over")
            .unwrap()
            .state = DevState::Active;
        assert!(r.observe(&s, now + TIMEOUT).is_none());
        // Also reject a first observation that arrives after the deadline.
        r.begin(target(), now);
        assert!(matches!(
            r.observe(&s, now + TIMEOUT),
            Some(Outcome::Failed(..))
        ));
    }

    #[test]
    fn cancellation_retry_and_stale_worker_results() {
        let mut r = Reconnect::default();
        let now = Instant::now();
        let first = r.begin(target(), now);
        r.cancel();
        assert!(r.complete(first, Err("old error".into())).is_none());
        assert!(!r.is_pending());
        let second = r.begin(target(), now);
        assert!(r.complete(first, Err("late error".into())).is_none());
        assert!(r.is_pending());
        assert!(matches!(
            r.complete(second, Err("radio unavailable".into())),
            Some(Outcome::Failed(..))
        ));
        assert_eq!(
            r.status("demo-out-over", now).as_deref(),
            Some("Failed - retry")
        );
        r.begin(target(), now);
        assert!(!r.failed("demo-out-over"));
        assert!(r.connecting("demo-out-over"));
    }

    #[test]
    fn removed_wrong_flow_and_disabled_targets_never_succeed() {
        let mut r = Reconnect::default();
        let now = Instant::now();
        let mut s = Fake::demo().refresh(DIRTY_ALL);
        r.begin(
            Target {
                id: "absent".into(),
                ..target()
            },
            now,
        );
        assert!(r.observe(&s, now).is_none());
        r.begin(
            Target {
                flow: Flow::Capture,
                ..target()
            },
            now,
        );
        s.endpoints
            .iter_mut()
            .find(|e| e.id == "demo-out-over")
            .unwrap()
            .state = DevState::Active;
        assert!(r.observe(&s, now).is_none());
        r.begin(target(), now);
        s.endpoints
            .iter_mut()
            .find(|e| e.id == "demo-out-over")
            .unwrap()
            .state = DevState::Disabled;
        assert!(matches!(r.observe(&s, now), Some(Outcome::Failed(..))));
    }
}
