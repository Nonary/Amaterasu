pub(crate) mod direct;
#[cfg(target_os = "linux")]
mod dualsense;
#[cfg(target_os = "linux")]
mod dualsense_usb;
#[cfg(target_os = "linux")]
mod gamepad;
#[cfg(target_os = "linux")]
mod player_one;
mod snapshot;
#[cfg(any(windows, test))]
pub(super) mod vhf;
#[cfg(target_os = "linux")]
pub(super) use player_one::{PlayerOne, PlayerOneRoute};
#[cfg(windows)]
pub(super) use vhf::{PlayerOne, PlayerOneRoute};
#[cfg(target_os = "linux")]
mod uinput;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(super) use windows::DesktopInput;

#[cfg(target_os = "linux")]
use std::collections::{BTreeMap, BTreeSet};
#[cfg(target_os = "linux")]
use std::io;

use vibeshine_sdk::logging::Logger;
#[cfg(target_os = "linux")]
use vibeshine_sdk::logging::{FailureAction, Warning};
#[cfg(target_os = "linux")]
use vibeshine_sdk::outcome::Decision;
use vibeshine_sdk::stream::{
    BatteryStatus, GamepadCapabilities, GamepadFamily, InputEvent, MotionSensor, TouchPhase,
};
#[cfg(target_os = "linux")]
use vibeshine_sdk::stream::{GamepadEffect, GamepadFeedback, InputProvider, ProviderResult};

#[cfg(target_os = "linux")]
use gamepad::Gamepad;
use streaming_input::KEYS;
#[cfg(target_os = "linux")]
use uinput::Device;

#[cfg(target_os = "linux")]
const BUTTONS: [u16; 5] = [0x110, 0x112, 0x111, 0x113, 0x114];
#[cfg(target_os = "linux")]
const REL_AXES: [u16; 6] = [0, 1, 6, 8, 11, 12];

pub(super) enum InputPacket {
    Event(InputEvent),
    Direct(crate::client::pointer::Event),
    Unsupported,
    Ignored,
    Invalid,
}

#[derive(Default)]
pub(super) struct SkippedInputWarnings {
    invalid: bool,
    unsupported: bool,
}

impl SkippedInputWarnings {
    pub(super) fn report(&mut self, logger: &Logger, packet: InputPacket) {
        let (warned, warning, reason) = match packet {
            InputPacket::Invalid => (
                &mut self.invalid,
                "Malformed Moonlight input skipped",
                "The input packet did not match the wire format",
            ),
            InputPacket::Unsupported => (
                &mut self.unsupported,
                "Unsupported Moonlight input skipped",
                "The current input profile does not handle this control",
            ),
            InputPacket::Event(_) | InputPacket::Direct(_) | InputPacket::Ignored => return,
        };
        if !*warned {
            let _ = logger.log_warning(
                warning,
                reason,
                "This input event was skipped; supported input remains available",
            );
            *warned = true;
        }
    }
}

#[cfg(test)]
fn decode(payload: &[u8]) -> InputPacket {
    decode_for_client(payload, None)
}

