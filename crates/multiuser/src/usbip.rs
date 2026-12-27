//! USB/IP 1.1.1, one import per connection. HID only: a gamepad must
//! never cause Windows to change another user's default audio endpoint.
use super::{Cancellation, Fault, Link, Phase, Report, output};
use std::{
    io,
    time::{Duration, Instant},
};
use vibeshine_gamepad_reports::dualsense_usb as ds5;
use vibeshine_sdk::{network::TcpConnection, stream::GamepadEffect};

const DEVICE: &[u8] = &[
    18, 1, 0, 2, 0, 0, 0, 64, 0x4c, 5, 0xe6, 12, 0, 1, 1, 2, 3, 1,
];
const CONFIG: &[u8] = &[
    9,
    2,
    41,
    0,
    1,
    1,
    0,
    0x80,
    250,
    9,
    4,
    0,
    0,
    2,
    3,
    0,
    0,
    0,
    9,
    0x21,
    0x11,
    1,
    0,
    1,
    0x22,
    ds5::DESCRIPTOR.len() as u8,
    (ds5::DESCRIPTOR.len() >> 8) as u8,
    7,
    5,
    0x84,
    3,
    64,
    0,
    6,
    7,
    5,
    3,
    3,
    64,
    0,
    6,
];

pub(super) struct Identity {
    pub session: u32,
    pub bus: String,
    pub serial: String,
    pub address: [u8; 6],
}

impl Identity {
    pub fn new(session: u32, nonce: u64) -> Result<Self, Fault> {
        if session == 0 || session == u32::MAX {
            return Err("No interactive Windows session owns the host".into());
        }
        let mut address: [u8; 6] = nonce.to_le_bytes()[..6].try_into().unwrap();
        address[5] = (address[5] & 0xfc) | 2;
        Ok(Self {
            session,
            bus: format!("1-{nonce:016X}"),
            serial: format!("MU{:013X}", nonce >> 12),
            address,
        })
    }

    fn import(&self, bytes: &[u8]) -> Result<[u8; 320], Fault> {
        let mut expected = [0; 40];
        expected[..4].copy_from_slice(&[1, 17, 0x80, 3]);
        expected[8..8 + self.bus.len()].copy_from_slice(self.bus.as_bytes());
        if bytes != expected {
            return Err("The USB/IP import did not match this attachment".into());
        }
        let mut reply = [0; 320];
        reply[..4].copy_from_slice(&[1, 17, 0, 3]);
        reply[8..8 + self.serial.len()].copy_from_slice(self.serial.as_bytes());
        reply[264..264 + self.bus.len()].copy_from_slice(self.bus.as_bytes());
        // Bus 1, device 1 on a private connection. High-speed, one HID interface.
        reply[296..].copy_from_slice(&[
            0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 3, 5, 0x4c, 12, 0xe6, 1, 0, 0, 0, 0, 1, 1, 1,
        ]);
        Ok(reply)
    }
}

/// Evidence from the particular VHCI controller, port and HID child. None
/// means Windows is still enumerating a neutral device.
pub(super) trait Import {
    fn ownership(&mut self) -> Result<Option<(u32, u32)>, Fault>;
}

struct Endpoint<'a> {
    link: &'a Link,
    id: &'a Identity,
    start: Instant,
    next_input: Instant,
    ready: bool,
}

