use super::*;
use std::sync::Mutex;

fn policy() -> WindowsPolicy {
    let mut settings = Settings::default();
    settings
        .options
        .insert("frame_limiter_enable".into(), true.into());
    settings
        .options
        .insert("frame_limiter_fps_limit".into(), 59.94.into());
    WindowsPolicy::read(&settings, None).unwrap()
}

#[derive(Default)]
struct TestState {
    attempts: Vec<Backend>,
    active: Option<Backend>,
    restores: usize,
}

struct Fake {
    state: Arc<Mutex<TestState>>,
    fail_rtss: bool,
    panics: bool,
}

impl NativeLimiter for Fake {
    fn apply(
        &mut self,
        backend: Backend,
        _: &WindowsPolicy,
        _: FrameRate,
    ) -> Result<Option<Warning>, Error> {
        {
            let mut state = self.state.lock().unwrap();
            state.attempts.push(backend);
            assert!(state.active.replace(backend).is_none());
        }
        assert!(!self.panics, "injected native failure");
        if self.fail_rtss && backend == Backend::Rtss {
            return Err(Error::Unavailable("injected RTSS failure"));
        }
        Ok(None)
    }

    fn restore(&mut self, _: bool) -> Result<(), Error> {
        let mut state = self.state.lock().unwrap();
        state.restores += 1;
        state.active = None;
        Ok(())
    }
}

#[test]
fn fallback_restores_partial_setup_and_releases_after_last_owner() {
    let policy = policy();
    let reserved = Arc::new(AtomicBool::new(false));
    let shared = Arc::new(Mutex::new(TestState::default()));
    let log = Logger::with_diagnostics(|_| Err(std::io::Error::other("diagnostic unavailable")));
    let prepare = |fail_rtss| {
        let state = shared.clone();
        prepare_with(
            &policy,
            AutomaticPolicy::default(),
            &log,
            reserved.clone(),
            move || Fake {
                state,
                fail_rtss,
                panics: false,
            },
            Duration::from_secs(1),
        )
    };
    let lease = prepare(true).unwrap();
    assert_eq!(lease.backend(), Backend::Nvcp);
    {
        let state = shared.lock().unwrap();
        assert_eq!(&state.attempts, &[Backend::Rtss, Backend::Nvcp]);
        assert_eq!(state.active, Some(Backend::Nvcp));
        assert_eq!(state.restores, 1);
    }
    let resumed = lease.clone();
    drop(lease);
    assert!(prepare(false).is_none());
    assert_eq!(shared.lock().unwrap().active, Some(Backend::Nvcp));
    drop(resumed);
    assert_eq!(shared.lock().unwrap().active, None);
    let next = prepare(false).unwrap();
    assert_eq!(next.backend(), Backend::Rtss);
    drop(next);
    assert_eq!(shared.lock().unwrap().active, None);
}

#[test]
fn panic_after_partial_apply_rolls_back_before_a_new_request() {
    let policy = policy();
    let reserved = Arc::new(AtomicBool::new(false));
    let shared = Arc::new(Mutex::new(TestState::default()));
    let log = Logger::with_diagnostics(|_| Err(std::io::Error::other("diagnostic unavailable")));
    let prepare = |panics| {
        let state = shared.clone();
        prepare_with(
            &policy,
            AutomaticPolicy::default(),
            &log,
            reserved.clone(),
            move || Fake {
                state,
                fail_rtss: false,
                panics,
            },
            Duration::from_secs(1),
        )
    };
    assert!(prepare(true).is_none());
    assert_eq!(shared.lock().unwrap().active, None);
    assert_eq!(prepare(false).unwrap().backend(), Backend::Rtss);
}

#[test]
fn explicit_false_and_unrequested_idle_do_not_reserve_a_backend() {
    let settings = Settings::default();
    let overrides = Map::from_iter([("frame_limiter_enable".into(), false.into())]);
    let policy = WindowsPolicy::read(&settings, Some(&overrides)).unwrap();
    assert!(!policy.requested(AutomaticPolicy::default()));
    let log = Logger::with_diagnostics(|_| panic!("unrequested limiter warned"));
    let prepared = prepare_with(
        &policy,
        AutomaticPolicy::default(),
        &log,
        Arc::new(AtomicBool::new(false)),
        || -> Fake { panic!("unrequested limiter started") },
        Duration::from_secs(1),
    );
    assert!(prepared.is_none());
}

#[test]
fn rtss_keeps_exact_fractional_rate_and_windows_policy_spelling() {
    let mut policy = policy();
    policy.sync = "back edge sync".into();
    let profile = policy.values(rate(59.94).unwrap()).unwrap();
    assert_eq!(profile.frame_limit, 2997);
    assert_eq!(profile.frame_limit_denominator, 50);
    assert_eq!(profile.sync_limiter, 2);
}

