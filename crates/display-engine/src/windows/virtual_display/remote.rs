//! Protocol 3.10. A terminal driver owns one sign-in monitor. A stream
//! changes its settings under a reversible reservation, never its lifetime.
use super::{Failure, Mode};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemoteLayout {
    /// None keeps the current driver setting.
    pub scale: Option<u32>,
    pub quarter_turns: Option<u32>,
    pub preserve_hdr: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Panel {
    pub id: u64,
    pub product: u16,
    pub connector: u32,
    pub container: [u8; 16],
    pub serial: u32,
    pub hdr_supported: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Settings {
    pub mode: Mode,
    pub scale: u32,
    pub turns: u32,
    pub hdr: bool,
    pub white: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct State {
    pub panel: Panel,
    pub settings: Settings,
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

impl State {
    pub fn decode(reply: &[u8; 1696]) -> Result<Self, Failure> {
        // The regular driver namespace and byte count are verified by Driver.
        // Reject a temporary display belonging to another lease, even if sole.
        if word(reply, 16) != 1
            || word(reply, 20) != 0
            || word(reply, 24) != 1
            || word(reply, 32) != 1
            || reply[40..48] != [0; 8]
        {
            return Err(Failure::Source);
        }
        let flags = word(reply, 36);
        let panel = Panel {
            id: u64::from_le_bytes(reply[48..56].try_into().unwrap()),
            container: reply[56..72].try_into().unwrap(),
            connector: word(reply, 72),
            product: word(reply, 76).try_into().map_err(|_| Failure::Protocol)?,
            serial: word(reply, 80),
            hdr_supported: flags & 1 != 0,
        };
        let settings = Settings {
            mode: Mode {
                width: word(reply, 84),
                height: word(reply, 88),
                refresh_millihz: word(reply, 100),
            },
            scale: match (flags >> 8) & 511 {
                0 => 100,
                n => n,
            },
            turns: (flags >> 17) & 3,
            hdr: flags & 4 != 0,
            white: match (flags >> 19) & 511 {
                0 => 80,
                n => n,
            },
        };
        if panel.id == 0
            || panel.product == 0
            || panel.container == [0; 16]
            || !settings.valid()
            || settings.hdr && !panel.hdr_supported
        {
            return Err(Failure::Protocol);
        }
        Ok(Self { panel, settings })
    }
}

impl Settings {
    pub fn valid(self) -> bool {
        (320..=7680).contains(&self.mode.width)
            && (200..=4320).contains(&self.mode.height)
            && self.mode.refresh_millihz != 0
            && (100..=500).contains(&self.scale)
            && self.turns < 4
            && (80..=480).contains(&self.white)
    }

    pub fn requested(self, desktop: Mode, layout: RemoteLayout) -> Result<Self, Failure> {
        let mut next = Self {
            mode: desktop,
            scale: layout.scale.unwrap_or(self.scale),
            turns: layout.quarter_turns.unwrap_or(self.turns),
            ..self
        };
        if !next.turns.is_multiple_of(2) {
            std::mem::swap(&mut next.mode.width, &mut next.mode.height);
        }
        next.valid().then_some(next).ok_or(Failure::Mode)
    }

    pub fn desktop(mut self) -> Mode {
        if !self.turns.is_multiple_of(2) {
            std::mem::swap(&mut self.mode.width, &mut self.mode.height);
        }
        self.mode
    }

    pub fn layout(self) -> u32 {
        (self.scale << 8) | (self.turns << 17)
    }
}

pub(super) trait Control {
    fn read(&self) -> Result<State, Failure>;
    fn mode(&self, panel: Panel, value: Settings) -> Result<(), Failure>;
    fn color(&self, panel: Panel, value: Settings) -> Result<(), Failure>;
}

/// One pipe owns the mutation and the rollback. Re-read after each command,
/// including an unsuccessful one. Never overwrite a foreign change or a
/// replacement endpoint. Closing the client also triggers restoration.
pub(super) struct Transaction<'a, C: Control> {
    device: &'a C,
    baseline: State,
    expected: State,
}

impl<'a, C: Control> Transaction<'a, C> {
    pub fn begin(device: &'a C, panel: Panel) -> Result<Self, Failure> {
        let baseline = device.read()?;
        if baseline.panel != panel {
            return Err(Failure::Source);
        }
        Ok(Self {
            device,
            baseline,
            expected: baseline,
        })
    }

    pub fn current(&self) -> Result<State, Failure> {
        let actual = self.device.read()?;
        (actual == self.expected)
            .then_some(actual)
            .ok_or(Failure::Lease)
    }

    pub fn apply(&mut self, desired: Settings) -> Result<(), Failure> {
        let State { panel, settings } = self.current()?;
        if !desired.valid() || desired.hdr && !panel.hdr_supported {
            return Err(Failure::Mode);
        }
        if settings == desired {
            return Ok(());
        }
        let color = desired.hdr != settings.hdr || desired.white != settings.white;
        let geometry = desired.mode != settings.mode || desired.layout() != settings.layout();
        if color && geometry {
            return Err(Failure::Protocol);
        }
        let result = if color {
            self.device.color(panel, desired)
        } else {
            self.device.mode(panel, desired)
        };
        // Keep the intended state across a lost acknowledgement so cleanup
        // can reconcile a committed write against the same open driver file.
        self.expected.settings = desired;
        let actual = self.device.read()?;
        if actual == (State { panel, settings }) {
            self.expected = actual;
        }
        if actual.panel != panel || actual.settings != desired {
            return Err(Failure::Mode);
        }
        result
    }

    pub fn restore(&mut self) -> Result<(), Failure> {
        let original = self.baseline.settings;
        if self.device.read()? == self.baseline {
            self.expected = self.baseline;
            return Ok(());
        }
        let current = self.current()?.settings;
        let color = self.apply(Settings {
            hdr: original.hdr,
            white: original.white,
            ..current
        });
        // Attempt the independent mode restore even when color was refused.
        let geometry = self.apply(Settings {
            hdr: self.expected.settings.hdr,
            white: self.expected.settings.white,
            ..original
        });
        if self.device.read()? == self.baseline {
            return Ok(());
        }
        color.and(geometry).and(Err(Failure::Release))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn boot() -> [u8; 1696] {
        let mut reply = [0; 1696];
        for (offset, value) in [
            (16, 1u32),
            (24, 1),
            (32, 1),
            (36, 3),
            (48, 77),
            (56, 81),
            (76, 42),
            (84, 1920),
            (88, 1080),
            (100, 60000),
        ] {
            reply[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        reply
    }

    #[test]
    fn inventory_requires_the_single_boot_monitor() {
        let mut reply = boot();
        let state = State::decode(&reply).unwrap();
        assert_eq!(state.settings.scale, 100);
        assert!(!state.settings.hdr);
        reply[36..40].copy_from_slice(&(7u32 | 175 << 8 | 3 << 17 | 203 << 19).to_le_bytes());
        let s = State::decode(&reply).unwrap().settings;
        assert_eq!((s.scale, s.turns, s.hdr, s.white), (175, 3, true, 203));
        for offset in [16, 20, 24, 32, 40, 48, 56, 76] {
            let mut bad = reply;
            bad[offset] = if bad[offset] == 0 { 1 } else { 0 };
            assert!(State::decode(&bad).is_err());
        }
    }

    struct Fake {
        live: Cell<State>,
        lost: Cell<bool>,
        reject_color: Cell<bool>,
        writes: Cell<usize>,
    }
    impl Control for Fake {
        fn read(&self) -> Result<State, Failure> {
            Ok(self.live.get())
        }
        fn mode(&self, panel: Panel, settings: Settings) -> Result<(), Failure> {
            self.writes.set(self.writes.get() + 1);
            self.live.set(State { panel, settings });
            if self.lost.replace(false) {
                return Err(Failure::DriverAccess);
            }
            Ok(())
        }
        fn color(&self, panel: Panel, s: Settings) -> Result<(), Failure> {
            if self.reject_color.get() {
                return Err(Failure::DriverAccess);
            }
            self.mode(panel, s)
        }
    }
    fn fixture() -> (Fake, State, Settings) {
        let state = State::decode(&boot()).unwrap();
        let portrait = Mode {
            width: 1440,
            height: 2560,
            refresh_millihz: 119880,
        };
        let requested = state
            .settings
            .requested(
                portrait,
                RemoteLayout {
                    scale: Some(175),
                    quarter_turns: Some(1),
                    preserve_hdr: false,
                },
            )
            .unwrap();
        assert_eq!(requested.mode.width, 2560);
        assert_eq!(requested.desktop(), portrait);
        (
            Fake {
                live: Cell::new(state),
                lost: Cell::new(false),
                reject_color: Cell::new(false),
                writes: Cell::new(0),
            },
            state,
            requested,
        )
    }

    #[test]
    fn portrait_hdr_restores_and_missed_ack_is_reconciled() {
        let (device, state, requested) = fixture();
        for lost in [false, true] {
            let mut tx = Transaction::begin(&device, state.panel).unwrap();
            device.lost.set(lost);
            assert_eq!(tx.apply(requested).is_err(), lost);
            tx.apply(Settings {
                hdr: true,
                ..requested
            })
            .unwrap();
            assert!(device.live.get().settings.hdr);
            tx.restore().unwrap();
            assert_eq!(device.live.get(), state);
        }
    }

    #[test]
    fn failed_color_restore_still_restores_mode_and_never_mutates_a_replacement() {
        let (device, state, requested) = fixture();
        let mut tx = Transaction::begin(&device, state.panel).unwrap();
        tx.apply(requested).unwrap();
        tx.apply(Settings {
            hdr: true,
            ..requested
        })
        .unwrap();
        device.reject_color.set(true);
        assert!(tx.restore().is_err());
        assert_eq!(device.live.get().settings.mode, state.settings.mode);
        let before = device.writes.get();
        let mut replacement = device.live.get();
        replacement.panel.container[0] ^= 1;
        device.live.set(replacement);
        assert!(tx.restore().is_err());
        assert_eq!(device.writes.get(), before);
    }
}
