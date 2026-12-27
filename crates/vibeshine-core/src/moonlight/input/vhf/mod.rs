//! Optional Client controller hooks for the installed Vibeshine VHF driver.
//! Non-controller input continues through the existing Win32 provider.
#[cfg(windows)]
mod native;
mod player_one;
mod preference;
pub(crate) use player_one::{PlayerOne, PlayerOneRoute};
pub(crate) use preference::Preference;
use vibeshine_gamepad_reports::vhf as protocol;
#[cfg(test)]
mod tests;

use super::snapshot::Snapshot;
use protocol::{DUALSENSE, DUALSHOCK, Driver, SWITCH, XBOX_ONE, XBOX_SERIES};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    io::{self, ErrorKind},
    rc::Rc,
    time::{Duration, Instant},
};
#[cfg(test)]
use vibeshine_sdk::{client::GamepadMode, stream::GamepadFamily};
use vibeshine_sdk::{
    lifecycle::{CleanupFailure, CleanupResult, ProviderContext, ResourceClaim, ResourceReuse},
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    stream::{
        FeedbackHooks, GamepadCapabilities, GamepadEffect, GamepadFeedback, InputEvent, InputHooks,
        MotionSensor, TouchPhase,
    },
};

/// Query the same v2 endpoint used for input, without creating a controller.
#[cfg(windows)]
pub(crate) fn inspect_driver() -> io::Result<String> {
    native::connect(&Logger::stderr("vhf-inspect")).map(|driver| driver.description())
}

#[cfg(windows)]
pub(in crate::moonlight) fn install(
    context: &ProviderContext,
    mode: Preference,
    player_one: Option<PlayerOneRoute>,
    input: &mut InputHooks,
    feedback: &mut FeedbackHooks,
) {
    let backend = match player_one {
        Some(route) => Backend::Retained(route),
        None => {
            let logger = context.logger().clone();
            Backend::session(
                context,
                Pads::new(mode, logger.clone(), move || native::connect(&logger)),
            )
        }
    };
    bind(context, backend, input, feedback);
}

// A retained player one and the session's other controllers use the same
// driver file. Only the application-owned route outlives the input worker.
#[derive(Clone)]
enum Backend {
    Session(Rc<RefCell<Pads>>),
    Retained(PlayerOneRoute),
}

impl Backend {
    fn session(context: &ProviderContext, pads: Pads) -> Self {
        let pads = Rc::new(RefCell::new(pads));
        let cleanup = pads.clone();
        context.defer_cleanup(move || cleanup.borrow_mut().close());
        Self::Session(pads)
    }
}

fn bind(
    context: &ProviderContext,
    backend: Backend,
    input: &mut InputHooks,
    feedback: &mut FeedbackHooks,
) {
    // This hook runs after the trusted host's original-event grant check
    // and the inner permission check on any event a hook translated.
    let controller = backend.clone();
    let logger = context.logger().clone();
    let retiring = context.cancellation();
    input.push_named("vibeshine-core.gamepad", move |event, next, decision| {
        let Some(slot) = event.controller_slot() else {
            return next.call(event);
        };
        if retiring.is_cancelled() {
            *decision = Decision::explained(
                &logger,
                Warning::new(
                    "Client controller event skipped",
                    "This input provider is retiring",
                    "The event cannot reopen the old controller",
                )
                .for_operation("client.gamepad", FailureAction::Degrade),
            );
        } else {
            *decision = match &controller {
                Backend::Session(pads) => pads.borrow_mut().apply(slot, event),
                Backend::Retained(route) => route.apply(event),
            };
        }
        Ok(())
    });
    feedback.push_named("vibeshine-core.gamepad", move |(), next, decision| {
        let pads = match &backend {
            Backend::Retained(route) => return Ok(route.feedback(decision)),
            Backend::Session(pads) => pads,
        };
        let mut devices = pads.borrow_mut();
        if devices.slots.is_empty() && devices.pending.is_empty() {
            drop(devices);
            next.call(())
        } else {
            Ok(devices.feedback(decision))
        }
    });
}

struct Slot {
    id: u8,
    claim: ResourceClaim,
    profile: u16,
    state: Snapshot,
    contacts: [Option<u32>; 2],
    attachment: Decision,
    announced: Option<(u16, GamepadCapabilities, Decision)>,
    active: bool,
    motion: [bool; 2],
}

