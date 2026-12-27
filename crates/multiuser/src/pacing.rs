//! Soft execution-time budget for one presenting Windows game.
use std::collections::BTreeMap;
use streaming_seat_helpers::PacingPolicy;

#[cfg(windows)]
mod channel;
#[cfg(windows)]
mod native;
#[cfg(windows)]
pub(crate) use native::{Owner, connected, matches_player, profile_readiness, start_for};
#[cfg(windows)]
pub use native::{readiness, start};
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Engine {
    luid: u64,
    physical: u32,
    node: u32,
}

impl Engine {
    fn parse(name: &str) -> Option<(u32, Self)> {
        let (pid, adapter) = name.strip_prefix("pid_")?.split_once("_luid_0x")?;
        let (high, adapter) = adapter.split_once("_0x")?;
        let (low, adapter) = adapter.split_once("_phys_")?;
        let (physical, node) = adapter.split_once("_eng_")?;
        let (node, kind) = node.split_once("_engtype_")?;
        // Copy, video encode/decode and other independent queues cannot
        // consume a game's graphics budget. Don't sum concurrent nodes.
        if kind != "3D" && !kind.starts_with("Compute") && kind != "Graphics" {
            return None;
        }
        let luid = u64::from(u32::from_str_radix(high, 16).ok()?) << 32
            | u64::from(u32::from_str_radix(low, 16).ok()?);
        Some((
            pid.parse().ok()?,
            Self {
                luid,
                physical: physical.parse().ok()?,
                node: node.parse().ok()?,
            },
        ))
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Process {
    pid: u32,
    born: u64,
    session: u32,
    // Computed from the pinned process identity for this worker. A change
    // in attribution cannot carry a delta across the boundary.
    billable: bool,
}

// Raw GPU Engine running time in 100 ns ticks, never wall time spent queued.
type Snapshot = BTreeMap<(Engine, Process), u64>;

#[derive(Default, Debug, Clone, Copy)]
struct Load {
    game: f64,
    seat: f64,
    total: f64,
}

fn measure(
    previous: &Snapshot,
    current: &Snapshot,
    target: Process,
    seconds: f64,
) -> Option<(Engine, Load)> {
    if !target.billable || !(0.25..=0.85).contains(&seconds) {
        return None;
    }
    let mut engines = BTreeMap::<Engine, Load>::new();
    for (&key @ (engine, process), &ticks) in current {
        let Some(&before) = previous.get(&key) else {
            continue;
        };
        let Some(delta) = ticks.checked_sub(before) else {
            if process == target {
                return None;
            }
            continue;
        };
        let load = engines.entry(engine).or_default();
        let percent = delta as f64 / (seconds * 100_000.);
        load.total += percent;
        if process.billable && process.session == target.session {
            load.seat += percent;
        }
        if process == target {
            load.game += percent;
        }
    }
    // Choose the game's busiest rendering node, not the busiest system GPU.
    let (engine, load) = engines
        .into_iter()
        .max_by(|a, b| a.1.game.total_cmp(&b.1.game))?;
    (load.game > 0. && load.total <= 105.).then_some((engine, load))
}

#[derive(Clone)]
struct Controller {
    policy: PacingPolicy,
    budget: f64,
    borrow: bool,
    ceiling: f64,
    cap: f64,
    overloaded: u8,
    spare: u8,
    starved: u8,
    recover_to: Option<f64>,
    borrowing: bool,
    healthy_fps: f64,
}

impl Controller {
    fn new(ceiling: f64, budget: u8, borrow: bool) -> Self {
        Self {
            #[cfg(all(windows, not(test)))]
            policy: super::accounts::seat_release()
                .map_or(PacingPolicy::BUNDLED, |release| release.pacing),
            #[cfg(any(not(windows), test))]
            policy: PacingPolicy::BUNDLED,
            budget: budget.into(),
            borrow,
            ceiling,
            cap: ceiling,
            overloaded: 0,
            spare: 0,
            starved: 0,
            recover_to: None,
            borrowing: false,
            healthy_fps: 0.,
        }
    }

    fn reset_trend(&mut self) {
        self.overloaded = 0;
        self.spare = 0;
        self.starved = 0;
    }

    fn update(&mut self, load: Load, fps: f64) -> f64 {
        if !(4.0..=3000.).contains(&fps)
            || !(0.0..=105.).contains(&load.total)
            || !(load.game > 0. && load.game <= load.seat && load.seat <= load.total)
        {
            self.reset_trend();
            return self.cap;
        }
        // A CPU-bound game may always run far below the ceiling. Require
        // a real loss relative to delivery before the engine saturated.
        if load.total < 98.5 {
            self.healthy_fps = fps.min(self.cap);
        }
        let other = load.total - load.seat;
        self.borrowing = self.borrow && other <= if self.borrowing { 6. } else { 3. };
        let target = if self.borrowing {
            self.budget.max(92.)
        } else {
            self.budget
        };
        let floor = self.ceiling.min(10.);
        if load.seat > target + 2. && load.game >= 2. {
            self.spare = 0;
            self.starved = 0;
            self.overloaded += 1;
            if self.overloaded >= self.policy.overload_samples {
                // game / fps is measured GPU execution per delivered frame.
                // Only other work in this seat consumes the same allocation.
                let available = (target - (load.seat - load.game)).max(0.);
                let affordable = fps * available / load.game;
                self.cap =
                    affordable.clamp((self.cap * self.policy.overload_floor).max(floor), self.cap);
                self.reset_trend();
            }
        } else if load.total >= 98.5
            && other >= 5.
            && fps < self.cap.min(self.healthy_fps) * 0.91
            && load.game >= 10.
        {
            self.overloaded = 0;
            self.spare = 0;
            self.starved = self.starved.saturating_add(1);
            // A brief recovery between bursts of contention must not let
            // another desktop ratchet this seat down to the minimum.
            if self.starved >= self.policy.contention_samples && self.recover_to.is_none() {
                self.recover_to = Some(self.cap);
                self.cap = (fps * 0.98)
                    .max(self.cap * self.policy.contention_floor)
                    .max(floor);
            }
        } else if load.total < 93. && load.seat < target - 3. && fps >= self.cap * 0.94 {
            self.overloaded = 0;
            self.starved = 0;
            self.spare += 1;
            if self.spare >= self.policy.recovery_samples {
                self.cap = (self.cap * self.policy.recovery_multiplier).min(self.ceiling);
                if self.recover_to.is_some_and(|prior| self.cap >= prior) {
                    self.recover_to = None;
                }
                self.reset_trend();
            }
        } else {
            self.reset_trend();
        }
        self.cap
    }
}