impl Endpoint<'_> {
    fn read(
        &mut self,
        stream: &mut dyn TcpConnection,
        mut bytes: &mut [u8],
        cancel: &Cancellation,
        device: &mut impl Import,
    ) -> Result<(), Fault> {
        while !bytes.is_empty() {
            if self.link.stopped(cancel) {
                return Err("The USB controller retired".into());
            }
            if !self.ready && self.start.elapsed() > Duration::from_secs(10) {
                return Err("USB/IP enumeration did not complete in time".into());
            }
            match stream.read(bytes) {
                Ok(0) => return Err("The USB/IP driver closed the connection".into()),
                Ok(n) => bytes = &mut bytes[n..],
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    // A suspended poller can stop sending URBs entirely.
                    // Retire a live import if its session disappears while idle.
                    if self.ready {
                        self.verify(device)?;
                    }
                }
                Err(_) => return Err("The USB/IP request could not be read".into()),
            }
        }
        Ok(())
    }

    fn verify(&mut self, device: &mut impl Import) -> Result<(), Fault> {
        let owner = self.id.session;
        match device.ownership()? {
            Some((usb, hid)) if usb == owner && hid == owner => {
                if !self.ready {
                    self.link.state.lock().unwrap().phase = Phase::Live;
                    self.ready = true;
                }
                Ok(())
            }
            None if !self.ready && self.start.elapsed() < Duration::from_secs(10) => Ok(()),
            _ => Err(
                "The USB/IP device and HID collection do not both belong to this Windows session"
                    .into(),
            ),
        }
    }

    fn input(&self) -> Vec<u8> {
        if !self.ready {
            return Report::default().bytes().to_vec();
        }
        self.link
            .state
            .lock()
            .unwrap()
            .report
            .advance(self.start.elapsed())
            .to_vec()
    }

    fn feedback(&self, data: &[u8]) {
        if !self.ready {
            return;
        }
        let mut state = self.link.state.lock().unwrap();
        let mut effects = Vec::new();
        output(data, state.caps, &mut effects);
        // Keep the latest output of each kind even if the client stalls.
        for effect in effects {
            let Some(previous) = state
                .feedback
                .iter_mut()
                .find(|v| std::mem::discriminant(*v) == std::mem::discriminant(&effect))
            else {
                state.feedback.push(effect);
                continue;
            };
            if let (
                GamepadEffect::AdaptiveTriggers { left, right },
                GamepadEffect::AdaptiveTriggers { left: l, right: r },
            ) = (&mut *previous, &effect)
            {
                *left = l.or(*left);
                *right = r.or(*right);
            } else {
                *previous = effect;
            }
        }
    }

    fn control(
        &self,
        setup: &[u8],
        incoming: bool,
        capacity: usize,
        data: &[u8],
    ) -> Option<Vec<u8>> {
        let value = u16::from_le_bytes([setup[2], setup[3]]);
        let index = u16::from_le_bytes([setup[4], setup[5]]);
        let len = u16::from_le_bytes([setup[6], setup[7]]) as usize;
        if incoming != (setup[0] & 0x80 != 0) || len > capacity {
            return None;
        }
        let mut result = match (setup[0], setup[1], value) {
            (0x80, 6, 0x100) => DEVICE.to_vec(),
            (0x80, 6, 0x200) => CONFIG.to_vec(),
            (0x80, 6, 0x300) => vec![4, 3, 9, 4],
            (0x80, 6, 0x301..=0x303) => {
                let s = match value {
                    0x301 => "Sony Interactive Entertainment",
                    0x302 => "DualSense Wireless Controller",
                    _ => &self.id.serial,
                };
                let mut descriptor = vec![(2 + 2 * s.len()) as u8, 3];
                descriptor.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
                descriptor
            }
            (0x80, 6, 0x600) => vec![10, 6, 0, 2, 0, 0, 0, 64, 1, 0],
            (0x80, 6, 0x700) => {
                let mut other = CONFIG.to_vec();
                other[1] = 7;
                other[33] = 4;
                other[40] = 4;
                other
            }
            (0x81, 6, 0x2100) if index == 0 => CONFIG[18..27].to_vec(),
            (0x81, 6, 0x2200) if index == 0 => ds5::DESCRIPTOR.to_vec(),
            (0x80..=0x82, 0, _) => vec![0, 0],
            (0x80, 8, _) | (0xa1, 3, _) => vec![1],
            (0x81, 10, _) | (0xa1, 2, _) => vec![0],
            (0, 5 | 9, _) | (1, 11, 0) | (2, 1 | 3, _) | (0x23, 3, 4) | (0x21, 10 | 11, _) => {
                vec![]
            }
            (0xa1, 1, 0x101) => self.input(),
            (0xa1, 1, 0x385) => vec![0x85, 0, 0],
            (0xa1, 1, 0x300..=0x3ff) => {
                let mut feature = [0; 64];
                let n = ds5::get_feature(value as u8, self.id.address, &mut feature);
                if n == 0 {
                    return None;
                }
                feature[..n].to_vec()
            }
            (0x21, 9, 0x202) if data.len() == 47 => {
                let mut report = [2; 48];
                report[1..].copy_from_slice(data);
                self.feedback(&report);
                vec![]
            }
            (0x21, 9, 0x202) if (48..=64).contains(&data.len()) && data[0] == 2 => {
                self.feedback(data);
                vec![]
            }
            (0x21, 9, 0x308) if ds5::accepts_sensor_command(data) => vec![],
            _ => return None,
        };
        result.truncate(len);
        Some(result)
    }

    fn request(&mut self, header: &[u8], data: &[u8]) -> Vec<u8> {
        let mut back = vec![0; 48];
        back[4..8].copy_from_slice(&header[4..8]);
        if word(header, 0) == 2 {
            // This endpoint completes requests in order. No deferred URBs.
            back[3] = 4;
            return back;
        }
        let incoming = word(header, 12) == 1;
        let size = word(header, 24) as usize;
        let payload = match (word(header, 16), incoming) {
            (0, _) => self.control(&header[40..], incoming, size, data),
            (3, false) if size <= 64 => {
                self.feedback(data);
                Some(vec![])
            }
            (4, true) => {
                self.next_input = Instant::now() + Duration::from_millis(4);
                let mut bytes = self.input();
                bytes.truncate(size);
                Some(bytes)
            }
            _ => None,
        };
        back[3] = 3;
        back[32..36].fill(255);
        if let Some(payload) = payload {
            let actual = if incoming { payload.len() } else { size };
            back[24..28].copy_from_slice(&(actual as u32).to_be_bytes());
            back.extend_from_slice(&payload);
        } else {
            back[20..24].copy_from_slice(&(-32i32).to_be_bytes()); // USB stall
        }
        back
    }
}