pub(super) fn decode_for_client(
    payload: &[u8],
    client: Option<&crate::client::stream::Session>,
) -> InputPacket {
    if payload.len() < 8
        || u32::from_be_bytes(payload[..4].try_into().unwrap()) as usize != payload.len() - 4
    {
        return InputPacket::Invalid;
    }
    let kind = u32::from_le_bytes(payload[4..8].try_into().unwrap());
    let data = &payload[8..];
    use crate::client::pointer;
    if matches!(
        kind,
        pointer::ABSOLUTE | pointer::TOUCH_PACKET | pointer::PEN_PACKET
    ) {
        return match pointer::decode(kind, data) {
            Some(event) if client.is_some_and(|s| s.supports_pointer(event.permission())) => {
                InputPacket::Direct(event)
            }
            Some(_) => InputPacket::Unsupported,
            None => InputPacket::Invalid,
        };
    }
    let axis = |high, low| i32::from(i16::from_be_bytes([high, low]));
    use InputEvent::*;
    InputPacket::Event(match (kind, data) {
        (3 | 4, [flags, key, prefix, modifiers, 0, 0])
            if *flags <= 1 && *modifiers <= 15 && *prefix == 0x80 =>
        {
            let Some((_, usage, _)) = KEYS.iter().find(|(vk, _, _)| vk == key) else {
                return InputPacket::Unsupported;
            };
            Key {
                usage: *usage,
                pressed: kind == 3,
            }
        }
        (7, [xh, xl, yh, yl]) => PointerMove {
            dx: axis(*xh, *xl),
            dy: axis(*yh, *yl),
        },
        (8 | 9, [button @ 1..=5]) => PointerButton {
            usage: u16::from(*button),
            pressed: kind == 8,
        },
        (10, [high, low, high2, low2, 0, 0]) if high == high2 && low == low2 => Scroll {
            horizontal: 0,
            vertical: axis(*high, *low),
        },
        (0x55000001, [high, low]) => Scroll {
            horizontal: axis(*high, *low),
            vertical: 0,
        },
        (0x55000004, [pad @ 0..=15, family, low, high, ..]) if data.len() == 8 => {
            let bits = u16::from_le_bytes([*low, *high]);
            GamepadConnected {
                pad: *pad,
                family: match family {
                    1 => GamepadFamily::Xbox,
                    2 => GamepadFamily::PlayStation,
                    3 => GamepadFamily::Nintendo,
                    4 => GamepadFamily::Steam,
                    _ => GamepadFamily::Unknown,
                },
                capabilities: GamepadCapabilities {
                    rumble: bits & 2 != 0,
                    touchpad: bits & 8 != 0,
                    accelerometer: bits & 0x10 != 0,
                    gyroscope: bits & 0x20 != 0,
                    rgb: bits & 0x80 != 0,
                    pcm_haptics: bits & 0x8000 != 0,
                },
            }
        }
        (0x55000005, [pad @ 0..=15, phase, 0, 0, ..]) if data.len() == 20 => {
            let phase = match phase {
                1 => TouchPhase::Down,
                2 | 4 => TouchPhase::Up,
                3 => TouchPhase::Move,
                7 => TouchPhase::CancelAll,
                _ => return InputPacket::Unsupported,
            };
            let position = |offset| {
                let value = wire_float(data, offset)?;
                Some((value.clamp(0.0, 1.0) * 65535.0).round() as u16)
            };
            let (x, y) = if matches!(phase, TouchPhase::Down | TouchPhase::Move) {
                let (Some(x), Some(y)) = (position(8), position(12)) else {
                    return InputPacket::Invalid;
                };
                (x, y)
            } else {
                (0, 0)
            };
            GamepadTouch {
                pad: *pad,
                contact: u32::from_le_bytes(data[4..8].try_into().unwrap()),
                phase,
                x,
                y,
            }
        }
        (0x55000006, [pad @ 0..=15, sensor @ (1 | 2), 0, 0, ..]) if data.len() == 16 => {
            let [Some(x), Some(y), Some(z)] = [4, 8, 12].map(|offset| wire_float(data, offset))
            else {
                return InputPacket::Invalid;
            };
            GamepadMotion {
                pad: *pad,
                sensor: if *sensor == 1 {
                    MotionSensor::Accelerometer
                } else {
                    MotionSensor::Gyroscope
                },
                sample: [x, y, z].map(|value| (value * 1000.0).round() as i32),
            }
        }
        (0x55000007, [pad @ 0..=15, status @ 0..=5, percent, 0])
            if *percent <= 100 || *percent == 0xff =>
        {
            GamepadBattery {
                pad: *pad,
                status: match status {
                    2 | 4 => BatteryStatus::Discharging,
                    3 => BatteryStatus::Charging,
                    5 => BatteryStatus::Full,
                    _ => BatteryStatus::Unknown,
                },
                percent: (*percent <= 100).then_some(*percent),
            }
        }
        (0x0c | 0x0d, data) if data.len() == 26 => {
            let read = |offset| u16::from_le_bytes([data[offset], data[offset + 1]]);
            let pad = read(2);
            if pad >= 16
                || read(0) != 0x1a
                || read(6) != 0x14
                || read(20) != 0x9c
                || read(24) != 0x55
            {
                return InputPacket::Invalid;
            }
            GamepadState {
                pad: pad as u8,
                active_mask: read(4),
                buttons: u32::from(read(8)) | (u32::from(read(22)) << 16),
                left_trigger: data[10],
                right_trigger: data[11],
                left_x: read(12) as i16,
                left_y: read(14) as i16,
                right_x: read(16) as i16,
                right_y: read(18) as i16,
            }
        }
        (0x0d, [0 | 1, 0]) => return InputPacket::Ignored,
        (0x0c | 0x0d | 0x55000004..=0x55000007, _) => return InputPacket::Invalid,
        (3 | 4 | 7 | 8 | 9 | 10 | 0x55000001, _) => return InputPacket::Invalid,
        _ => return InputPacket::Unsupported,
    })
}

fn wire_float(data: &[u8], offset: usize) -> Option<f32> {
    let value = f32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
    value.is_finite().then_some(value)
}

#[cfg(target_os = "linux")]
pub(super) struct LinuxInput {
    keyboard: Device,
    pointer: Device,
    keys: BTreeSet<u16>,
    buttons: BTreeSet<u16>,
    horizontal: i64,
    vertical: i64,
    pads: BTreeMap<u8, Gamepad>,
    missing_samples: BTreeMap<u8, Decision>,
    player_one: Option<PlayerOneRoute>,
    gamepad_family: Option<GamepadFamily>,
    descriptions: BTreeMap<u8, (GamepadFamily, GamepadCapabilities)>,
    feedback: Vec<GamepadFeedback>,
    pcm_negotiated: bool,
    logger: Logger,
}

#[cfg(target_os = "linux")]
impl LinuxInput {
    pub fn open(logger: Logger, pcm_negotiated: bool) -> io::Result<Self> {
        Ok(Self {
            keyboard: Device::open(
                "Amaterasu Moonlight Keyboard",
                KEYS.iter().map(|&(_, _, code)| code),
                &[],
            )?,
            pointer: Device::open("Amaterasu Moonlight Mouse", BUTTONS, &REL_AXES)?,
            keys: BTreeSet::new(),
            buttons: BTreeSet::new(),
            horizontal: 0,
            vertical: 0,
            pads: BTreeMap::new(),
            missing_samples: BTreeMap::new(),
            player_one: None,
            gamepad_family: None,
            descriptions: BTreeMap::new(),
            feedback: Vec::new(),
            pcm_negotiated,
            logger,
        })
    }

    pub fn with_gamepad(mut self, gamepad: vibeshine_sdk::client::GamepadMode) -> Self {
        if matches!(
            gamepad,
            vibeshine_sdk::client::GamepadMode::DualShock4
                | vibeshine_sdk::client::GamepadMode::Xbox360
        ) {
            let _ = self.logger.log_warning(
                "Client controller model substituted",
                "The Linux provider does not expose the selected Windows controller model",
                "The host uses the corresponding PlayStation or Xbox family on Linux",
            );
        }
        self.gamepad_family = gamepad.family();
        self
    }

    pub fn with_player_one(mut self, player_one: Option<PlayerOneRoute>) -> Self {
        self.player_one = player_one;
        self
    }

