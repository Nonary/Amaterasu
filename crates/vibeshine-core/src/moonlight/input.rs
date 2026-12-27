pub(crate) mod direct;
#[cfg(any(target_os = "macos", test))]
pub(super) mod macusbip;
#[cfg(any(windows, test))]
pub(super) mod vhf;
#[cfg(windows)]
pub(super) use vhf::{PlayerOne, PlayerOneRoute};
#[cfg(any(windows, target_os = "macos"))]
pub(super) use vibeshine_input_devices::DesktopInput;

// USB/IP gamepads are connection-scoped. macOS has no retained player-one
// route across PLAY generations.
#[cfg(target_os = "macos")]
#[derive(Clone)]
pub(super) enum PlayerOne {}
#[cfg(target_os = "macos")]
#[derive(Clone)]
pub(super) enum PlayerOneRoute {}
#[cfg(target_os = "macos")]
impl PlayerOneRoute {
    pub(super) fn park(self) -> Option<PlayerOne> {
        match self {}
    }
}
#[cfg(any(windows, test))]
use vibeshine_gamepad_reports::snapshot;
#[cfg(target_os = "linux")]
use vibeshine_input_devices::uinput;
#[cfg(target_os = "linux")]
pub(super) use vibeshine_input_devices::{LinuxInput, PlayerOne, PlayerOneRoute};
#[cfg(test)]
use vibeshine_sdk::stream::{GamepadCapabilities, GamepadFamily, MotionSensor};
use vibeshine_sdk::{logging::Logger, stream::InputEvent};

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
    use vibeshine_input_devices::Packet;
    match vibeshine_input_devices::decode(kind, data) {
        Packet::Event(event) => InputPacket::Event(event),
        Packet::Ignored => InputPacket::Ignored,
        Packet::Unsupported => InputPacket::Unsupported,
        Packet::Invalid => InputPacket::Invalid,
    }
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

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn plain_desktop_absolute_mouse_requires_a_live_grant_and_keeps_digitizers_separate() {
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

    #[cfg(target_os = "macos")]
    #[test]
    fn text_requires_a_keyboard_grant_and_rejects_malformed_packets() {
        use crate::client::access::{Grants, KEYBOARD, MOUSE, VIEW};
        let InputPacket::Event(event @ InputEvent::Text(text)) =
            decode(&packet(0x17, "abc🍎".as_bytes()))
        else {
            panic!("missing committed text support");
        };
        assert_eq!(text.as_str(), "abc🍎");
        assert!(!Grants(VIEW | MOUSE).input(&event));
        assert!(Grants(VIEW | KEYBOARD).input(&event));
        assert!(matches!(
            decode(&packet(0x17, &[0xf0, 0x9f])),
            InputPacket::Invalid
        ));
        assert!(matches!(
            decode(&packet(0x17, &[0; 33])),
            InputPacket::Invalid
        ));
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
}