#[test]
fn native_prepare_checks_the_sdk_outcome_contract() {
    use vibeshine_sdk::logging::Diagnostic;
    use vibeshine_sdk::outcome::contract::{Effect, Scenario, verify};

    struct OutcomeProvider(Scenario);
    impl NativeLimiter for OutcomeProvider {
        fn activate(
            &mut self,
            policy: &WindowsPolicy,
            rate: FrameRate,
            logger: &Logger,
            decision: &mut Decision,
        ) -> Result<Backend, Error> {
            match self.0 {
                Scenario::Unanswered => Ok(Backend::Rtss),
                Scenario::UnexplainedFallback => Ok(Backend::Nvcp),
                Scenario::ContradictoryDisposition => {
                    *decision = Decision::fulfilled();
                    Err(Error::Unavailable(
                        "injected failure without matching outcome",
                    ))
                }
                _ => super::activate(self, policy, rate, logger, decision),
            }
        }

        fn apply(
            &mut self,
            backend: Backend,
            _: &WindowsPolicy,
            _: FrameRate,
        ) -> Result<Option<Warning>, Error> {
            if self.0 == Scenario::Failed
                || self.0 == Scenario::ExplainedFallback && backend == Backend::Rtss
            {
                return Err(Error::Unavailable("injected Windows backend failure"));
            }
            Ok(None)
        }

        fn restore(&mut self, _: bool) -> Result<(), Error> {
            Ok(())
        }
    }

    verify(|scenario| {
        let mut policy = policy();
        policy.enabled = scenario != Scenario::Idle;
        let violation = Arc::new(AtomicBool::new(false));
        let signal = violation.clone();
        let log = Logger::with_diagnostics(move |diagnostic| {
            if let Diagnostic::Warning(warning) = diagnostic
                && warning.operation == OPERATION
                && warning.warning == "Plugin operation outcome violated its contract"
            {
                signal.store(true, Ordering::Release);
            }
            Err(std::io::Error::other("diagnostic sink unavailable"))
        });
        let lease = prepare_with(
            &policy,
            AutomaticPolicy::default(),
            &log,
            Arc::new(AtomicBool::new(false)),
            move || OutcomeProvider(scenario),
            Duration::from_secs(1),
        );
        let effect = match lease.as_ref().map(WindowsLease::backend).map(Backend::name) {
            Some("rtss") => Effect::Delivered,
            Some("nvidia-control-panel") => Effect::Fallback,
            _ if scenario == Scenario::Idle => Effect::Idle,
            _ => Effect::Failed,
        };
        (effect, violation.load(Ordering::Acquire))
    });
}

#[test]
fn rtss_cleanup_preserves_a_concurrent_sync_change() {
    let before = policy().values(rate(120.0).unwrap()).unwrap();
    let applied = policy().values(rate(59.94).unwrap()).unwrap();
    let current = ProfileValues {
        sync_limiter: 2,
        ..applied
    };
    assert_eq!(
        current.restore_owned(before, applied),
        ProfileValues {
            sync_limiter: 2,
            ..before
        },
    );
}

#[cfg(windows)]
#[test]
fn configured_rtss_installation_failure_is_soft_at_the_native_entry() {
    use vibeshine_sdk::logging::Diagnostic;

    struct Fixture(rtss::Provider);
    impl NativeLimiter for Fixture {
        fn apply(
            &mut self,
            backend: Backend,
            policy: &WindowsPolicy,
            rate: FrameRate,
        ) -> Result<Option<Warning>, Error> {
            match backend {
                Backend::Rtss => self
                    .0
                    .apply(
                        &policy.rtss_install_path,
                        policy.values(rate)?,
                        Instant::now() + Duration::from_secs(1),
                    )
                    .map(|()| None),
                Backend::Nvcp => Err(Error::Unavailable("fixture NVIDIA driver unavailable")),
            }
        }

        fn restore(&mut self, keep_rtss_running: bool) -> Result<(), Error> {
            self.0.restore(keep_rtss_running)
        }
    }

    let mut policy = policy();
    policy.selection = "rtss".into();
    policy.rtss_install_path = r"Z:\.vibeshine-no-rtss-test-installation".into();
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let observed = warnings.clone();
    let log = Logger::with_diagnostics(move |diagnostic| {
        if let Diagnostic::Warning(details) = diagnostic {
            observed.lock().unwrap().push(details.clone());
        }
        Ok(())
    });
    assert!(
        prepare_with(
            &policy,
            AutomaticPolicy::default(),
            &log,
            Arc::new(AtomicBool::new(false)),
            || Fixture(rtss::Provider::default()),
            Duration::from_secs(3),
        )
        .is_none()
    );
    let warnings = warnings.lock().unwrap();
    assert_eq!(warnings[0].warning, "RTSS frame limiter unavailable");
    assert_eq!(warnings[1].operation, OPERATION);
    assert_eq!(warnings[1].action, FailureAction::FailOperation);
    assert_eq!(warnings[1].outcome, CONTINUE);
}

#[test]
fn seat_settings_are_host_owned_and_follow_the_existing_rate_policy() {
    let mut settings = Settings::default();
    let context = AutomaticPolicy {
        stream_rate: rate(119.88),
        ..Default::default()
    };
    let read = |settings: &Settings| {
        WindowsPolicy::read(settings, None)
            .unwrap()
            .workload_limit(context)
    };
    assert_eq!(read(&settings), Some((rate(119.88).unwrap(), 60, false)));
    settings
        .options
        .insert("multiuser_gpu_budget".into(), 45.into());
    settings
        .options
        .insert("multiuser_gpu_borrow".into(), true.into());
    let overrides = serde_json::json!({"multiuser_gpu_budget":90, "multiuser_gpu_borrow":false, "frame_limiter_fps_limit":59.94});
    assert_eq!(
        WindowsPolicy::read(&settings, overrides.as_object())
            .unwrap()
            .workload_limit(context),
        Some((rate(59.94).unwrap(), 45, true))
    );
    settings
        .options
        .insert("frame_limiter_provider".into(), "none".into());
    assert!(WindowsPolicy::read(&settings, None).is_none());
}
