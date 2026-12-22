//! Linux type-B multitouch, tablet and absolute mouse devices. Device nodes
//! are created only on the first permitted event for that class.
use super::super::uinput::Device;
use crate::client::pointer::{CONTACTS, Contact, Output, Phase, Tool};
use std::io;
use vibeshine_sdk::logging::Logger;

const TOUCH: u16 = 0x14a;
const PEN: u16 = 0x140;
const ERASER: u16 = 0x141;
const STYLUS: [u16; 3] = [0x14b, 0x14c, 0x149];
const X: u16 = 0;
const Y: u16 = 1;
const PRESSURE: u16 = 0x18;
const DISTANCE: u16 = 0x19;
const TILT_X: u16 = 0x1a;
const TILT_Y: u16 = 0x1b;
const SLOT: u16 = 0x2f;
const MAJOR: u16 = 0x30;
const MINOR: u16 = 0x31;
const ORIENTATION: u16 = 0x34;
const MT_X: u16 = 0x35;
const MT_Y: u16 = 0x36;
const TRACKING: u16 = 0x39;
const MT_PRESSURE: u16 = 0x3a;
const MT_DISTANCE: u16 = 0x3b;
const MAX: i32 = u16::MAX as i32;

pub(super) fn available() -> bool {
    use std::os::unix::fs::FileTypeExt;
    std::fs::symlink_metadata("/dev/uinput").is_ok_and(|m| m.file_type().is_char_device())
}

pub(super) struct Desktop {
    mouse: Option<Device>,
    screen: Option<Device>,
    tablet: Option<Device>,
    tracking: [Option<u16>; CONTACTS],
    next: u16,
    logger: Logger,
}

impl Desktop {
    pub(super) fn new(logger: Logger) -> Self {
        Self {
            mouse: None,
            screen: None,
            tablet: None,
            tracking: [None; CONTACTS],
            next: 1,
            logger,
        }
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        for device in [&mut self.mouse, &mut self.screen, &mut self.tablet]
            .into_iter()
            .flatten()
        {
            if device.destroy().is_err() {
                let _ = self.logger.log_warning(
                    "Client pointer cleanup incomplete",
                    "The kernel did not confirm removal of a virtual input device",
                    "The host closes its device descriptor and continues cleanup",
                );
            }
        }
    }
}

fn device<'a>(
    slot: &'a mut Option<Device>,
    name: &str,
    keys: &[u16],
    axes: &[(u16, i32, i32)],
    direct: bool,
) -> io::Result<&'a mut Device> {
    if slot.is_none() {
        *slot = Some(Device::digitizer(name, keys, axes, direct)?);
    }
    Ok(slot.as_mut().expect("initialized pointer device"))
}

fn coordinates(device: &mut Device, x: u16, y: u16) -> io::Result<()> {
    device.absolute(X, i32::from(x))?;
    device.absolute(Y, i32::from(y))
}

impl Output for Desktop {
    fn position(&mut self, x: u16, y: u16) -> io::Result<()> {
        let mouse = device(
            &mut self.mouse,
            "Amaterasu Absolute Mouse",
            &[0x110, 0x111, 0x112],
            &[(X, 0, MAX), (Y, 0, MAX)],
            false,
        )?;
        coordinates(mouse, x, y)?;
        mouse.sync()
    }