impl Slot {
    fn submit(&mut self, driver: &Driver, event: InputEvent) -> io::Result<()> {
        if let Some(state) = self.state.updated(event)? {
            driver.state(self.id, state)?;
            self.state = state;
            // The driver's HID encoders do not expose the extra paddles
            // or capacitive sensors. Xbox One also lacks Share.
            let controls = if self.profile == XBOX_ONE {
                0xf7ff
            } else {
                0x0030_f7ff
            };
            return if state.buttons & !controls != 0 {
                Err(ErrorKind::Unsupported.into())
            } else {
                Ok(())
            };
        }
        match event {
            InputEvent::GamepadConnected { .. } | InputEvent::GamepadArrival { .. } => Ok(()),
            InputEvent::GamepadBattery {
                status, percent, ..
            } => driver.battery(self.id, status, percent),
            InputEvent::GamepadMotion { sensor, sample, .. }
                if matches!(self.profile, DUALSHOCK | DUALSENSE | SWITCH) =>
            {
                driver.motion(self.id, sensor, sample)?;
                self.motion[usize::from(sensor == MotionSensor::Gyroscope)] = true;
                Ok(())
            }
            InputEvent::GamepadTouch {
                contact,
                phase,
                x,
                y,
                ..
            } if matches!(self.profile, DUALSHOCK | DUALSENSE) => {
                if phase == TouchPhase::CancelAll {
                    driver.touch(self.id, 0, phase, 0, 0)?;
                    self.contacts.fill(None);
                    return Ok(());
                }
                let index = self
                    .contacts
                    .iter()
                    .position(|id| *id == Some(contact))
                    .or_else(|| {
                        (phase == TouchPhase::Down)
                            .then(|| self.contacts.iter().position(Option::is_none))
                            .flatten()
                    })
                    .ok_or(ErrorKind::InvalidInput)?;
                driver.touch(self.id, index as u8, phase, x, y)?;
                self.contacts[index] = (phase != TouchPhase::Up).then_some(contact);
                Ok(())
            }
            _ => Err(ErrorKind::Unsupported.into()),
        }
    }
}

struct Pads {
    mode: Preference,
    retain_first: bool,
    open: Box<dyn Fn() -> io::Result<Driver>>,
    driver: Option<Driver>,
    slots: BTreeMap<u8, Slot>,
    pending: Vec<GamepadFeedback>,
    logger: Logger,
    // Pad reports can arrive at controller polling rates. Retain a matching
    // explanation for each degraded call while logging the transition once.
    skipped: BTreeMap<u8, (ErrorKind, Decision)>,
    retry: Option<(Instant, ErrorKind)>,
}

impl Pads {
    fn new(
        mode: Preference,
        logger: Logger,
        open: impl Fn() -> io::Result<Driver> + 'static,
    ) -> Self {
        Self {
            mode,
            retain_first: false,
            open: Box::new(open),
            driver: None,
            slots: BTreeMap::new(),
            pending: Vec::new(),
            logger,
            skipped: BTreeMap::new(),
            retry: None,
        }
    }

    fn ensure(&mut self, pad: u8, event: InputEvent) -> io::Result<()> {
        if self.driver.is_none() {
            if let Some((deadline, reason)) = self.retry
                && Instant::now() < deadline
            {
                return Err(reason.into());
            }
            self.driver = Some((self.open)().inspect_err(|error| {
                self.retry = Some((Instant::now() + Duration::from_secs(1), error.kind()));
            })?);
            self.retry = None;
        }
        let preferred = self.mode.preferred(pad, event);
        let driver = self.driver.as_ref().unwrap();
        let profile = [
            preferred,
            XBOX_SERIES,
            XBOX_ONE,
            DUALSHOCK,
            DUALSENSE,
            SWITCH,
        ]
        .into_iter()
        .find(|p| driver.supports(*p))
        .ok_or(ErrorKind::Unsupported)?;
        if let Some(slot) = self.slots.get(&pad) {
            if (self.retain_first && pad == 0)
                || slot.profile == profile
                || !matches!(event, InputEvent::GamepadConnected { .. })
            {
                return Ok(());
            }
            self.remove(pad)?;
        }
        let driver = self.driver.as_ref().unwrap();
        // Each client numbers its first controller zero. Reserve independent
        // driver slots before create, and never destroy a different file's pad.
        let mut failure = ErrorKind::ResourceBusy;
        for id in (0..driver.capacity).map(|offset| (pad + offset) % driver.capacity) {
            if self.slots.values().any(|s| s.id == id) {
                continue;
            }
            let Ok(claim) = ResourceReuse::AfterRelease(format!("Vibeshine VHF controller {id}"))
                .claim(&self.logger)
            else {
                continue;
            };
            if let Err(error) = driver.create(id, profile) {
                // A rejected create transfers no ownership. An unexpected
                // success payload may have created a slot. In that case
                // confirm its release through this same file or fence it.
                failure = error.kind();
                if failure != ErrorKind::InvalidData || driver.destroy(id).is_ok() {
                    claim.confirm_release();
                }
                if !matches!(failure, ErrorKind::ResourceBusy | ErrorKind::AlreadyExists) {
                    break;
                }
                continue;
            }
            let mut attachment = Decision::fulfilled();
            if profile != preferred || self.mode.xbox_360 {
                attachment = Decision::explained(&self.logger,Warning::new(
                    "Client controller model substituted",
                    "The installed virtual gamepad driver cannot create the exact requested identity",
                    "The session uses a supported controller profile for standard controls",
                ).for_operation("client.gamepad", FailureAction::UseFallback));
            }
            self.slots.insert(
                pad,
                Slot {
                    id,
                    claim,
                    profile,
                    attachment,
                    announced: None,
                    active: true,
                    motion: [false; 2],
                    state: Snapshot::default(),
                    contacts: [None; 2],
                },
            );
            return Ok(());
        }
        Err(failure.into())
    }

