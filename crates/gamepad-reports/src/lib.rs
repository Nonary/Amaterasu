//! Transport-independent Moonlight controller state and wired DualSense reports.
pub mod dualsense_usb;
pub mod snapshot;
pub mod vhf;

use snapshot::Snapshot;
use vibeshine_sdk::stream::{
    BatteryStatus, GamepadCapabilities, GamepadEffect, MotionSensor, TouchPhase,
};

pub struct Report {
    report: [u8; 64],
    contacts: [Option<u32>; 2],
    next_touch_id: u8,
}

impl Default for Report {
    fn default() -> Self {
        let mut report = [0; 64];
        report[0] = 1;
        report[1..5].fill(128);
        report[8] = 8;
        report[22..24].copy_from_slice(&8192i16.to_le_bytes());
        report[33] = 0x80;
        report[37] = 0x80;
        report[53] = 0x2a;
        report[54] = 0x0c;
        Self {
            report,
            contacts: [None; 2],
            next_touch_id: 0,
        }
    }
}

impl Report {
    pub fn bytes(&self) -> &[u8; 64] {
        &self.report
    }

    pub fn advance(&mut self, elapsed: std::time::Duration) -> &[u8; 64] {
        self.report[7] = self.report[7].wrapping_add(1);
        let timestamp = (elapsed.as_nanos() / 333) as u32;
        self.report[28..32].copy_from_slice(&timestamp.to_le_bytes());
        &self.report
    }

    pub fn state(&mut self, state: Snapshot) {
        self.report[1] = stick(i32::from(state.x));
        self.report[2] = stick(-i32::from(state.y));
        self.report[3] = stick(i32::from(state.rx));
        self.report[4] = stick(-i32::from(state.ry));
        self.report[5] = state.lt;
        self.report[6] = state.rt;
        let (x, y) = state.hat();
        self.report[8] = match (x, y) {
            (0, -1) => 0,
            (1, -1) => 1,
            (1, 0) => 2,
            (1, 1) => 3,
            (0, 1) => 4,
            (-1, 1) => 5,
            (-1, 0) => 6,
            (-1, -1) => 7,
            _ => 8,
        };
        self.report[9] = u8::from(state.lt != 0) << 2 | u8::from(state.rt != 0) << 3;
        self.report[10] = 0;
        for (mask, index, flag) in [
            (0x4000, 8, 0x10),
            (0x1000, 8, 0x20),
            (0x2000, 8, 0x40),
            (0x8000, 8, 0x80),
            (0x100, 9, 1),
            (0x200, 9, 2),
            (0x20, 9, 0x10),
            (0x10, 9, 0x20),
            (0x40, 9, 0x40),
            (0x80, 9, 0x80),
            (0x400, 10, 1),
            (0x100000, 10, 2),
            (0x200000, 10, 4),
        ] {
            if state.buttons & mask != 0 {
                self.report[index] |= flag;
            }
        }
    }

    pub fn touch(&mut self, contact: u32, phase: TouchPhase, x: u16, y: u16) -> bool {
        let existing = self
            .contacts
            .iter()
            .position(|&entry| entry == Some(contact));
        match phase {
            TouchPhase::CancelAll => {
                self.contacts = [None; 2];
                self.report[33] |= 0x80;
                self.report[37] |= 0x80;
            }
            TouchPhase::Up => {
                if let Some(index) = existing {
                    self.contacts[index] = None;
                    self.report[33 + 4 * index] |= 0x80;
                }
            }
            TouchPhase::Down | TouchPhase::Move => {
                let index = existing.or_else(|| {
                    if phase == TouchPhase::Down {
                        self.contacts.iter().position(Option::is_none)
                    } else {
                        None
                    }
                });
                let Some(index) = index else { return false };
                let offset = 33 + 4 * index;
                if existing.is_none() {
                    self.contacts[index] = Some(contact);
                    self.report[offset] = self.next_touch_id;
                    self.next_touch_id = (self.next_touch_id + 1) & 0x7f;
                }
                let x = u32::from(x) * 1919 / 65535;
                let y = u32::from(y) * 1079 / 65535;
                self.report[offset + 1] = x as u8;
                self.report[offset + 2] = ((x >> 8) | (y << 4)) as u8;
                self.report[offset + 3] = (y >> 4) as u8;
            }
        }
        true
    }

    pub fn motion(&mut self, sensor: MotionSensor, sample: [i32; 3]) {
        let (offset, scale) = match sensor {
            MotionSensor::Accelerometer => (22, 8192.0 / 9806.65),
            MotionSensor::Gyroscope => (16, 16.0 / 1000.0),
        };
        for (field, sample) in self.report[offset..offset + 6]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(sample)
        {
            let raw = (f64::from(sample) * scale).round() as i16;
            field.copy_from_slice(&raw.to_le_bytes());
        }
    }

    pub fn battery(&mut self, status: BatteryStatus, percent: Option<u8>) -> bool {
        let state = match status {
            BatteryStatus::Unknown => return false,
            BatteryStatus::Discharging => 0,
            BatteryStatus::Charging => 1,
            BatteryStatus::Full => 2,
        };
        let charge = percent.unwrap_or(100).min(100) / 10;
        self.report[53] = (state << 4) | charge;
        true
    }
}
pub fn output(report: &[u8], caps: GamepadCapabilities, out: &mut Vec<GamepadEffect>) {
    if report.len() < 48 || report[0] != 2 {
        return;
    }
    let flags = report[1];
    if caps.rumble && (flags & 1 != 0 || report[39] & 4 != 0) {
        out.push(GamepadEffect::Rumble {
            low: u16::from(report[4]) * 257,
            high: u16::from(report[3]) * 257,
        });
    } else if caps.rumble && flags == 0 && report[2] == 0 && report[39] == 0 {
        out.push(GamepadEffect::Rumble { low: 0, high: 0 });
    }
    if flags & 0x0c != 0 {
        out.push(GamepadEffect::AdaptiveTriggers {
            left: (flags & 8 != 0).then(|| report[22..33].try_into().unwrap()),
            right: (flags & 4 != 0).then(|| report[11..22].try_into().unwrap()),
        });
    }
    if caps.rgb && report[2] & 4 != 0 {
        out.push(GamepadEffect::Lightbar(report[45..48].try_into().unwrap()));
    }
}

fn stick(sample: i32) -> u8 {
    ((sample.clamp(-32768, 32767) + 32768) >> 8) as u8
}