    fn frame(
        &mut self,
        contacts: &[Option<Contact>],
        changed: usize,
        phase: Phase,
    ) -> io::Result<()> {
        let c = contacts[changed].expect("changed contact");
        let sample = c.sample;
        let touching = c.touching && !phase.ends();
        let pressure = if !touching {
            0
        } else if sample.pressure == 0 {
            MAX / 2
        } else {
            i32::from(sample.pressure)
        };
        let distance = if touching || phase.ends() {
            0
        } else {
            i32::from(sample.pressure.max(1))
        };
        match c.tool {
            Tool::Touch(_) => {
                let screen = device(
                    &mut self.screen,
                    "Amaterasu Touchscreen",
                    &[TOUCH],
                    &[
                        (X, 0, MAX),
                        (Y, 0, MAX),
                        (SLOT, 0, CONTACTS as i32 - 1),
                        (TRACKING, 0, MAX),
                        (MT_X, 0, MAX),
                        (MT_Y, 0, MAX),
                        (MT_PRESSURE, 0, MAX),
                        (MT_DISTANCE, 0, MAX),
                        (MAJOR, 0, MAX),
                        (MINOR, 0, MAX),
                        (ORIENTATION, -90, 90),
                    ],
                    true,
                )?;
                let primary = contacts
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != changed || !phase.ends())
                    .find_map(|(_, c)| c.filter(|c| c.touching));
                // Linux requires BTN_TOUCH to be the first event of a frame.
                screen.key(TOUCH, primary.is_some())?;
                screen.absolute(SLOT, changed as i32)?;
                if phase.ends() {
                    screen.absolute(TRACKING, -1)?;
                } else {
                    if self.tracking[changed].is_none() {
                        while self.tracking.contains(&Some(self.next)) {
                            self.next = self.next.wrapping_add(1);
                        }
                        screen.absolute(TRACKING, i32::from(self.next))?;
                    }
                    screen.absolute(MT_X, i32::from(sample.x))?;
                    screen.absolute(MT_Y, i32::from(sample.y))?;
                    screen.absolute(MT_PRESSURE, pressure)?;
                    screen.absolute(MT_DISTANCE, distance)?;
                    screen.absolute(MAJOR, i32::from(sample.major))?;
                    screen.absolute(MINOR, i32::from(sample.minor))?;
                    let orientation = (i32::from(sample.rotation.unwrap_or(0)) + 90) % 180 - 90;
                    screen.absolute(ORIENTATION, orientation)?;
                }
                if let Some(primary) = primary {
                    coordinates(screen, primary.sample.x, primary.sample.y)?;
                }
                screen.sync()?;
                if phase.ends() {
                    self.tracking[changed] = None;
                } else if self.tracking[changed].is_none() {
                    self.tracking[changed] = Some(self.next);
                    self.next = self.next.wrapping_add(1);
                }
                Ok(())
            }
            Tool::Pen { eraser, buttons } => {
                let tablet = device(
                    &mut self.tablet,
                    "Amaterasu Pen",
                    &[TOUCH, PEN, ERASER, STYLUS[0], STYLUS[1], STYLUS[2]],
                    &[
                        (X, 0, MAX),
                        (Y, 0, MAX),
                        (PRESSURE, 0, MAX),
                        (DISTANCE, 0, MAX),
                        (TILT_X, -90, 90),
                        (TILT_Y, -90, 90),
                    ],
                    true,
                )?;
                tablet.key(TOUCH, touching)?;
                tablet.key(PEN, !phase.ends() && !eraser)?;
                tablet.key(ERASER, !phase.ends() && eraser)?;
                for (index, key) in STYLUS.into_iter().enumerate() {
                    tablet.key(key, !phase.ends() && buttons & (1 << index) != 0)?;
                }
                coordinates(tablet, sample.x, sample.y)?;
                tablet.absolute(PRESSURE, pressure)?;
                tablet.absolute(DISTANCE, distance)?;
                let [x, y] = sample.tilt_axes().unwrap_or([0, 0]);
                tablet.absolute(TILT_X, x)?;
                tablet.absolute(TILT_Y, y)?;
                tablet.sync()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::pointer::{self, Contacts, Event, Sample};
    use std::io::Read;
    use std::os::{fd::OwnedFd, unix::net::UnixStream};

    // Inspect the same native event bytes uinput would receive without
    // creating any input devices on the desktop running the tests.
    fn events(mut stream: UnixStream) -> Vec<(u16, u16, i32)> {
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).unwrap();
        let size = size_of::<libc::input_event>();
        assert_eq!(bytes.len() % size, 0);
        bytes
            .chunks_exact(size)
            .map(|b| {
                let b = &b[size - 8..];
                (
                    u16::from_ne_bytes([b[0], b[1]]),
                    u16::from_ne_bytes([b[2], b[3]]),
                    i32::from_ne_bytes(b[4..].try_into().unwrap()),
                )
            })
            .collect()
    }

    #[test]
    fn apollo_pointers_emit_independent_slots_and_release_every_device() {
        let mut files = Vec::new();
        let mut pair = || {
            let (a, b) = UnixStream::pair().unwrap();
            files.push(Ok(std::fs::File::from(OwnedFd::from(a))));
            b
        };
        let (touch, pen, mouse) = (pair(), pair(), pair());
        let _fixture = Device::fixture(files);
        let logger = Logger::with_diagnostics(|_| Err(io::Error::other("dropped")));
        let mut output = Desktop::new(logger.clone());
        let mut contacts = Contacts::default();
        let mut send = |event| {
            let reply = contacts.deliver(&mut output, event, &logger);
            assert!(reply.result.is_ok());
            assert!(reply.decision.check_result(true).is_ok());
        };
        let sample = Sample {
            x: 1200,
            y: 900,
            pressure: 30000,
            rotation: Some(90),
            tilt: Some(45),
            ..Default::default()
        };
        for (id, phase) in [
            (77, Phase::Down),
            (80, Phase::Down),
            (77, Phase::Up),
            (0, Phase::CancelAll),
        ] {
            send(Event::Contact {
                tool: Tool::Touch(id),
                phase,
                sample,
            });
        }
        for (buttons, phase) in [(0, Phase::Down), (1, Phase::Buttons), (0, Phase::Cancel)] {
            send(Event::Contact {
                tool: Tool::Pen {
                    eraser: true,
                    buttons,
                },
                phase,
                sample,
            });
        }
        send(pointer::decode(pointer::ABSOLUTE, &[0, 99, 0, 49, 0, 0, 0, 99, 0, 49]).unwrap());
        drop(output);
        let touch = events(touch);
        let values = |ev: &[(u16, u16, i32)], kind, code| {
            ev.iter()
                .filter_map(|&(t, k, v)| (t == kind && k == code).then_some(v))
                .collect::<Vec<_>>()
        };
        assert_eq!(values(&touch, 1, TOUCH), [1, 1, 1, 0]);
        assert_eq!(values(&touch, 3, SLOT), [0, 1, 0, 1]);
        assert_eq!(values(&touch, 3, TRACKING), [1, 2, -1, -1]);
        assert_eq!(values(&touch, 3, MT_PRESSURE), [30000, 30000]);
        let pen = events(pen);
        assert_eq!(values(&pen, 1, ERASER), [1, 1, 0]);
        assert_eq!(values(&pen, 1, STYLUS[0]), [0, 1, 0]);
        assert_eq!(values(&pen, 3, TILT_X), [-45, -45, -45]);
        assert_eq!(values(&pen, 3, X), [1200, 1200, 1200]);
        assert_eq!(events(mouse), [(3, X, 65535), (3, Y, 65535), (0, 0, 0)]);
    }
}
