//! Vibeshine Virtual HID Framework gamepad protocol v2, from
//! libvirtualgamepad 5a3e4d22, include/libvirtualgamepad/protocol.h.
//! Encode the packed records explicitly, without native padding or pointers.
use super::super::snapshot::Snapshot;
use std::io::{self, ErrorKind};
use vibeshine_sdk::stream::{BatteryStatus, GamepadEffect, MotionSensor, TouchPhase};

pub(super) const XBOX_ONE: u16 = 3;
pub(super) const XBOX_SERIES: u16 = 4;
pub(super) const DUALSHOCK: u16 = 5;
pub(super) const DUALSENSE: u16 = 6;
pub(super) const SWITCH: u16 = 7;
const VERSION: u16 = 2;
const INPUT: u32 = 1;
const FEEDBACK: u32 = 2;
const TOUCH: u32 = 4;
const MOTION: u32 = 8;
const BATTERY: u32 = 16;
const QUERY: u32 = 0x800;
const CREATE: u32 = 0x801;
const DESTROY: u32 = 0x802;
const STATE: u32 = 0x803;
const POLL: u32 = 0x804;
const CONTACT: u32 = 0x805;
const SENSOR: u32 = 0x806;
const POWER: u32 = 0x807;

// Map the Win32 statuses in libvirtualgamepad's public client contract
// explicitly. In particular, an idle feedback poll is not a broken slot.
pub(super) fn driver_error(code: i32) -> io::Error {
    match code {
        259 => ErrorKind::WouldBlock.into(), // ERROR_NO_MORE_ITEMS
        32 | 170 => ErrorKind::ResourceBusy.into(), // ERROR_SHARING_VIOLATION or ERROR_BUSY
        50 => ErrorKind::Unsupported.into(), // ERROR_NOT_SUPPORTED
        87 => ErrorKind::InvalidInput.into(), // ERROR_INVALID_PARAMETER
        _ => io::Error::from_raw_os_error(code),
    }
}

pub(super) trait Port {
    fn exchange(&self, function: u32, request: &[u8], reply: &mut [u8]) -> io::Result<usize>;
}

pub(super) struct Driver {
    port: Box<dyn Port>,
    profiles: u32,
    features: u32,
    pub(super) capacity: u8,
}

fn packet<const N: usize>(id: u8) -> [u8; N] {
    let mut bytes = [0; N];
    bytes[..4].copy_from_slice(&(N as u32).to_le_bytes());
    bytes[4..6].copy_from_slice(&VERSION.to_le_bytes());
    if N >= 12 {
        bytes[8..12].copy_from_slice(&u32::from(id).to_le_bytes());
    }
    bytes
}

