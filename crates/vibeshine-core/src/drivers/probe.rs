//! Share read-only driver checks between discovery and the console. A driver
//! that never responds can occupy one worker but cannot pile up requests.
use std::{
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

enum State<T> {
    Idle,
    Checking,
    Complete(Instant, Option<T>),
}

pub struct Probe<T, const TIMEOUT_MS: u64 = 150> {
    state: Mutex<State<T>>,
    ready: Condvar,
}

impl<T: Clone + Send + 'static, const TIMEOUT_MS: u64> Default for Probe<T, TIMEOUT_MS> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone + Send + 'static, const TIMEOUT_MS: u64> Probe<T, TIMEOUT_MS> {
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(State::Idle),
            ready: Condvar::new(),
        }
    }

    pub fn get(
        &'static self,
        name: &'static str,
        check: impl FnOnce() -> T + Send + std::panic::UnwindSafe + 'static,
    ) -> Option<T> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match &*state {
            State::Complete(at, value) if at.elapsed() < Duration::from_secs(5) => {
                return value.clone();
            }
            State::Checking => {}
            _ => {
                *state = State::Checking;
                if std::thread::Builder::new()
                    .name(name.into())
                    .spawn(move || {
                        let value = std::panic::catch_unwind(check).ok();
                        *self.state.lock().unwrap_or_else(|e| e.into_inner()) =
                            State::Complete(Instant::now(), value);
                        self.ready.notify_all();
                    })
                    .is_err()
                {
                    *state = State::Complete(Instant::now(), None);
                    return None;
                }
            }
        }
        let (state, _) = self
            .ready
            .wait_timeout_while(state, Duration::from_millis(TIMEOUT_MS), |s| {
                matches!(s, State::Checking)
            })
            .unwrap_or_else(|e| e.into_inner());
        match &*state {
            State::Complete(_, result) => result.clone(),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_counter_initialization_can_exceed_the_inventory_timeout() {
        static PROBE: Probe<u8, 2000> = Probe::new();
        let result = PROBE.get("cold-counter", || {
            std::thread::sleep(Duration::from_millis(200));
            1
        });
        assert_eq!(result, Some(1));
    }

    #[test]
    fn stalled_probe_is_bounded_and_reused_after_a_late_reply() {
        static PROBE: Probe<u8> = Probe::new();
        let (send, receive) = std::sync::mpsc::channel();
        let start = Instant::now();
        assert_eq!(
            PROBE.get("test-device", move || {
                receive.recv_timeout(Duration::from_secs(5)).unwrap()
            }),
            None
        );
        assert_eq!(PROBE.get("duplicate", || 20), None);
        assert!(start.elapsed() < Duration::from_secs(2));
        send.send(9).unwrap();
        assert_eq!(PROBE.get("duplicate", || 21), Some(9));
        assert_eq!(PROBE.get("duplicate", || 22), Some(9));
    }
}