    fn inject(&mut self, event: InputEvent) -> io::Result<Decision> {
        if let Some(player_one) = &self.player_one
            && event.controller_slot() == Some(0)
        {
            return player_one.apply(event);
        }
        let delivered = match event {
            InputEvent::Key { usage, pressed } => {
                let (_, _, code) = KEYS
                    .iter()
                    .find(|&&(_, hid, _)| hid == usage)
                    .ok_or(io::ErrorKind::InvalidInput)?;
                key(&mut self.keyboard, &mut self.keys, *code, pressed)
            }
            InputEvent::PointerButton { usage, pressed } => {
                let code = BUTTONS
                    .get(usize::from(usage).wrapping_sub(1))
                    .ok_or(io::ErrorKind::InvalidInput)?;
                key(&mut self.pointer, &mut self.buttons, *code, pressed)
            }
            InputEvent::PointerMove { dx, dy } => {
                self.pointer.relative(0, dx)?;
                self.pointer.relative(1, dy)?;
                self.pointer.sync()
            }
            InputEvent::Scroll {
                horizontal,
                vertical,
            } => {
                wheel(&mut self.pointer, &mut self.horizontal, 12, 6, horizontal)?;
                wheel(&mut self.pointer, &mut self.vertical, 11, 8, vertical)?;
                self.pointer.sync()
            }
            InputEvent::GamepadConnected {
                pad,
                family,
                capabilities,
            } if pad < 16 => {
                // A modern client announces on the controller channel before
                // state. Upgrade a legacy slot or replace a different controller.
                // A retransmission keeps this device and its attachment outcome.
                let description = (family, capabilities);
                if self.descriptions.insert(pad, description) != Some(description) {
                    self.remove_pad(pad);
                }
                return self.apply_pad(pad, event);
            }
            InputEvent::GamepadState {
                pad, active_mask, ..
            } if pad < 16 && active_mask & (1 << pad) == 0 => {
                // Masks for different slots can arrive out of order.
                self.descriptions.remove(&pad);
                self.remove_pad(pad);
                Ok(())
            }
            InputEvent::GamepadTouch { pad, .. }
            | InputEvent::GamepadMotion { pad, .. }
            | InputEvent::GamepadBattery { pad, .. }
                if pad < 16 =>
            {
                // Motion travels on an independent channel. Stale or early
                // samples must never create (or resurrect) a virtual device.
                let Some(device) = self.pads.get_mut(&pad) else {
                    // A motion channel can send hundreds of samples per second.
                    // Keep explaining each skipped call but log the transition once.
                    return Ok(self
                        .missing_samples
                        .entry(pad)
                        .or_insert_with(|| {
                            Decision::explained(
                                &self.logger,
                                Warning::new(
                                    "Gamepad sample skipped",
                                    "No active virtual controller owns this slot",
                                    "Samples are ignored until the controller connects",
                                )
                                .for_operation("moonlight.input", FailureAction::Degrade),
                            )
                        })
                        .clone());
                };
                return device.apply(event, false, &self.logger);
            }
            other => {
                let pad = other
                    .controller_slot()
                    .filter(|pad| *pad < 16)
                    .ok_or(io::ErrorKind::Unsupported)?;
                return self.apply_pad(pad, other);
            }
        };
        delivered.map(|()| Decision::fulfilled())
    }

    fn remove_pad(&mut self, pad: u8) {
        if let Some(mut device) = self.pads.remove(&pad) {
            self.feedback.retain(|event| event.pad != pad);
            self.feedback.extend(
                device
                    .retire_feedback()
                    .map(|effect| GamepadFeedback { pad, effect }),
            );
            if let Err(error) = device.destroy() {
                let _ = self.logger.log_warning(
                    "Linux virtual gamepad cleanup failed",
                    &format!(
                        "The retired device could not be destroyed ({})",
                        error.kind()
                    ),
                    "Other controllers and input remain available",
                );
            }
        }
    }

    fn apply_pad(&mut self, pad: u8, event: InputEvent) -> io::Result<Decision> {
        use std::collections::btree_map::Entry;
        let entry = match self.pads.entry(pad) {
            Entry::Occupied(mut entry) => return entry.get_mut().apply(event, false, &self.logger),
            Entry::Vacant(entry) => entry,
        };
        let (family, caps) = self
            .descriptions
            .get(&pad)
            .map_or((GamepadFamily::Unknown, None), |&(family, caps)| {
                (family, Some(caps))
            });
        let family = self.gamepad_family.unwrap_or(family);
        let device = Gamepad::open(pad, family, caps, self.pcm_negotiated, &self.logger)?;
        self.missing_samples.remove(&pad);
        self.feedback.extend(
            device
                .motion
                .into_iter()
                .flatten()
                .map(|sensor| GamepadFeedback {
                    pad,
                    effect: GamepadEffect::MotionRate { sensor, hz: 100 },
                }),
        );
        entry.insert(device).apply(event, true, &self.logger)
    }
}

#[cfg(target_os = "linux")]
impl InputProvider for LinuxInput {
    fn apply(&mut self, event: InputEvent, decision: &mut Decision) -> ProviderResult<()> {
        let pad = event.controller_slot();
        match self.inject(event) {
            Ok(applied) => {
                *decision = applied;
                Ok(())
            }
            Err(error) if pad.is_some() => {
                if error.kind() != io::ErrorKind::Unsupported
                    && error.kind() != io::ErrorKind::InvalidInput
                {
                    self.remove_pad(pad.unwrap());
                }
                *decision = Decision::explained(&self.logger, Warning::new(
                    "Linux virtual gamepad failed",
                    &format!("The gamepad could not apply the event ({})", error.kind()),
                    "This gamepad event was skipped; other input remains available and the gamepad can be retried",
                ).for_operation("moonlight.input", FailureAction::Degrade));
                Ok(())
            }
            Err(error) => {
                *decision = Decision::explained(
                    &self.logger,
                    Warning::new(
                        "Linux virtual input failed",
                        &format!(
                            "The virtual input device could not apply the event ({})",
                            error.kind()
                        ),
                        "This input event was not delivered",
                    )
                    .for_operation("moonlight.input", FailureAction::FailOperation),
                );
                Err(error.into())
            }
        }
    }