    // Arrival can follow ordinary reports or an early player-one attachment.
    // Negotiate the announced channels even when no new device was created.
    fn announce(&mut self, pad: u8, preferred: u16, capabilities: GamepadCapabilities) -> Decision {
        let slot = self.slots.get_mut(&pad).unwrap();
        if let Some((profile, previous, decision)) = &slot.announced
            && *profile == preferred
            && *previous == capabilities
        {
            return decision.clone();
        }
        // A client can reconnect with fewer channels, or report its family
        // after the game has already seen a persistent player one. Only the
        // identity choice persists across different announcements.
        let mut decision = if slot.profile == preferred && !self.mode.xbox_360 {
            Decision::fulfilled()
        } else if slot.attachment != Decision::fulfilled() {
            slot.attachment.clone()
        } else if self.retain_first && pad == 0 {
            Decision::explained(&self.logger, Warning::new(
                "Persistent player one kept its original model",
                "The client announced a different controller family after the game started",
                "The host keeps the attached controller connected and forwards the supported controls",
            ).for_operation("client.gamepad", FailureAction::UseFallback))
        } else {
            Decision::explained(
                &self.logger,
                Warning::new(
                    "Client controller model substituted",
                    "The driver cannot create the model announced by the client",
                    "The host continues using the attached controller for supported controls",
                )
                .for_operation("client.gamepad", FailureAction::UseFallback),
            )
        };
        let driver = self.driver.as_ref().unwrap();
        let sensors =
            driver.motion_supported() && matches!(slot.profile, DUALSHOCK | DUALSENSE | SWITCH);
        if capabilities.pcm_haptics
            || (!driver.feedback_supported() && (capabilities.rumble || capabilities.rgb))
            || (!sensors && (capabilities.accelerometer || capabilities.gyroscope))
            || (capabilities.touchpad
                && (!matches!(slot.profile, DUALSHOCK | DUALSENSE) || !driver.touch_supported()))
        {
            let limited = Decision::explained(&self.logger, Warning::new(
                "Client controller features limited",
                "The selected VHF model cannot provide all announced motion, touch or feedback channels",
                "Standard controls and supported channels remain available without PCM haptics",
            ).for_operation("client.gamepad", FailureAction::Degrade));
            if decision == Decision::fulfilled() {
                decision = limited;
            }
        }
        self.pending
            .retain(|e| e.pad != pad || !matches!(e.effect, GamepadEffect::MotionRate { .. }));
        if sensors {
            for (enabled, sensor) in [
                (capabilities.accelerometer, MotionSensor::Accelerometer),
                (capabilities.gyroscope, MotionSensor::Gyroscope),
            ] {
                if enabled {
                    self.pending.push(GamepadFeedback {
                        pad,
                        effect: GamepadEffect::MotionRate { sensor, hz: 100 },
                    });
                }
            }
        }
        slot.announced = Some((preferred, capabilities, decision.clone()));
        decision
    }

    fn neutralize_first(&mut self) -> io::Result<()> {
        let Some(slot) = self.slots.get_mut(&0) else {
            return Ok(());
        };
        if !slot.active {
            return Ok(());
        }
        let driver = self.driver.as_ref().unwrap();
        driver.state(slot.id, Snapshot::default())?;
        if slot.contacts.iter().any(Option::is_some) {
            driver.touch(slot.id, 0, TouchPhase::CancelAll, 0, 0)?;
        }
        for (sent, sensor) in slot
            .motion
            .into_iter()
            .zip([MotionSensor::Accelerometer, MotionSensor::Gyroscope])
        {
            if sent {
                driver.motion(slot.id, sensor, [0; 3])?;
            }
        }
        slot.motion.fill(false);
        slot.contacts.fill(None);
        slot.state = Snapshot::default();
        slot.announced = None;
        slot.active = false;
        self.stop_feedback(0);
        Ok(())
    }