fn word(header: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(header[offset..offset + 4].try_into().unwrap())
}

pub(super) fn serve(
    stream: &mut dyn TcpConnection,
    id: &Identity,
    link: &Link,
    cancel: &Cancellation,
    device: &mut impl Import,
) -> Result<(), Fault> {
    let start = Instant::now();
    let mut endpoint = Endpoint {
        link,
        id,
        start,
        next_input: start,
        ready: false,
    };
    let mut hello = [0; 40];
    endpoint.read(stream, &mut hello, cancel, device)?;
    stream
        .write_all(&id.import(&hello)?)
        .map_err(|_| "The USB/IP import reply failed")?;
    while !link.stopped(cancel) {
        let mut header = [0; 48];
        endpoint.read(stream, &mut header, cancel, device)?;
        let mut data = [0; 4096];
        let len = if word(&header, 0) == 1 {
            let length = word(&header, 24) as usize;
            if word(&header, 8) != 0x10001
                || word(&header, 12) > 1
                || length > data.len()
                || !matches!(word(&header, 32), 0 | u32::MAX)
            {
                return Err("The USB/IP driver requested an invalid HID transfer".into());
            }
            if word(&header, 12) == 0 { length } else { 0 }
        } else if word(&header, 0) == 2 {
            0
        } else {
            return Err("The USB/IP command was not recognized".into());
        };
        endpoint.read(stream, &mut data[..len], cancel, device)?;
        if word(&header, 0) == 1
            && word(&header, 16) == 4
            && let Some(wait) = endpoint.next_input.checked_duration_since(Instant::now())
        {
            std::thread::sleep(wait);
        }
        endpoint.verify(device)?;
        if link.stopped(cancel) {
            break;
        }
        let result = endpoint.request(&header, &data[..len]);
        if link.stopped(cancel) {
            break;
        }
        stream
            .write_all(&result)
            .map_err(|_| "The USB/IP driver stopped accepting HID replies")?;
    }
    Ok(())
}