    fn poll_feedback(&mut self, decision: &mut Decision) -> ProviderResult<Vec<GamepadFeedback>> {
        let mut feedback = std::mem::take(&mut self.feedback);
        let mut failed = Vec::new();
        if let Some(player_one) = &self.player_one {
            let mut effects = Vec::new();
            match player_one.poll(&mut effects) {
                Ok(()) => feedback.extend(
                    effects
                        .into_iter()
                        .map(|effect| GamepadFeedback { pad: 0, effect }),
                ),
                Err(error) => {
                    feedback.push(GamepadFeedback {
                        pad: 0,
                        effect: GamepadEffect::Rumble { low: 0, high: 0 },
                    });
                    failed.push((0, error.kind()));
                }
            }
        }
        for (&pad, device) in &mut self.pads {
            let mut effects = Vec::new();
            match device.poll(&mut effects) {
                Ok(()) => feedback.extend(
                    effects
                        .into_iter()
                        .map(|effect| GamepadFeedback { pad, effect }),
                ),
                Err(error) => failed.push((pad, error.kind())),
            }
        }
        if let Some(&(_, cause)) = failed.first() {
            *decision = Decision::explained(
                &self.logger,
                Warning::new(
                    "Linux gamepad feedback interrupted",
                    &format!("A virtual controller's feedback device could not be serviced ({cause})"),
                    "The affected device is retired and can reopen on its next input. Other input continues",
                )
                .for_operation("moonlight.input.feedback", FailureAction::Degrade),
            );
            for (pad, _) in failed {
                self.remove_pad(pad);
            }
            feedback.append(&mut self.feedback);
        } else {
            decision.fulfill(());
        }
        Ok(feedback)
    }

    fn cleanup(&mut self) -> vibeshine_sdk::lifecycle::CleanupResult {
        let mut pads = Ok(());
        for (_, mut device) in std::mem::take(&mut self.pads) {
            let result = device.destroy();
            pads = pads.and(result);
        }
        let keyboard = self.keyboard.release(&self.keys);
        let pointer = self.pointer.release(&self.buttons);
        let keyboard_destroy = self.keyboard.destroy();
        let pointer_destroy = self.pointer.destroy();
        pads.and(keyboard)
            .and(pointer)
            .and(keyboard_destroy)
            .and(pointer_destroy)
            .map_err(|error| {
                vibeshine_sdk::lifecycle::CleanupFailure::new(format!(
                    "Linux virtual input cleanup failed ({})",
                    error.kind()
                ))
            })
    }
}

#[cfg(target_os = "linux")]
fn key(device: &mut Device, held: &mut BTreeSet<u16>, code: u16, pressed: bool) -> io::Result<()> {
    if pressed != held.contains(&code) {
        device.key(code, pressed)?;
        if pressed {
            held.insert(code);
        } else {
            held.remove(&code);
        }
    }
    device.sync()
}

