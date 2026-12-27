//! Exercise the distribution's session hook path without using a real
//! controller. The optional dynamic tests consume a prebuilt shared library.
mod media;
mod worker;
use super::*;
use std::path::{Path, PathBuf};
use vibeshine_portable_session::{
    Listener,
    bindings::{self, Request},
};
use vibeshine_sdk::{
    lifecycle::CleanupResult,
    logging::{Diagnostic, Warning},
};

fn dropped_log() -> (Logger, mpsc::Receiver<Warning>) {
    let (warnings, records) = mpsc::channel();
    let logger = Logger::with_diagnostics(move |record| {
        if let Diagnostic::Warning(warning) = record {
            let _ = warnings.send(warning.clone());
        }
        Err(std::io::ErrorKind::BrokenPipe.into())
    });
    (logger, records)
}

#[test]
fn failed_or_stalled_session_factories_leave_existing_listeners_usable() {
    let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
    let (logger, records) = dropped_log();
    let (release, wait) = mpsc::channel();
    let (done, retired) = mpsc::channel();
    let pairing = Arc::into_inner(pairing)
        .unwrap()
        .with_session_hooks(Plan(StreamPlan {
            stick_deadzone: Some(50),
            ..Default::default()
        }));
    let pairing = pairing.with_session_hook_factory::<Listener>(&logger, |_| {
        Err("untrusted error with a private path".into())
    });
    let failed = records.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(failed.reason, "The listener factory reported an error");
    assert!(failed.outcome.contains("Streams continue"));
    let pairing = pairing.with_session_hook_factory(&logger, move |ctx| {
        ctx.defer_cleanup(move || {
            done.send(()).unwrap();
            Ok(())
        });
        wait.recv_timeout(Duration::from_secs(5))?;
        assert!(ctx.cancellation().is_cancelled());
        Ok(Plan(StreamPlan {
            rumble_percent: Some(1),
            ..Default::default()
        }))
    });
    loop {
        let warning = records.recv_timeout(Duration::from_secs(2)).unwrap();
        if warning.warning == "Could not start a session listener" {
            assert!(warning.reason.contains("deadline"));
            break;
        }
    }
    release.send(()).unwrap();
    retired.recv_timeout(Duration::from_secs(2)).unwrap();
    let (bindings, _watch) = bind(&pairing.extensions, None);
    let plan = &bindings.bound.as_ref().unwrap().plan;
    assert_eq!((plan.stick_deadzone, plan.rumble_percent), (Some(50), None));
}

#[test]
fn portable_session_falls_back_per_play_and_recovers_even_when_logging_fails() {
    use bindings::{Completion, Error, Host, Outcome, Plugin, Reply, Services, Status, Stream};
    struct Profiles {
        attempt: usize,
        owner: std::thread::ThreadId,
        retired: mpsc::Sender<std::thread::ThreadId>,
    }
    impl Plugin for Profiles {
        fn prepare(&mut self, stream: &Stream, services: Services<'_>) -> Reply<bindings::Plan> {
            assert_eq!(std::thread::current().id(), self.owner);
            assert!(!services.available());
            assert_eq!((stream.width, stream.height, stream.fps), (1280, 720, 60));
            self.attempt += 1;
            let plan = bindings::Plan {
                rumble_percent: Some(25),
                ..Default::default()
            };
            match self.attempt {
                1 => Ok(Completion {
                    value: plan,
                    outcome: Outcome::Fallback(bindings::Diagnostic::new("", "Missing reason")),
                }),
                2 => Err(
                    Error::new(Status::Failed, "No profile", "Try another provider")
                        .with_audit_id(752),
                ),
                3 => Ok(Completion {
                    value: plan,
                    outcome: Outcome::Fallback(
                        bindings::Diagnostic::new("Profile unavailable", "Use lower rumble")
                            .with_audit_id(753),
                    ),
                }),
                _ => Ok(Completion::fulfilled(bindings::Plan {
                    rumble_percent: Some(42),
                    ..Default::default()
                })),
            }
        }
        fn close(&mut self) -> Reply<()> {
            self.retired.send(std::thread::current().id()).unwrap();
            Ok(Completion::fulfilled(()))
        }
    }
    let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
    let (logger, records) = dropped_log();
    let (tx, rx) = mpsc::channel();
    let pairing = Arc::into_inner(pairing)
        .unwrap()
        .with_session_hook_factory(&logger, move |_| {
            let owner = std::thread::current().id();
            tx.send(owner)?;
            Ok(Listener::new(Host::attach(Profiles {
                attempt: 0,
                owner,
                retired: tx,
            })?))
        })
        .with_session_hooks(Plan(StreamPlan {
            rumble_percent: Some(90),
            ..Default::default()
        }));
    let owner = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_ne!(owner, std::thread::current().id());
    // A missing explanation and a failed operation must leave the next
    // listener eligible. A valid fallback remains usable despite sink loss.
    for low in [900, 900, 250, 420] {
        let (bindings, _watch) = bind(&pairing.extensions, None);
        assert_eq!(observe(&bindings).1, [rumble(low)]);
    }
    drop(pairing);
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), owner);
    let mut records_seen = Vec::new();
    while !records_seen
        .iter()
        .any(|w: &Warning| w.audit_id == Some(753))
    {
        records_seen.push(records.recv_timeout(Duration::from_secs(2)).unwrap());
    }
    assert!(
        records_seen
            .iter()
            .any(|w| w.reason.contains("explanation"))
    );
    assert!(
        records_seen
            .iter()
            .any(|w| w.audit_id == Some(752) && w.reason == "No profile")
    );
    assert!(
        records_seen
            .iter()
            .any(|w| w.audit_id == Some(753) && w.outcome == "Use lower rumble")
    );
}