    fn deliver(&mut self, pad: u8, event: InputEvent) -> io::Result<Decision> {
        if pad >= 16 {
            return Err(ErrorKind::InvalidInput.into());
        }
        if matches!(event, InputEvent::GamepadState{active_mask,..} if active_mask & (1<<pad) == 0)
        {
            if self.retain_first && pad == 0 {
                if let Err(error) = self.neutralize_first() {
                    let _ = self.remove(pad);
                    return Err(error);
                }
            } else {
                self.remove(pad)?;
            }
            return Ok(Decision::fulfilled());
        }
        let attaching = self.slots.get(&pad).is_none_or(|s| !s.active);
        if attaching
            && matches!(
                event,
                InputEvent::GamepadTouch { .. }
                    | InputEvent::GamepadMotion { .. }
                    | InputEvent::GamepadBattery { .. }
            )
        {
            // Late auxiliary channels must never resurrect a retired device.
            return Err(ErrorKind::InvalidInput.into());
        }
        self.ensure(pad, event)?;
        let slot = self.slots.get_mut(&pad).unwrap();
        slot.active = true;
        if let InputEvent::GamepadConnected { capabilities, .. } = event {
            return Ok(self.announce(pad, self.mode.preferred(pad, event), capabilities));
        }
        slot.submit(self.driver.as_ref().unwrap(), event)?;
        if attaching || matches!(event, InputEvent::GamepadArrival { .. }) {
            return Ok(slot.attachment.clone());
        }
        Ok(Decision::fulfilled())
    }

    fn apply(&mut self, pad: u8, event: InputEvent) -> Decision {
        match self.deliver(pad, event) {
            Ok(decision) => {
                self.skipped.remove(&pad);
                decision
            }
            Err(error) => {
                let kind = error.kind();
                if !matches!(kind, ErrorKind::InvalidInput | ErrorKind::Unsupported) {
                    let _ = self.remove(pad);
                    if self.slots.is_empty() {
                        self.driver = None;
                    }
                }
                if let Some((last, decision)) = self.skipped.get(&pad)
                    && *last == kind
                {
                    return decision.clone();
                }
                let decision = Decision::explained(&self.logger, Warning::new(
                    "Client virtual gamepad unavailable",
                    &format!("The Vibeshine gamepad driver could not apply this controller event ({kind})"),
                    if kind == ErrorKind::Unsupported {
                        "The host omits unsupported controls and keeps standard input available"
                    } else {
                        "The host skips this event. Other controllers and desktop input remain available"
                    },
                ).for_operation("client.gamepad", FailureAction::Degrade));
                self.skipped.insert(pad, (kind, decision.clone()));
                decision
            }
        }
    }

    fn feedback(&mut self, decision: &mut Decision) -> Vec<GamepadFeedback> {
        let mut failed = Vec::new();
        let mut batch = std::mem::take(&mut self.pending);
        if let Some(driver) = &self.driver {
            for (&pad, slot) in &self.slots {
                if driver
                    .poll(slot.id, |effect| {
                        if slot.active {
                            batch.push(GamepadFeedback { pad, effect });
                        }
                    })
                    .is_err()
                {
                    failed.push(pad);
                }
            }
        }
        if failed.is_empty() {
            decision.fulfill(());
        } else {
            *decision = Decision::explained(&self.logger,Warning::new(
                "Client controller feedback interrupted",
                "The virtual gamepad driver did not return a complete feedback event for this controller",
                "The host retires the affected controller and continues servicing other devices",
            ).for_operation("client.gamepad.feedback",FailureAction::Degrade));
            for pad in failed {
                batch.retain(|e| e.pad != pad);
                let _ = self.remove(pad);
            }
            batch.append(&mut self.pending);
        }
        batch
    }

    fn stop_feedback(&mut self, pad: u8) {
        self.pending.retain(|e| e.pad != pad);
        self.pending.push(GamepadFeedback {
            pad,
            effect: GamepadEffect::Rumble { low: 0, high: 0 },
        });
    }

    fn remove(&mut self, pad: u8) -> io::Result<()> {
        let Some(slot) = self.slots.remove(&pad) else {
            return Ok(());
        };
        self.stop_feedback(pad);
        match self.driver.as_ref().unwrap().destroy(slot.id) {
            Ok(()) => {
                slot.claim.confirm_release();
                Ok(())
            }
            Err(error) => {
                let _ = self.logger.log_warning(
                    "Virtual gamepad release unconfirmed",
                    "The Vibeshine driver did not acknowledge destruction of an owned controller",
                    "The host keeps this slot reserved and releases the remaining controllers",
                );
                Err(error)
            }
        }
    }

    fn close(&mut self) -> CleanupResult {
        let mut failed = false;
        while let Some(&pad) = self.slots.keys().next() {
            failed |= self.remove(pad).is_err();
        }
        self.driver = None;
        if failed {
            Err(CleanupFailure::new(
                "A virtual controller did not confirm release",
            ))
        } else {
            Ok(())
        }
    }
}
