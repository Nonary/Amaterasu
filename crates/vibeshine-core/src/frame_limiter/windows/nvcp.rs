//! NVIDIA setting ownership, including the distinction between explicit and inherited values.
pub(super) use super::Error;
use std::{collections::BTreeMap, time::Instant};
use vibeshine_sdk::frame_limiter::FrameRate;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Setting {
    FrameLimit,
    Vsync,
}

impl Setting {
    #[cfg(windows)]
    pub(super) fn id(self) -> u32 {
        match self {
            Self::FrameLimit => 0x1083_5002,
            Self::Vsync => 0x00a8_79cf,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Profile {
    pub name: String,
    pub base: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Value {
    pub effective: Option<u32>,
    pub explicit: Option<u32>,
}

pub(super) type Snapshot = BTreeMap<Setting, Value>;
pub(super) type Changes = BTreeMap<Setting, Option<u32>>;

pub(super) enum Limit {
    Rate(FrameRate),
    Disable,
}

pub(super) trait DriverSettings {
    fn current_profile(&mut self) -> Result<Profile, Error>;
    fn read(&mut self, profile: &Profile, settings: &[Setting]) -> Result<Snapshot, Error>;
    fn commit(
        &mut self,
        profile: &Profile,
        expected: &Snapshot,
        changes: &Changes,
        deadline: Option<Instant>,
    ) -> Result<(), Error>;
}

#[derive(Default)]
pub(super) struct Provider<D> {
    pub(super) driver: D,
    lease: Option<Lease>,
}

struct Lease {
    profile: Profile,
    before: Snapshot,
    applied: Changes,
}

impl<D: DriverSettings> Provider<D> {
    pub(super) fn apply(
        &mut self,
        limit: Limit,
        disable_vsync: bool,
        deadline: Option<Instant>,
    ) -> Result<(), Error> {
        let cap = match limit {
            Limit::Rate(rate) => ((rate.millihertz() + 500) / 1000).max(1),
            Limit::Disable => 0,
        };
        let mut changes = Changes::from([(Setting::FrameLimit, Some(cap))]);
        if disable_vsync {
            changes.insert(Setting::Vsync, Some(0x0841_6747));
        }
        let profile = self.driver.current_profile()?;
        let keys: Vec<_> = changes.keys().copied().collect();
        let mut before = self.driver.read(&profile, &keys)?;
        if before.keys().ne(changes.keys()) {
            return Err(Error::Unavailable("nvcp_setting_snapshot_incomplete"));
        }
        changes.retain(|setting, value| {
            let observed = before[setting];
            // An absent or effective zero cap already fulfills the RTSS requirement.
            !(*setting == Setting::FrameLimit && cap == 0 && observed.effective.unwrap_or(0) == 0)
                && observed.explicit != *value
        });
        before.retain(|key, _| changes.contains_key(key));
        if changes.is_empty() {
            return Ok(());
        }

        // Reserve the verified baseline before saving. An uncertain save still owns recovery.
        let lease = self.lease.insert(Lease {
            profile,
            before,
            applied: changes,
        });
        let result = self
            .driver
            .commit(&lease.profile, &lease.before, &lease.applied, deadline);
        if matches!(result, Err(Error::Unavailable(_) | Error::Changed)) {
            self.lease = None;
        }
        result
    }

    pub(super) fn restore(&mut self) -> Result<(), Error> {
        let Some(lease) = self.lease.as_mut() else {
            return Ok(());
        };
        let keys: Vec<_> = lease.applied.keys().copied().collect();
        let mut current = self.driver.read(&lease.profile, &keys)?;
        if current.keys().ne(lease.applied.keys()) {
            return Err(Error::Uncertain("nvcp_restore_snapshot_incomplete"));
        }
        // Restore eligible keys independently. A driver/UI change relinquishes
        // that key without losing our ownership of the other setting.
        current.retain(|key, value| value.explicit == lease.applied[key]);
        let changes = current
            .keys()
            .map(|key| (*key, lease.before[key].explicit))
            .collect();
        if !current.is_empty() {
            self.driver
                .commit(&lease.profile, &current, &changes, None)?;
        }
        self.lease = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeDriver {
        values: Snapshot,
        fail_after_save: bool,
    }

    impl DriverSettings for FakeDriver {
        fn current_profile(&mut self) -> Result<Profile, Error> {
            Ok(Profile {
                name: "Base profile".into(),
                base: true,
            })
        }

        fn read(&mut self, _: &Profile, settings: &[Setting]) -> Result<Snapshot, Error> {
            Ok(settings
                .iter()
                .map(|setting| (*setting, self.values[setting]))
                .collect())
        }

        fn commit(
            &mut self,
            _: &Profile,
            expected: &Snapshot,
            changes: &Changes,
            _: Option<Instant>,
        ) -> Result<(), Error> {
            for (key, value) in changes {
                assert_eq!(self.values[key], expected[key]);
                let entry = self.values.get_mut(key).unwrap();
                *entry = Value {
                    explicit: *value,
                    effective: value.or(Some(75)),
                };
            }
            if std::mem::take(&mut self.fail_after_save) {
                return Err(Error::Uncertain("driver acknowledgement lost"));
            }
            Ok(())
        }
    }

    #[test]
    fn uncertain_save_restores_inheritance_and_preserves_unowned_vsync() {
        let inherited = Value {
            effective: Some(75),
            explicit: None,
        };
        let original_vsync = Value {
            effective: Some(1),
            explicit: Some(1),
        };
        let driver = FakeDriver {
            values: [
                (Setting::FrameLimit, inherited),
                (Setting::Vsync, original_vsync),
            ]
            .into(),
            fail_after_save: true,
        };
        let mut provider = Provider {
            driver,
            lease: None,
        };
        assert_eq!(
            provider.apply(
                Limit::Rate(FrameRate::from_millihertz(59_940).unwrap()),
                true,
                None
            ),
            Err(Error::Uncertain("driver acknowledgement lost")),
        );
        assert_eq!(
            provider.driver.values[&Setting::FrameLimit].explicit,
            Some(60)
        );
        let new_vsync = Value {
            explicit: Some(123),
            effective: Some(123),
        };
        provider.driver.values.insert(Setting::Vsync, new_vsync);
        provider.restore().unwrap();
        assert_eq!(provider.driver.values[&Setting::FrameLimit], inherited);
        assert_eq!(provider.driver.values[&Setting::Vsync], new_vsync);
        assert!(provider.lease.is_none());
    }
    #[test]
    fn rtss_clears_an_existing_driver_cap_and_restores_inheritance() {
        let inherited = Value {
            effective: Some(75),
            explicit: None,
        };
        let driver = FakeDriver {
            values: [(Setting::FrameLimit, inherited)].into(),
            ..Default::default()
        };
        let mut provider = Provider {
            driver,
            lease: None,
        };
        provider.apply(Limit::Disable, false, None).unwrap();
        assert_eq!(
            provider.driver.values[&Setting::FrameLimit].explicit,
            Some(0)
        );
        provider.restore().unwrap();
        assert_eq!(provider.driver.values[&Setting::FrameLimit], inherited);
    }
}
