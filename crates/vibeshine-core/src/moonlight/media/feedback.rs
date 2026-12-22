use std::collections::VecDeque;

use vibeshine_sdk::logging::Logger;
use vibeshine_sdk::stream::{GAMEPAD_HAPTICS_BYTES, GamepadEffect, GamepadFeedback, MotionSensor};

use super::super::enet::peer::PeerError;
use crate::Error;

#[derive(Default)]
pub(super) struct Feedback {
    reliable: VecDeque<GamepadFeedback>,
    sent: [Vec<(GamepadEffect, u64)>; 16],
    sequence: [u32; 16],
    warned: bool,
}

impl Feedback {
    pub fn deliver(
        &mut self,
        logger: &Logger,
        incoming: Vec<GamepadFeedback>,
        now: u64,
        mut send: impl FnMut(u16, &[u8], bool) -> Result<(), Error>,
    ) {
        let mut pcm = Vec::new();
        for event in incoming {
            let pad = usize::from(event.pad);
            if pad >= self.sequence.len() {
                continue;
            }
            if let GamepadEffect::HapticsPcm(samples) = event.effect {
                let sequence = self.sequence[pad];
                self.sequence[pad] = sequence.wrapping_add(1);
                pcm.push((event.pad, sequence, samples));
                continue;
            }
            if let Some(pending) = self
                .reliable
                .iter_mut()
                .find(|pending| pending.pad == event.pad && similar(&pending.effect, &event.effect))
            {
                merge(&mut pending.effect, event.effect);
            } else if !self.sent[pad]
                .iter()
                .any(|(effect, sent)| effect == &event.effect && now.saturating_sub(*sent) < 1000)
            {
                self.reliable.push_back(event);
            }
        }

        // Keep reliable effects (including stop and trigger reset) ahead of
        // time-sensitive PCM. Retry the latest reliable state under pressure.
        for _ in 0..16 {
            let Some(next) = self.reliable.front() else {
                break;
            };
            let (kind, payload) = encode(next);
            match send(kind, &payload, false) {
                Ok(()) => {
                    let sent = self.reliable.pop_front().unwrap();
                    let cache = &mut self.sent[usize::from(sent.pad)];
                    if let Some((previous, timestamp)) = cache
                        .iter_mut()
                        .find(|(previous, _)| similar(previous, &sent.effect))
                    {
                        merge(previous, sent.effect);
                        *timestamp = now;
                    } else {
                        cache.push((sent.effect, now));
                    }
                }
                Err(error) if transport_busy(&error) => break,
                Err(error) => {
                    self.reliable.pop_front();
                    let _ = logger.log_warning(
                        "Moonlight gamepad feedback was skipped",
                        transport_cause(&error),
                        "Other controller effects and streaming can continue",
                    );
                }
            }
        }

        let mut dropped = false;
        for (pad, sequence, samples) in pcm {
            let payload = encode_pcm(pad, sequence, &samples);
            match send(0x5601, &payload, true) {
                Ok(()) => {}
                Err(_) => dropped = true,
            }
        }
        if dropped && !self.warned {
            let _ = logger.log_warning(
                "DualSense waveform haptics delayed",
                "The Moonlight control channel could not accept a live audio block",
                "The stale block was skipped and the next block can play without added delay",
            );
        }
        self.warned = dropped;
    }
}

fn transport_cause(error: &Error) -> &'static str {
    match error.downcast_ref::<PeerError>() {
        Some(PeerError::InvalidChannel) => "The peer did not negotiate the feedback channel",
        Some(_) => "The control transport rejected the feedback message",
        None => "The encrypted feedback message could not be prepared",
    }
}

fn transport_busy(error: &Error) -> bool {
    error.downcast_ref::<PeerError>() == Some(&PeerError::Busy)
}

fn similar(first: &GamepadEffect, second: &GamepadEffect) -> bool {
    match (first, second) {
        (
            GamepadEffect::MotionRate { sensor: a, .. },
            GamepadEffect::MotionRate { sensor: b, .. },
        ) => a == b,
        _ => std::mem::discriminant(first) == std::mem::discriminant(second),
    }
}

fn merge(previous: &mut GamepadEffect, next: GamepadEffect) {
    match (previous, next) {
        (
            GamepadEffect::AdaptiveTriggers { left, right },
            GamepadEffect::AdaptiveTriggers {
                left: new_left,
                right: new_right,
            },
        ) => {
            *left = new_left.or(*left);
            *right = new_right.or(*right);
        }
        (previous, next) => *previous = next,
    }
}

fn encode(event: &GamepadFeedback) -> (u16, Vec<u8>) {
    let mut payload = Vec::with_capacity(25);
    let id = u16::from(event.pad).to_le_bytes();
    let kind = match &event.effect {
        GamepadEffect::Rumble { low, high } => {
            payload.extend(0x00c0ffeeu32.to_le_bytes());
            payload.extend(id);
            payload.extend(low.to_le_bytes());
            payload.extend(high.to_le_bytes());
            0x010b
        }
        GamepadEffect::AdaptiveTriggers { left, right } => {
            let flags = (u8::from(left.is_some()) << 3) | (u8::from(right.is_some()) << 2);
            let left = left.unwrap_or([0; 11]);
            let right = right.unwrap_or([0; 11]);
            payload.extend(id);
            payload.extend([flags, left[0], right[0]]);
            payload.extend(&left[1..]);
            payload.extend(&right[1..]);
            0x5503
        }
        GamepadEffect::MotionRate { sensor, hz } => {
            payload.extend(id);
            payload.extend(hz.to_le_bytes());
            payload.push(match sensor {
                MotionSensor::Accelerometer => 1,
                MotionSensor::Gyroscope => 2,
            });
            0x5501
        }
        GamepadEffect::Lightbar(rgb) => {
            payload.extend(id);
            payload.extend(rgb);
            0x5502
        }
        GamepadEffect::HapticsPcm(_) => unreachable!("audio uses its own control channel"),
    };
    (kind, payload)
}

fn encode_pcm(pad: u8, sequence: u32, data: &[u8; GAMEPAD_HAPTICS_BYTES]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(12 + data.len());
    payload.extend([1, 1]);
    payload.extend(u16::from(pad).to_le_bytes());
    payload.extend(sequence.to_le_bytes());
    payload.extend(((GAMEPAD_HAPTICS_BYTES / 4) as u16).to_le_bytes());
    payload.extend([0, 0]);
    payload.extend(data);
    payload
}