fn word(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn dword(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

impl Driver {
    pub(super) fn query(port: Box<dyn Port>) -> io::Result<Self> {
        let mut info = [0; 28];
        if port.exchange(QUERY, &packet::<8>(0), &mut info)? != info.len()
            || info[..8] != packet::<28>(0)[..8]
            || word(&info, 8) > VERSION
            || word(&info, 10) < VERSION
            || dword(&info, 24) != 0
            || !(1..=16).contains(&dword(&info, 20))
        {
            return Err(ErrorKind::InvalidData.into());
        }
        let driver = Self {
            port,
            profiles: dword(&info, 12),
            features: dword(&info, 16),
            capacity: dword(&info, 20) as u8,
        };
        if driver.features & INPUT == 0 || !(XBOX_ONE..=SWITCH).any(|p| driver.supports(p)) {
            return Err(ErrorKind::Unsupported.into());
        }
        Ok(driver)
    }

    pub(super) fn supports(&self, profile: u16) -> bool {
        self.profiles & (1 << (profile - 1)) != 0
    }

    pub(super) fn description(&self) -> String {
        let profiles = [
            (XBOX_ONE, "Xbox One"),
            (XBOX_SERIES, "Xbox Series"),
            (DUALSHOCK, "DualShock 4"),
            (DUALSENSE, "DualSense"),
            (SWITCH, "Switch Pro"),
        ]
        .into_iter()
        .filter_map(|(profile, name)| self.supports(profile).then_some(name))
        .collect::<Vec<_>>()
        .join(", ");
        format!(
            "Compatible controller profiles include {profiles}. The driver supports up to {} controllers.",
            self.capacity
        )
    }

    pub(super) fn feedback_supported(&self) -> bool {
        self.features & FEEDBACK != 0
    }

    pub(super) fn touch_supported(&self) -> bool {
        self.features & TOUCH != 0
    }

    pub(super) fn motion_supported(&self) -> bool {
        self.features & MOTION != 0
    }

    fn submit(&self, op: u32, bytes: &[u8]) -> io::Result<()> {
        if self.port.exchange(op, bytes, &mut [])? != 0 {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    pub(super) fn create(&self, id: u8, profile: u16) -> io::Result<()> {
        let mut bytes = packet::<16>(id);
        bytes[12..14].copy_from_slice(&profile.to_le_bytes());
        self.submit(CREATE, &bytes)
    }

    pub(super) fn destroy(&self, id: u8) -> io::Result<()> {
        self.submit(DESTROY, &packet::<12>(id))
    }

    pub(super) fn state(&self, id: u8, state: Snapshot) -> io::Result<()> {
        let mut bytes = packet::<28>(id);
        // Only standard client buttons, paddles, touch click and misc.
        // Higher bits include producer-owned metadata for other profiles.
        bytes[12..16].copy_from_slice(&(state.buttons & 0x003f_f7ff).to_le_bytes());
        for (chunk, v) in bytes[16..24]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip([state.x, state.y, state.rx, state.ry])
        {
            chunk.copy_from_slice(&v.to_le_bytes());
        }
        bytes[24] = state.lt;
        bytes[25] = state.rt;
        self.submit(STATE, &bytes)
    }

    pub(super) fn touch(
        &self,
        id: u8,
        index: u8,
        phase: TouchPhase,
        x: u16,
        y: u16,
    ) -> io::Result<()> {
        if !self.touch_supported() {
            return Err(ErrorKind::Unsupported.into());
        }
        let mut bytes = packet::<22>(id);
        bytes[12] = index;
        bytes[13] = match phase {
            TouchPhase::Down => 1,
            TouchPhase::Up => 2,
            TouchPhase::Move => 3,
            TouchPhase::CancelAll => 5,
        };
        bytes[14..16].copy_from_slice(&x.to_le_bytes());
        bytes[16..18].copy_from_slice(&y.to_le_bytes());
        if matches!(phase, TouchPhase::Down | TouchPhase::Move) {
            bytes[18..20].fill(0xff);
        }
        self.submit(CONTACT, &bytes)
    }

    pub(super) fn motion(&self, id: u8, sensor: MotionSensor, sample: [i32; 3]) -> io::Result<()> {
        if !self.motion_supported() {
            return Err(ErrorKind::Unsupported.into());
        }
        let mut bytes = packet::<28>(id);
        bytes[12] = match sensor {
            MotionSensor::Accelerometer => 1,
            MotionSensor::Gyroscope => 2,
        };
        for (chunk, axis) in bytes[16..].as_chunks_mut::<4>().0.iter_mut().zip(sample) {
            chunk.copy_from_slice(&axis.to_le_bytes());
        }
        self.submit(SENSOR, &bytes)
    }

    pub(super) fn battery(
        &self,
        id: u8,
        status: BatteryStatus,
        percent: Option<u8>,
    ) -> io::Result<()> {
        if self.features & BATTERY == 0 {
            return Err(ErrorKind::Unsupported.into());
        }
        let mut bytes = packet::<16>(id);
        bytes[12] = percent.unwrap_or(255);
        bytes[13] = match status {
            BatteryStatus::Unknown => 0,
            BatteryStatus::Discharging => 2,
            BatteryStatus::Charging => 3,
            BatteryStatus::Full => 4,
        };
        self.submit(POWER, &bytes)
    }

    pub(super) fn poll(&self, id: u8, mut send: impl FnMut(GamepadEffect)) -> io::Result<()> {
        if !self.feedback_supported() {
            return Ok(());
        }
        let mut bytes = [0; 48];
        let size = match self.port.exchange(POLL, &packet::<12>(id), &mut bytes) {
            Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(()),
            result => result?,
        };
        if size != bytes.len() || bytes[..12] != packet::<48>(id)[..12] {
            return Err(ErrorKind::InvalidData.into());
        }
        use GamepadEffect::{AdaptiveTriggers, Lightbar, Rumble};
        let data = &bytes[16..];
        let rumble = Rumble {
            low: word(data, 0),
            high: word(data, 2),
        };
        match (word(&bytes, 12), word(&bytes, 14)) {
            (0, 0) => (),
            (1, 8) => {
                send(rumble);
                send(Lightbar(data[4..7].try_into().unwrap()));
            }
            (3 | 4, 8) => send(rumble),
            (5, 32) => {
                send(rumble);
                if data[7] & 1 != 0 {
                    send(Lightbar(data[4..7].try_into().unwrap()));
                }
                if data[7] & 2 != 0 {
                    send(AdaptiveTriggers {
                        left: Some(data[10..21].try_into().unwrap()),
                        right: Some(data[21..32].try_into().unwrap()),
                    });
                }
            }
            _ => return Err(ErrorKind::InvalidData.into()),
        }
        Ok(())
    }
}
