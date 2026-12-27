//! One driver file per attachment. Driver IDs are machine-wide. Windows
//! enumerates the session's visible Xbox controllers independently of those IDs.
use super::{Cancellation, Fault, GamepadEffect, Link, Logger, Phase};
use std::{
    io::ErrorKind,
    thread,
    time::{Duration, Instant},
};
use vibeshine_gamepad_reports::vhf::{Driver, XBOX_SERIES};
use vibeshine_sdk::lifecycle::{ResourceClaim, ResourceReuse};

// The first controller must appear alone at index zero. Additional pads
// must fill one free index without removing or moving an existing player.
pub(super) fn expected_slots(before: u8, owned: u32) -> Result<u8, Fault> {
    if before.count_ones() != owned {
        return Err(
            "An unrelated XInput controller is already visible. Free slot 0 and reconnect".into(),
        );
    }
    let next = (0..4)
        .map(|i| 1 << i)
        .find(|bit| before & bit == 0)
        .ok_or("This Windows session has no free XInput slot")?;
    Ok(before | next)
}

pub(super) trait Binding {
    // Only startup may assign a device. Verification after publication is read-only.
    fn attach(&mut self) -> Result<bool, Fault>;
    fn verify(&self) -> Result<(), Fault>;
    fn detached(&self) -> Result<(), Fault>;
}

struct Pad<'a, B: Binding> {
    id: u8,
    binding: B,
    driver: Option<Driver>,
    claim: Option<ResourceClaim>,
    logger: &'a Logger,
}

impl<B: Binding> Drop for Pad<'_, B> {
    fn drop(&mut self) {
        // Close our file even on failed destroy before checking for detached
        // instances. Never clear a live device's session to "unplug" it.
        let destroyed = self.driver.take().unwrap().destroy(self.id).is_ok();
        let detached = self.binding.detached();
        if destroyed && detached.is_ok() {
            self.claim.take().unwrap().confirm_release();
        } else {
            let _ = self.logger.log_warning(
                "VHF controller cleanup was incomplete",
                detached
                    .err()
                    .map_or("The driver did not confirm controller removal", |e| e.0),
                "The host leaves this driver ID reserved. Other controllers continue",
            );
        }
    }
}

pub(super) fn serve<B: Binding>(
    link: &Link,
    cancel: &Cancellation,
    driver: Driver,
    mut reserve: impl FnMut(u8) -> Result<Option<B>, Fault>,
) -> Result<(), Fault> {
    if !driver.supports(XBOX_SERIES) || !driver.feedback_supported() {
        return Err(
            "The installed VHF driver lacks the Xbox Series input and feedback profile".into(),
        );
    }
    for offset in 0..driver.capacity {
        if link.stopped(cancel) {
            return Ok(());
        }
        let id = (link.pad + offset) % driver.capacity;
        let Some(binding) = reserve(id)? else {
            continue;
        };
        let Ok(claim) = ResourceReuse::AfterRelease(format!("Vibeshine VHF controller {id}"))
            .claim(&link.logger)
        else {
            continue;
        };
        if let Err(error) = driver.create(id, XBOX_SERIES) {
            // An invalid successful reply can leave an owned device behind.
            if error.kind() != ErrorKind::InvalidData || driver.destroy(id).is_ok() {
                claim.confirm_release();
            }
            if matches!(
                error.kind(),
                ErrorKind::ResourceBusy | ErrorKind::AlreadyExists
            ) {
                continue;
            }
            return Err("The VHF driver could not create an Xbox Series controller".into());
        }
        let mut pad = Pad {
            id,
            binding,
            driver: Some(driver),
            claim: Some(claim),
            logger: &link.logger,
        };
        let start = Instant::now();
        while !link.stopped(cancel) {
            if pad.binding.attach()? {
                return pump(link, cancel, &pad);
            }
            if start.elapsed() >= Duration::from_secs(5) {
                return Err(
                    "Windows did not publish the session-bound VHF collection in time".into(),
                );
            }
            // Waiting even one scheduler tick here lets an already-running
            // XInput consumer enumerate the unassigned collection. Yield
            // between probes while PnP is creating the per-slot nodes.
            if start.elapsed() < Duration::from_millis(25) {
                thread::yield_now();
            } else {
                thread::sleep(Duration::from_millis(2));
            }
        }
        return Ok(());
    }
    Err("No free VHF controller ID is available on this computer".into())
}

fn pump(link: &Link, cancel: &Cancellation, pad: &Pad<'_, impl Binding>) -> Result<(), Fault> {
    let driver = pad.driver.as_ref().unwrap();
    let mut last = None;
    while !link.stopped(cancel) {
        pad.binding.verify()?;
        let snapshot = {
            let mut state = link.state.lock().unwrap();
            state.wake = Some(thread::current());
            state.snapshot
        };
        if last != Some(snapshot) && !link.stopped(cancel) {
            driver
                .state(pad.id, snapshot)
                .map_err(|_| "The VHF controller rejected input")?;
            last = Some(snapshot);
        }
        let mut rumble = None;
        driver
            .poll(pad.id, |effect| {
                if matches!(effect, GamepadEffect::Rumble { .. }) {
                    rumble = Some(effect);
                }
            })
            .map_err(|_| "The VHF driver could not read this controller's feedback")?;
        {
            let mut state = link.state.lock().unwrap();
            state.phase = Phase::Live;
            if state.caps.rumble
                && let Some(effect) = rumble
            {
                state.feedback.clear();
                state.feedback.push(effect);
            }
        }
        // A new input report wakes us immediately. Poll idle pads for rumble
        // and ownership changes even when the client sends no input.
        thread::park_timeout(Duration::from_millis(4));
    }
    Ok(())
}