#[cfg(target_os = "linux")]
fn wheel(
    device: &mut Device,
    remainder: &mut i64,
    precise: u16,
    legacy: u16,
    amount: i32,
) -> io::Result<()> {
    device.relative(precise, amount)?;
    let total = *remainder + i64::from(amount);
    *remainder = total % 120;
    device.relative(legacy, (total / 120) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(magic: u32, body: &[u8]) -> Vec<u8> {
        let mut bytes = ((body.len() + 4) as u32).to_be_bytes().to_vec();
        bytes.extend(magic.to_le_bytes());
        bytes.extend(body);
        bytes
    }

    #[cfg(windows)]
    #[test]
    fn plain_windows_absolute_mouse_requires_a_live_grant_and_keeps_digitizers_separate() {
        use crate::client::{
            access::{Grants, MOUSE, PEN, TOUCH, VIEW},
            pointer::{self, Contact, Output, Phase},
        };
        use crate::moonlight::tests::{reserve_desktop, sessions_fixture};
        use std::{
            io,
            sync::{atomic::Ordering, mpsc},
            time::Duration,
        };
        use vibeshine_sdk::lifecycle::ProviderScope;

        struct Sink(mpsc::Sender<(u16, u16)>);
        impl Output for Sink {
            fn position(&mut self, x: u16, y: u16) -> io::Result<()> {
                self.0.send((x, y)).unwrap();
                Ok(())
            }
            fn frame(&mut self, _: &[Option<Contact>], _: usize, _: Phase) -> io::Result<()> {
                panic!("a standard mouse grant cannot inject a touch or pen");
            }
        }
        let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
        let (sessions, _) = sessions_fixture();
        reserve_desktop(&sessions, &pairing)
            .unwrap_or_else(|_| panic!("launch refused"))
            .sent();
        let session = sessions.lock().as_ref().unwrap().extension.clone().unwrap();
        assert!(!session.client.profile.active);
        let logger = Logger::new(|_| Ok(()));
        let mut scope = ProviderScope::new(logger.clone());
        let (sent, received) = mpsc::channel();
        session
            .pointers
            .attach_with(&session, &scope.context(), move |_| Sink(sent.clone()));
        scope.started();
        let send = |x| {
            let wire = packet(pointer::ABSOLUTE, &[0, x, 0, 1, 0, 0, 0, 100, 0, 2]);
            let InputPacket::Direct(event) = decode_for_client(&wire, Some(&session)) else {
                panic!("missing absolute mouse support");
            };
            session.pointers.submit(&session, event, &logger);
        };
        send(0); // Pending PLAY.
        session.connected.store(true, Ordering::Release);
        session.update(Grants(VIEW | TOUCH | PEN));
        send(1); // No mouse permission.
        for kind in [pointer::TOUCH_PACKET, pointer::PEN_PACKET] {
            let mut data = [0; 28];
            data[0] = 1;
            assert!(matches!(
                decode_for_client(&packet(kind, &data), Some(&session)),
                InputPacket::Unsupported
            ));
        }
        session.update(Grants(VIEW | MOUSE));
        send(100);
        assert_eq!(
            received.recv_timeout(Duration::from_secs(2)).unwrap(),
            (65535, 32768)
        );
        session.cancelled.store(true, Ordering::Release);
        send(50);
        scope.finish();
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn authenticated_input_payload_translates_keyboard_and_relative_mouse() {
        for (magic, pressed) in [(3, true), (4, false)] {
            assert!(matches!(
                decode(&packet(magic, &[0, 0x41, 0x80, 0, 0, 0])),
                InputPacket::Event(InputEvent::Key { usage: 4, pressed: event }) if event == pressed
            ));
        }
        assert!(matches!(
            decode(&packet(7, &[0xff, 0xff, 0, 4])),
            InputPacket::Event(InputEvent::PointerMove { dx: -1, dy: 4 })
        ));
        assert!(matches!(
            decode(&packet(8, &[3])),
            InputPacket::Event(InputEvent::PointerButton {
                usage: 3,
                pressed: true
            })
        ));
        assert!(matches!(
            decode(&packet(7, &[0xff, 0xff, 0])),
            InputPacket::Invalid
        ));
    }

    #[test]
    fn malformed_input_does_not_hide_a_later_unsupported_control_or_block_valid_input() {
        use std::sync::mpsc;
        use vibeshine_sdk::logging::Diagnostic;

        let (sent, records) = mpsc::channel();
        let logger = Logger::with_diagnostics(move |event| {
            sent.send(event.clone()).unwrap();
            Err(std::io::Error::other("diagnostic storage unavailable"))
        });
        let mut warnings = SkippedInputWarnings::default();
        for (wire, expected) in [
            (packet(7, &[0, 1, 0]), "Malformed Moonlight input skipped"),
            // An absolute pointer packet with valid x, y, width and height is
            // outside the relative-only profile, not a malformed packet.
            (
                packet(5, &[0, 1, 0, 2, 0, 0, 7, 128, 4, 56]),
                "Unsupported Moonlight input skipped",
            ),
        ] {
            warnings.report(&logger, decode(&wire));
            let Diagnostic::Warning(warning) = records.try_recv().unwrap() else {
                panic!("expected input warning");
            };
            assert_eq!(warning.warning, expected);
            warnings.report(&logger, decode(&wire));
            assert!(records.try_recv().is_err());
        }
        assert!(matches!(
            decode(&packet(7, &[0xff, 0xff, 0, 4])),
            InputPacket::Event(InputEvent::PointerMove { dx: -1, dy: 4 })
        ));
    }

    #[test]
    fn controller_packets_preserve_masks_and_signed_axes() {
        let mut data = Vec::new();
        for value in [0x1au16, 2, 5, 0x14, 0x1009] {
            data.extend(value.to_le_bytes());
        }
        data.extend([37, 255]);
        for value in [-32768i16, 32767, -42, 17] {
            data.extend(value.to_le_bytes());
        }
        for value in [0x9cu16, 1, 0x55] {
            data.extend(value.to_le_bytes());
        }
        let decoded = |wire: &[u8]| {
            matches!(
                decode(&packet(0x0c, wire)),
                InputPacket::Event(InputEvent::GamepadState {
                    pad: 2,
                    active_mask: 5,
                    buttons: 0x11009,
                    left_trigger: 37,
                    right_trigger: 255,
                    left_x: -32768,
                    left_y: 32767,
                    right_x: -42,
                    right_y: 17,
                })
            )
        };
        assert!(decoded(&data));
        data[24] = 1;
        assert!(matches!(decode(&packet(0x0c, &data)), InputPacket::Invalid));
    }

    #[test]
    fn dualsense_arrival_and_sensor_packets_preserve_the_client_contract() {
        assert!(matches!(
            decode(&packet(
                0x55000004,
                &[3, 2, 0xba, 0x80, 0xff, 0xf7, 0x30, 0]
            )),
            InputPacket::Event(InputEvent::GamepadConnected {
                pad: 3,
                family: GamepadFamily::PlayStation,
                capabilities: GamepadCapabilities {
                    rumble: true,
                    touchpad: true,
                    accelerometer: true,
                    gyroscope: true,
                    rgb: true,
                    pcm_haptics: true,
                },
            })
        ));

        let mut motion = vec![3, 2, 0, 0];
        for value in [1.25f32, -3.0, 0.0] {
            motion.extend(value.to_le_bytes());
        }
        assert!(matches!(
            decode(&packet(0x55000006, &motion)),
            InputPacket::Event(InputEvent::GamepadMotion {
                pad: 3,
                sensor: MotionSensor::Gyroscope,
                sample: [1250, -3000, 0],
            })
        ));
        motion[4..8].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(matches!(
            decode(&packet(0x55000006, &motion)),
            InputPacket::Invalid
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn apollo_gamepad_override_changes_the_virtual_device_for_this_stream_only() {
        use std::{fs::File, os::fd::OwnedFd, os::unix::net::UnixDatagram};
        use vibeshine_sdk::client::GamepadMode;

        for (mode, expected) in [
            (GamepadMode::Switch, 0x131u16),
            (GamepadMode::Inherit, 0x130),
        ] {
            let (writer, reader) = UnixDatagram::pair().unwrap();
            reader.set_nonblocking(true).unwrap();
            let _devices = Device::fixture(vec![
                File::open("/dev/null"),
                File::open("/dev/null"),
                Ok(File::from(OwnedFd::from(writer))),
            ]);
            let mut provider = LinuxInput::open(Logger::stderr("apollo-controller"), false)
                .unwrap()
                .with_gamepad(mode);
            for event in [
                InputEvent::GamepadConnected {
                    pad: 1,
                    family: GamepadFamily::Xbox,
                    capabilities: Default::default(),
                },
                InputEvent::GamepadButton {
                    pad: 1,
                    usage: 1,
                    pressed: true,
                },
            ] {
                let mut decision = Decision::default();
                provider.apply(event, &mut decision).unwrap();
                decision.check_result(true).unwrap();
            }
            let mut report = [0; size_of::<libc::input_event>()];
            assert_eq!(reader.recv(&mut report).unwrap(), report.len());
            let offset = size_of::<libc::timeval>();
            assert_eq!(&report[offset + 2..offset + 4], &expected.to_ne_bytes());
            assert_eq!(&report[offset + 4..], &1i32.to_ne_bytes());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn gamepad_fallback_survives_a_dropped_diagnostic_and_the_next_button_is_delivered() {
        use std::{fs::File, os::fd::OwnedFd, os::unix::net::UnixDatagram, sync::mpsc};
        use vibeshine_sdk::{logging::Diagnostic, outcome::Disposition};

        let (writer, reader) = UnixDatagram::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let _devices = Device::fixture(vec![
            File::open("/dev/null"),
            File::open("/dev/null"),
            Ok(File::from(OwnedFd::from(writer))),
            File::open("/dev/null"),
        ]);
        let (tx, rx) = mpsc::channel();
        let logger = Logger::with_diagnostics(move |event| {
            tx.send(event.clone()).unwrap();
            Err(io::Error::other("diagnostic unavailable"))
        });
        let mut provider = LinuxInput::open(logger, false).unwrap();
        let mut decision = Decision::default();
        let attach = InputEvent::GamepadConnected {
            pad: 2,
            family: GamepadFamily::Steam,
            capabilities: Default::default(),
        };
        provider.apply(attach, &mut decision).unwrap();
        decision.check_result(true).unwrap();
        assert_eq!(
            decision.disposition(),
            Disposition::Changed(FailureAction::UseFallback)
        );
        let Diagnostic::Warning(warning) = rx.try_recv().unwrap() else {
            panic!("missing fallback warning");
        };
        assert_eq!(decision.explanation(), Some(&warning));
        assert!(warning.reason.contains("Steam"));
        assert!(warning.outcome.contains("Xbox"));
        provider.apply(attach, &mut decision).unwrap();
        assert_eq!(decision.explanation(), Some(&warning));

        provider
            .apply(
                InputEvent::GamepadButton {
                    pad: 2,
                    usage: 1,
                    pressed: true,
                },
                &mut decision,
            )
            .unwrap();
        assert_eq!(decision, Decision::fulfilled());
        let mut report = [0; size_of::<libc::input_event>()];
        assert_eq!(reader.recv(&mut report).unwrap(), report.len());
        let offset = size_of::<libc::timeval>();
        assert_eq!(&report[offset..offset + 2], &1u16.to_ne_bytes());
        assert_eq!(&report[offset + 2..offset + 4], &0x130u16.to_ne_bytes());
        assert_eq!(&report[offset + 4..], &1i32.to_ne_bytes());
        assert!(rx.try_recv().is_err());
        let changed = InputEvent::GamepadConnected {
            pad: 2,
            family: GamepadFamily::Xbox,
            capabilities: Default::default(),
        };
        provider.apply(changed, &mut decision).unwrap();
        assert_eq!(decision, Decision::fulfilled());
        // UI_DEV_DESTROY on a test socket fails. Its independent cleanup
        // warning must not settle the replacement controller's operation.
        assert!(
            matches!(rx.try_recv(), Ok(Diagnostic::Warning(w)) if w.warning.contains("cleanup"))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn parked_player_one_does_not_acknowledge_input_or_write_to_the_retained_device() {
        use std::{fs::File, os::fd::OwnedFd, os::unix::net::UnixDatagram, sync::mpsc};
        use vibeshine_sdk::outcome::Disposition;

        let (writer, reader) = UnixDatagram::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let _devices = Device::fixture(vec![
            Err(io::ErrorKind::Unsupported.into()),
            Ok(File::from(OwnedFd::from(writer))),
            File::open("/dev/null"),
            File::open("/dev/null"),
        ]);
        let (tx, rx) = mpsc::channel();
        let logger = Logger::with_diagnostics(move |_| {
            tx.send(()).unwrap();
            Err(io::Error::other("diagnostic unavailable"))
        });
        let route = PlayerOneRoute::new(PlayerOne::default(), &logger);
        let mut provider = LinuxInput::open(logger.clone(), false)
            .unwrap()
            .with_player_one(Some(route.clone()));
        let mut decision = Decision::default();
        provider
            .apply(InputEvent::GamepadArrival { pad: 0 }, &mut decision)
            .unwrap();
        assert_eq!(
            decision.disposition(),
            Disposition::Changed(FailureAction::Degrade)
        );
        assert!(
            decision
                .explanation()
                .unwrap()
                .reason
                .contains("force feedback")
        );
        rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
        assert!(rx.try_recv().is_err());
        let retained = route.park().unwrap();
        let mut report = [0; size_of::<libc::input_event>()];
        assert!(reader.recv(&mut report).is_ok());
        while reader.recv(&mut report).is_ok() {} // drain the neutral state
        let event = InputEvent::GamepadButton {
            pad: 0,
            usage: 1,
            pressed: true,
        };
        provider.apply(event, &mut decision).unwrap();
        assert_eq!(
            decision.disposition(),
            Disposition::Changed(FailureAction::Degrade)
        );
        assert!(decision.explanation().unwrap().reason.contains("retired"));
        let retired = decision.clone();
        provider.apply(event, &mut decision).unwrap();
        assert_eq!(decision, retired);
        rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
        assert!(rx.try_recv().is_err());
        assert_eq!(
            reader.recv(&mut report).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        provider.player_one = Some(PlayerOneRoute::new(retained, &logger));
        provider.apply(event, &mut decision).unwrap();
        assert_eq!(decision, Decision::fulfilled());
        assert_eq!(reader.recv(&mut report).unwrap(), report.len());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn blocked_motion_warning_leaves_player_one_available_for_pause() {
        use std::{fs::File, sync::mpsc, time::Duration};
        let _devices = Device::fixture(vec![File::options().write(true).open("/dev/null")]);
        let (entered, seen) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let gate = std::sync::Mutex::new(gate);
        let logger = Logger::new(move |failure| {
            let _ = entered.send(failure.operation.clone());
            gate.lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(4))
                .map_err(io::Error::other)
        });
        let route = PlayerOneRoute::new(PlayerOne::default(), &logger);
        let worker = route.clone();
        let input = std::thread::spawn(move || {
            worker.apply(InputEvent::GamepadMotion {
                pad: 0,
                sensor: MotionSensor::Gyroscope,
                sample: [0; 3],
            })
        });
        assert_eq!(
            seen.recv_timeout(Duration::from_secs(1)).unwrap(),
            "moonlight.input"
        );
        let (parked, done) = mpsc::channel();
        let pause = std::thread::spawn(move || parked.send(route.park().is_some()).unwrap());
        let result = done.recv_timeout(Duration::from_secs(1));
        let _ = release.send(());
        pause.join().unwrap();
        assert!(result.unwrap());
        let decision = input.join().unwrap().unwrap();
        assert_eq!(
            decision.explanation().unwrap().action,
            FailureAction::Degrade
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn early_motion_keeps_its_explanation_without_recreating_the_controller() {
        use std::{fs::File, sync::mpsc};
        use vibeshine_sdk::outcome::Disposition;

        let _devices = Device::fixture(vec![File::open("/dev/null"), File::open("/dev/null")]);
        let (tx, rx) = mpsc::channel();
        let logger = Logger::with_diagnostics(move |_| {
            tx.send(()).unwrap();
            Ok(())
        });
        let mut provider = LinuxInput::open(logger, false).unwrap();
        for _ in 0..10 {
            let mut decision = Decision::default();
            provider
                .apply(
                    InputEvent::GamepadMotion {
                        pad: 3,
                        sensor: MotionSensor::Accelerometer,
                        sample: [0; 3],
                    },
                    &mut decision,
                )
                .unwrap();
            decision.check_result(true).unwrap();
            assert_eq!(
                decision.disposition(),
                Disposition::Changed(FailureAction::Degrade)
            );
        }
        assert_eq!(rx.try_iter().count(), 1);
        assert!(provider.pads.is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires uinput access and creates temporary virtual devices"]
    fn controller_mask_only_retires_its_own_device() {
        let logger = vibeshine_module_state::diagnostic_logger("moonlight-gamepad-mask-test");
        let mut provider = LinuxInput::open(logger, false).unwrap();
        provider
            .inject(InputEvent::GamepadArrival { pad: 0 })
            .unwrap();
        provider
            .inject(InputEvent::GamepadArrival { pad: 1 })
            .unwrap();
        assert_eq!(provider.pads.len(), 2);
        provider
            .inject(InputEvent::GamepadState {
                pad: 1,
                active_mask: 2,
                buttons: 0,
                left_trigger: 0,
                right_trigger: 0,
                left_x: 0,
                left_y: 0,
                right_x: 0,
                right_y: 0,
            })
            .unwrap();
        // A stale packet from pad 1 must not retire the newer pad 0.
        assert_eq!(
            provider.pads.keys().copied().collect::<Vec<_>>(),
            vec![0, 1]
        );
        provider
            .inject(InputEvent::GamepadState {
                pad: 0,
                active_mask: 2,
                buttons: 0,
                left_trigger: 0,
                right_trigger: 0,
                left_x: 0,
                left_y: 0,
                right_x: 0,
                right_y: 0,
            })
            .unwrap();
        assert_eq!(provider.pads.keys().copied().collect::<Vec<_>>(), vec![1]);
        provider.cleanup().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires uinput access"]
    fn unsupported_gamepad_event_does_not_interrupt_keyboard() {
        use vibeshine_sdk::outcome::Disposition;
        let logger = vibeshine_module_state::diagnostic_logger("moonlight-gamepad-fallback-test");
        let mut provider = LinuxInput::open(logger, false).unwrap();
        let mut decision = Decision::default();
        provider
            .apply(
                InputEvent::GamepadButton {
                    pad: 0,
                    usage: 999,
                    pressed: true,
                },
                &mut decision,
            )
            .unwrap();
        assert_eq!(
            decision.disposition(),
            Disposition::Changed(FailureAction::Degrade)
        );
        assert!(decision.explanation().is_some());
        provider
            .apply(
                InputEvent::Key {
                    usage: 4,
                    pressed: true,
                },
                &mut decision,
            )
            .unwrap();
        assert_eq!(decision.disposition(), Disposition::Fulfilled);
        provider.cleanup().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires uinput access and readable joystick devices"]
    fn controller_state_is_observed_by_joydev() {
        use std::io::Read;
        use std::os::unix::fs::OpenOptionsExt;
        use std::time::{Duration, Instant};
        let logger = vibeshine_module_state::diagnostic_logger("moonlight-gamepad-joydev-test");
        let mut provider = LinuxInput::open(logger, false).unwrap();
        provider
            .inject(InputEvent::GamepadArrival { pad: 15 })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let path = loop {
            let found = std::fs::read_dir("/sys/class/input")
                .unwrap()
                .flatten()
                .find_map(|entry| {
                    let name = entry.file_name();
                    let name = name.to_str()?;
                    if !name.starts_with("js") {
                        return None;
                    }
                    let device_name =
                        std::fs::read_to_string(entry.path().join("device/name")).ok()?;
                    (device_name.trim() == "Amaterasu Moonlight Gamepad 15")
                        .then(|| format!("/dev/input/{name}"))
                });
            if let Some(path) = found {
                break path;
            }
            assert!(
                Instant::now() < deadline,
                "controller did not appear in joydev"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut js = loop {
            match std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&path)
            {
                Ok(file) => break file,
                Err(error)
                    if Instant::now() < deadline
                        && error.kind() == io::ErrorKind::PermissionDenied =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(error) => {
                    let info = std::process::Command::new("udevadm")
                        .args(["info", "--query=property", "--name", &path])
                        .output()
                        .unwrap();
                    panic!(
                        "cannot open {path}: {error}; udev properties: {}",
                        String::from_utf8_lossy(&info.stdout)
                    );
                }
            }
        };
        let mut bytes = [0u8; 1024];
        while js.read(&mut bytes).is_ok() {} // discard initial state
        provider
            .inject(InputEvent::GamepadState {
                pad: 15,
                active_mask: 1 << 15,
                buttons: 0x1008,
                left_trigger: 128,
                right_trigger: 0,
                left_x: 1234,
                left_y: 2345,
                right_x: 0,
                right_y: 0,
            })
            .unwrap();
        let count = js.read(&mut bytes).unwrap();
        let events: Vec<_> = bytes[..count]
            .as_chunks::<8>()
            .0
            .iter()
            .map(|chunk| {
                (
                    chunk[6],
                    chunk[7],
                    i16::from_ne_bytes(chunk[4..6].try_into().unwrap()),
                )
            })
            .collect();
        assert!(events.contains(&(1, 0, 1)), "{events:?}");
        assert!(events.contains(&(2, 0, 1234)), "{events:?}");
        assert!(events.contains(&(2, 1, -2345)), "{events:?}");
        assert!(
            events
                .iter()
                .any(|&(kind, axis, value)| kind == 2 && axis == 6 && value > 0),
            "{events:?}"
        );
        provider
            .inject(InputEvent::GamepadState {
                pad: 15,
                active_mask: 0,
                buttons: 0,
                left_trigger: 0,
                right_trigger: 0,
                left_x: 0,
                left_y: 0,
                right_x: 0,
                right_y: 0,
            })
            .unwrap();
        assert_eq!(
            js.read(&mut bytes).unwrap_err().raw_os_error(),
            Some(libc::ENODEV)
        );
        provider.cleanup().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires uinput and read access to the resulting evdev device"]
    fn controller_is_observed_on_evdev_and_removed() {
        use std::io::Read;
        use std::os::unix::fs::OpenOptionsExt;
        use std::time::{Duration, Instant};
        let logger = vibeshine_module_state::diagnostic_logger("moonlight-gamepad-test");
        let mut provider = LinuxInput::open(logger, false).unwrap();
        provider
            .inject(InputEvent::GamepadArrival { pad: 15 })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut event = loop {
            let found = std::fs::read_dir("/sys/class/input")
                .unwrap()
                .flatten()
                .find_map(|entry| {
                    let name = entry.file_name();
                    let name = name.to_str()?;
                    if !name.starts_with("event") {
                        return None;
                    }
                    let device_name =
                        std::fs::read_to_string(entry.path().join("device/name")).ok()?;
                    (device_name.trim() == "Amaterasu Moonlight Gamepad 15")
                        .then(|| format!("/dev/input/{name}"))
                });
            if let Some(path) = found
                && let Ok(node) = std::fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(path)
            {
                break node;
            }
            assert!(
                Instant::now() < deadline,
                "controller did not appear in evdev"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        provider
            .inject(InputEvent::GamepadState {
                pad: 15,
                active_mask: 1 << 15,
                buttons: 0x1008,
                left_trigger: 128,
                right_trigger: 0,
                left_x: 1234,
                left_y: 2345,
                right_x: 0,
                right_y: 0,
            })
            .unwrap();
        let mut bytes = [0u8; 1024];
        let count = event.read(&mut bytes).unwrap();
        let size = std::mem::size_of::<libc::input_event>();
        let time_size = std::mem::size_of::<libc::timeval>();
        let events: Vec<_> = bytes[..count]
            .chunks_exact(size)
            .map(|chunk| {
                (
                    u16::from_ne_bytes(chunk[time_size..time_size + 2].try_into().unwrap()),
                    u16::from_ne_bytes(chunk[time_size + 2..time_size + 4].try_into().unwrap()),
                    i32::from_ne_bytes(chunk[time_size + 4..time_size + 8].try_into().unwrap()),
                )
            })
            .collect();
        assert!(events.contains(&(1, 0x130, 1))); // A
        assert!(events.contains(&(3, 0, 1234)));
        assert!(events.contains(&(3, 1, -2345)));
        assert!(events.contains(&(3, 2, 128)));
        assert!(events.contains(&(3, 16, 1)));
        provider
            .inject(InputEvent::GamepadState {
                pad: 15,
                active_mask: 0,
                buttons: 0,
                left_trigger: 0,
                right_trigger: 0,
                left_x: 0,
                left_y: 0,
                right_x: 0,
                right_y: 0,
            })
            .unwrap();
        assert!(!provider.pads.contains_key(&15));
        provider.cleanup().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires uinput access and creates two temporary virtual devices"]
    fn creates_and_retires_the_real_linux_input_devices() {
        let logger = vibeshine_module_state::diagnostic_logger("moonlight-input-test");
        let mut provider = LinuxInput::open(logger, false).expect("open keyboard and mouse");
        provider.cleanup().expect("release the devices");
    }
}
