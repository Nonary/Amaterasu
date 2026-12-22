//! At most one adjustment per PLAY may be in flight. The media thread
//! never waits on the request side and only publishes verified effects.
use super::routes::ActionError;
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicU8, AtomicU64, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};
use vibeshine_sdk::client::{Adjustment, ChangeStatus, Tuning};

#[derive(Default)]
pub(crate) struct Mailbox {
    limit: OnceLock<u64>,
    applied: AtomicU64,
    fec: AtomicU8,
    status: AtomicU8,
    slot: Mutex<Slot>,
}

#[derive(Default)]
struct Slot {
    last: Option<Instant>,
    request: Option<Request>,
}

pub(crate) struct Request {
    pub adjustment: Adjustment,
    pub epoch: u32,
    pub deadline: Instant,
    // Per-request so a late encoder result can never confirm another call.
    receipt: Option<mpsc::SyncSender<Adjustment>>,
}

impl Mailbox {
    pub(crate) fn initialize(&self, limit: u64, fec: Option<u8>) {
        self.fec.store(fec.unwrap_or(0), Ordering::Release);
        let _ = self.limit.set(limit);
    }

    fn status(&self) -> ChangeStatus {
        match self.status.load(Ordering::Acquire) {
            n if n == ChangeStatus::Pending as u8 => ChangeStatus::Pending,
            n if n == ChangeStatus::Applied as u8 => ChangeStatus::Applied,
            n if n == ChangeStatus::Unconfirmed as u8 => ChangeStatus::Unconfirmed,
            _ => ChangeStatus::Idle,
        }
    }

    pub(super) fn snapshot(&self) -> Option<Tuning> {
        let limit_bps = *self.limit.get()?;
        let last_change = self.status();
        let applied_bps =
            std::num::NonZeroU64::new(self.applied.load(Ordering::Acquire)).map(|n| n.get());
        let fec_percent =
            std::num::NonZeroU8::new(self.fec.load(Ordering::Acquire)).map(|n| n.get());
        Some(Tuning {
            limit_bps,
            applied_bps,
            fec_percent,
            last_change,
        })
    }

    pub(super) fn submit(
        &self,
        adjustment: Adjustment,
        observed: Option<Tuning>,
        epoch: u32,
        confirm: bool,
    ) -> Result<(), ActionError> {
        let mut slot = self.slot.try_lock().map_err(|_| ActionError::Unavailable)?;
        let snapshot = self.snapshot().ok_or(ActionError::Disabled)?;
        // A previous adjustment can finish during the handler call. Compare
        // what the handler saw while reserving the only slot for this PLAY.
        if observed != Some(snapshot) {
            return Err(ActionError::SnapshotChanged);
        }
        if !match adjustment {
            Adjustment::Bitrate(rate) => (128_000..=snapshot.limit_bps).contains(&rate),
            Adjustment::Fec(percent) => {
                snapshot.fec_percent.is_some() && (5..=50).contains(&percent)
            }
        } {
            return Err(ActionError::BadRequest);
        }
        let now = Instant::now();
        if snapshot.last_change == ChangeStatus::Pending
            || slot
                .last
                .is_some_and(|t| now.duration_since(t) < Duration::from_millis(250))
        {
            return Err(ActionError::Unavailable);
        }
        let deadline = now + Duration::from_millis(500);
        let (receipt, wait) = if confirm {
            let (tx, rx) = mpsc::sync_channel(1);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        slot.last = Some(now);
        slot.request = Some(Request {
            adjustment,
            epoch,
            deadline,
            receipt,
        });
        self.status
            .store(ChangeStatus::Pending as u8, Ordering::Release);
        drop(slot);
        if let Some(rx) = wait
            && rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .ok()
                != Some(adjustment)
        {
            return Err(ActionError::Unconfirmed);
        }
        Ok(())
    }

    pub(crate) fn take(&self) -> Option<Request> {
        if self.status() != ChangeStatus::Pending {
            return None;
        }
        self.slot.try_lock().ok()?.request.take()
    }

    pub(crate) fn complete(&self, request: Request, confirmed: Option<Adjustment>) {
        match confirmed {
            Some(Adjustment::Bitrate(n)) => self.applied.store(n, Ordering::Release),
            Some(Adjustment::Fec(n)) => self.fec.store(n, Ordering::Release),
            None => {}
        }
        let status = if confirmed.is_some() {
            ChangeStatus::Applied
        } else {
            ChangeStatus::Unconfirmed
        };
        self.status.store(status as u8, Ordering::Release);
        if let (Some(tx), Some(value)) = (request.receipt, confirmed)
            && Instant::now() < request.deadline
        {
            // A timed-out or disconnected reader cannot hold up streaming.
            let _ = tx.try_send(value);
        }
    }
}