fn plugin_path(variable: &str) -> PathBuf {
    PathBuf::from(
        std::env::var_os(variable)
            .unwrap_or_else(|| panic!("set {variable} to the trusted example library")),
    )
}

#[allow(unsafe_code)]
fn trusted_fixture(path: &Path) -> bindings::TrustedLibrary<'_> {
    assert!(path.is_absolute());
    // SAFETY: These ignored tests require the operator to supply a trusted
    // test build of the ABI fixture and its runtime dependencies.
    unsafe { bindings::TrustedLibrary::new(path) }
}

struct Pad(mpsc::Sender<InputEvent>, Vec<GamepadFeedback>);

impl InputProvider for Pad {
    fn apply(&mut self, event: InputEvent, decision: &mut Decision) -> ProviderResult<()> {
        self.0.send(event)?;
        decision.fulfill(Ok(()))
    }
    fn poll_feedback(&mut self, decision: &mut Decision) -> ProviderResult<Vec<GamepadFeedback>> {
        decision.fulfill(Ok(std::mem::take(&mut self.1)))
    }
}

fn rumble(low: u16) -> GamepadFeedback {
    GamepadFeedback {
        pad: 3,
        effect: GamepadEffect::Rumble { low, high: low * 2 },
    }
}

fn state(left_x: i16, right_x: i16, right_y: i16) -> InputEvent {
    InputEvent::GamepadState {
        pad: 3,
        active_mask: 8,
        buttons: 18,
        left_trigger: 40,
        right_trigger: 71,
        left_x,
        left_y: 4097,
        right_x,
        right_y,
    }
}

fn observe(bindings: &Bindings) -> (InputEvent, Vec<GamepadFeedback>) {
    route(bindings, state(-4096, 4095, i16::MIN), vec![rumble(1000)])
}

fn route(
    bindings: &Bindings,
    input: InputEvent,
    effects: Vec<GamepadFeedback>,
) -> (InputEvent, Vec<GamepadFeedback>) {
    let scope = ProviderScope::new(Logger::new(|_| Ok(())));
    let (apply, feedback) = bindings.input(
        &scope.context(),
        #[cfg(windows)]
        None,
    );
    let (tx, rx) = mpsc::channel();
    let mut device = feedback.wrap(apply.wrap(Pad(tx, effects)));
    let mut decision = Decision::default();
    device.apply(input, &mut decision).unwrap();
    assert_eq!(decision, Decision::fulfilled());
    let mut decision = Decision::default();
    let messages = device.poll_feedback(&mut decision).unwrap();
    assert_eq!(decision, Decision::fulfilled());
    (rx.try_recv().unwrap(), messages)
}

#[test]
#[ignore = "requires the prebuilt portable controller fixture"]
fn portable_plugin_drives_moonlight_input() {
    let path = plugin_path("VIBESHINE_TEST_PORTABLE_PLUGIN");
    let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
    let pairing = Arc::into_inner(pairing)
        .unwrap()
        .with_session_hook_factory(&Logger::stderr("portable.test"), move |_| {
            Ok(Listener::load_trusted(trusted_fixture(&path))?)
        });
    let (bindings, mut watch) = bind(&pairing.extensions, None);
    assert_eq!(
        bindings.bound.as_ref().unwrap().plan,
        StreamPlan {
            stick_deadzone: Some(4096),
            invert_right_y: Some(true),
            rumble_percent: Some(50),
            ..Default::default()
        }
    );
    watch.activate();
    watch.connected();
    // The host reopens the input provider twice with the same frozen plan.
    for _ in 0..2 {
        assert_eq!(
            observe(&bindings),
            (state(0, 0, i16::MAX), vec![rumble(500)])
        );
    }
    drop(watch);
    // A disabled endpoint installs no controller transforms.
    let mut disabled = settings();
    disabled.controller = false;
    let (bindings, _watch) = pairing.extensions.begin(
        config(),
        &disabled,
        1,
        None,
        Instant::now() + Duration::from_secs(2),
    );
    assert_eq!(
        observe(&bindings),
        (state(-4096, 4095, i16::MIN), vec![rumble(1000)])
    );
}

// Synchronize tests with the listener thread after event delivery and
// destruction. Production clients receive no access to the plugin instance.
struct Observer<T> {
    plugin: Listener,
    phases: mpsc::Sender<Option<T>>,
    receipt: fn(&mut Listener, Phase) -> ProviderResult<T>,
}

impl<T: Send + Sync + 'static> SessionHooks for Observer<T> {
    fn prepare(
        &mut self,
        stream: &StreamInfo,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<StreamPlan> {
        self.plugin.prepare(stream, context, decision)
    }

    fn event(
        &mut self,
        event: &SessionEvent,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<()> {
        self.plugin.event(event, context, decision)?;
        self.phases
            .send(Some((self.receipt)(&mut self.plugin, event.phase)?))?;
        Ok(())
    }

    fn cleanup(&mut self) -> CleanupResult {
        self.plugin.cleanup()?;
        assert!(self.plugin.host_mut().is_none());
        self.phases.send(None).unwrap();
        Ok(())
    }
}

#[test]
#[ignore = "requires the portable C fixture with the example.session phase method"]
fn portable_plugin_observes_moonlight_events() {
    let path = plugin_path("VIBESHINE_TEST_PORTABLE_PLUGIN");
    let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
    let (phases, rx) = mpsc::channel();
    let pairing = Arc::into_inner(pairing).unwrap().with_session_hook_factory(
        &Logger::stderr("portable.test"),
        move |_| {
            Ok(Observer {
                plugin: Listener::load_trusted(trusted_fixture(&path))?,
                phases,
                receipt: |plugin, _| {
                    let mut phase = [0];
                    let answer = plugin
                        .host_mut()
                        .unwrap()
                        .invoke(Request::new("example.session", 1, "phase", &[]), &mut phase)?;
                    assert_eq!(answer.value, 1);
                    Ok(phase[0])
                },
            })
        },
    );
    let (_, mut first) = bind(&pairing.extensions, None);
    first.activate();
    first.connected();
    first.pause();
    let (_, mut resumed) = bind(&pairing.extensions, Some(first.session_id().unwrap()));
    first.reattach();
    resumed.activate();
    resumed.connected();
    drop(resumed);
    // Wait for the reported final event before retiring the owner.
    let next = || rx.recv_timeout(Duration::from_secs(2)).unwrap();
    // Preparing, activated, connected, paused, then resumed and ended.
    assert_eq!([(); 8].map(|_| next().unwrap()), [1, 2, 3, 4, 1, 2, 3, 6]);
    drop(pairing);
    assert_eq!(next(), None);
}
