use super::access::*;
use super::{actions::*, input::protect_input, policy::*};
use serde_json::json;
use std::sync::{Arc, Mutex};
use vibeshine_sdk::{
    encoder::{BitDepth, Chroma, Codec},
    lifecycle::ProviderScope,
    outcome::Disposition,
    session::{Phase, SessionEvent, SessionHooks, StreamInfo},
    stream::ProviderResult,
};
use vibeshine_sdk::{
    logging::{FailureAction, Logger},
    outcome::Decision,
    stream::InputEvent,
};

fn logger() -> Logger {
    Logger::new(|_| Ok(()))
}

#[test]
fn device_access_controls_every_effect() {
    assert!(!Grants(LIST).view());
    assert!(Grants(VIEW).view());
    let key = InputEvent::Key {
        usage: 4,
        pressed: true,
    };
    let mouse = InputEvent::PointerMove { dx: 2, dy: -3 };
    let pad = InputEvent::GamepadArrival { pad: 0 };
    for (bit, event) in [(KEYBOARD, key), (MOUSE, mouse), (CONTROLLER, pad)] {
        assert!(Grants(bit).input(&event));
        assert!(!Grants(!bit).input(&event));
    }
}

#[test]
fn command_records_are_strictly_validated() {
    for config in [
        r#"[{"name":"test","cmd":"","elevated":false}]"#,
        r#"[{"name":"test","cmd":"test","elevated":true}]"#,
        r#"[{"name":"test","cmd":"cmd","unexpected":1}]"#,
        r#"[{"name":"","cmd":"test"}]"#,
    ] {
        assert!(commands(config).is_none());
    }
    assert_eq!(
        commands(r#"[{"cmd_name":"Hi","cmd_val":"test"}]"#).unwrap()[0].name,
        "Hi"
    );
}

fn stream_info() -> StreamInfo {
    StreamInfo {
        session_id: 5,
        generation: 7,
        resuming: false,
        app_id: 1,
        width: 1280,
        height: 720,
        fps: 60,
        bitrate_bps: 1_000_000,
        codec: Codec::H264,
        bit_depth: BitDepth::Eight,
        chroma: Chroma::Yuv420,
        hdr_requested: false,
        audio: false,
        audio_duration_ms: 5,
        controller: false,
        haptics_pcm: false,
    }
}

#[test]
fn stream_preferences_require_settled_callbacks_and_recover_after_invalid_replies() {
    use super::{Installed, Role, channels::Listener, provider::Source};
    use crate::tests::{Database, TestVault};
    use vibeshine_sdk::{
        client::{Manifest, Protocol, StreamUpdate},
        logging::{Diagnostic, Warning},
        outcome::contract::{self, Effect, Scenario, Scenario::*},
        session::StreamPlan,
    };
    struct Preferences(Arc<Mutex<Option<Scenario>>>);
    impl Protocol for Preferences {
        fn manifest(&self) -> Manifest {
            Manifest::default()
        }
        fn stream(&self, update: &StreamUpdate, logger: &Logger, d: &mut Decision) -> StreamPlan {
            assert_eq!(update.connection, "selected");
            let scenario = self.0.lock().unwrap().take().expect("repeated callback");
            let plan = |percent| StreamPlan {
                rumble_percent: Some(percent),
                ..Default::default()
            };
            match scenario {
                Fulfilled | Recovery => d.fulfill(plan(20)),
                Idle => d.fulfill(StreamPlan::default()),
                Unanswered => plan(90),
                _ => {
                    let action = match scenario {
                        ContradictoryDisposition => FailureAction::FailOperation,
                        Failed => FailureAction::Degrade,
                        _ => FailureAction::UseFallback,
                    };
                    let mut warning = Warning::new(
                        "Profile unavailable",
                        "The preferred mode is unavailable",
                        if scenario == Failed {
                            "No profile is applied"
                        } else {
                            "The fallback profile is used"
                        },
                    )
                    .for_operation("client.stream", action)
                    .with_audit_id(73);
                    if scenario == UnexplainedFallback {
                        warning.reason.clear();
                    }
                    *d = Decision::explained(logger, warning);
                    if scenario == Failed {
                        StreamPlan::default()
                    } else {
                        plan(40)
                    }
                }
            }
        }
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let logger = Logger::with_diagnostics(move |event| {
        if let Diagnostic::Warning(w) = event
            && w.warning.contains("violated its contract")
        {
            tx.send(w.operation.clone()).unwrap();
        }
        Err(std::io::Error::other("diagnostics offline"))
    });
    let db = Database::new();
    let pairing =
        crate::Pairing::open_with_protected(&db.0, &TestVault::default(), |_| {}).unwrap();
    let state = Arc::new(Mutex::new(None));
    let source = Source::native(&logger, Preferences(state.clone())).unwrap();
    let mut provider =
        Installed::install(&pairing, "example.profile".into(), source, Role::Default).unwrap();
    provider.logger = logger.clone();
    let mut listener = Listener {
        provider: Arc::new(provider),
        connection: "selected".into(),
        channels: Default::default(),
        context: Default::default(),
    };
    let scope = ProviderScope::new(logger);
    let mut info = stream_info();
    contract::verify(|scenario| {
        info.generation += 1;
        *state.lock().unwrap() = Some(scenario);
        let mut d = Decision::default();
        let reply = listener.prepare(&info, &scope.context(), &mut d).unwrap();
        d.check_result(true).unwrap();
        assert!(state.lock().unwrap().is_none());
        let effect = match (reply.rumble_percent, d.explanation()) {
            (Some(20), None) => Effect::Delivered,
            (None, None) => Effect::Idle,
            (Some(40), Some(w)) if w.audit_id == Some(73) => Effect::Fallback,
            (None, Some(_)) => Effect::Failed,
            other => panic!("unexpected stream outcome {other:?}"),
        };
        // ServiceLayer forwards diagnostics off its owner thread. A callback
        // can complete before the sink runs, even when delivery will fail.
        let diagnostic = match scenario {
            Unanswered | UnexplainedFallback | ContradictoryDisposition => {
                rx.recv_timeout(std::time::Duration::from_secs(2)).ok()
            }
            _ => rx.try_recv().ok(),
        };
        let violation = matches!(diagnostic.as_deref(), Some("interface.dispatch" | "stream"));
        (effect, violation)
    });
    let mut d = Decision::default();
    listener
        .event(
            &SessionEvent {
                stream: info,
                phase: Phase::Preparing,
            },
            &scope.context(),
            &mut d,
        )
        .unwrap();
    assert_eq!(d, Decision::fulfilled());
    *state.lock().unwrap() = Some(Recovery);
    listener
        .event(
            &SessionEvent {
                stream: info,
                phase: Phase::Connected,
            },
            &scope.context(),
            &mut d,
        )
        .unwrap();
    assert!(
        d.explanation()
            .unwrap()
            .warning
            .contains("Late stream preferences")
    );
}

#[test]
fn connection_hooks_only_run_after_connection_and_undo_once_after_partial_failure() {
    let info = stream_info();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let observed = calls.clone();
    let mut hook = ConnectionHooks::new(
        move |cmd: &str, env: &Environment, _: bool| -> ProviderResult<()> {
            observed
                .lock()
                .unwrap()
                .push(format!("{} {cmd}", env["EXAMPLE_APP_STATUS"]));
            if cmd == "bad" {
                return Err("failure".into());
            }
            Ok(())
        },
        serde_json::from_value(json!([{"cmd":"bad"},{"cmd":"do"}])).unwrap(),
        serde_json::from_value(json!([{"cmd":"undo"}])).unwrap(),
        Environment::from([("EXAMPLE_APP_STATUS".into(), String::new())]),
        logger(),
    );
    let scope = ProviderScope::new(logger());
    for phase in [
        Phase::Preparing,
        Phase::Aborted,
        Phase::Activated,
        Phase::Connected,
        Phase::Connected,
        Phase::Paused,
        Phase::Ended,
    ] {
        let mut decision = Decision::default();
        hook.event(
            &SessionEvent {
                stream: info,
                phase,
            },
            &scope.context(),
            &mut decision,
        )
        .unwrap();
        decision.check_result(true).unwrap();
    }
    hook.cleanup().unwrap();
    assert_eq!(
        *calls.lock().unwrap(),
        ["RUNNING bad", "RUNNING do", "PAUSING undo"]
    );
}

#[test]
fn legacy_preferences_cannot_widen_a_saved_grant() {
    let logger = logger();
    let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
    let read =
        |v: serde_json::Value| ClientPolicy::from_saved(&v, pairing.protocol.grants(&v), &logger);
    let legacy = read(json!({
        "perm":vibeshine_apollo::VIEW.to_string(),"display_mode":null,"always_use_virtual_display":true,
        "do":[{"cmd":"not granted","elevated":true}]
    }));
    assert_eq!(legacy.grants(), Grants(VIEW | LIST));
    assert!(legacy.always_use_virtual_display);
    assert!(legacy.connect.is_empty());
    assert!(!legacy.allow_client_commands);
    for mask in [json!(null), json!(-1), json!("bad"), json!(1u64 << 32)] {
        assert_eq!(read(json!({"perm":mask})).grants(), Grants(0));
    }
    assert_eq!(
        read(json!({"name":"Older client","display_mode":null})).grants(),
        Grants(LIST | VIEW | LAUNCH | MOUSE | KEYBOARD | CONTROLLER)
    );
    let policy = AppPolicy::from_record(
        &json!({"scale-factor":150,"use-app-identity":true,"per-client-app-identity":true}),
    );
    assert!(
        policy.allow_client_commands && policy.use_app_identity && policy.per_client_app_identity
    );
    assert_eq!(policy.scale_factor, Some(150));
}

#[test]
fn application_state_changes_once_across_viewers_and_reconnects() {
    let scope = ProviderScope::new(logger());
    let calls = Arc::new(Mutex::new(Vec::new()));
    let playback = Playback::default();
    let attach = || {
        let log = calls.clone();
        ApplicationHooks::new(
            move |commands: Vec<String>, _: &Environment| -> ProviderResult<()> {
                log.lock().unwrap().extend(commands);
                Ok(())
            },
            state_commands(&json!([{"do":"resume","undo":"pause"}])).unwrap(),
            Environment::new(),
            logger(),
        )
        .sharing(playback.clone())
    };
    let notify = |hook: &mut dyn SessionHooks, phase, resuming| {
        let mut decision = Decision::default();
        hook.event(
            &SessionEvent {
                stream: StreamInfo {
                    resuming,
                    ..stream_info()
                },
                phase,
            },
            &scope.context(),
            &mut decision,
        )
        .unwrap();
        decision.check_result(true).unwrap();
    };
    let mut owner = attach();
    let mut guest = attach();
    notify(&mut owner, Phase::Connected, false);
    notify(&mut guest, Phase::Connected, false);
    notify(&mut owner, Phase::Paused, false);
    let mut resumed = attach();
    notify(&mut resumed, Phase::Connected, true);
    notify(&mut guest, Phase::Paused, false);
    assert!(calls.lock().unwrap().is_empty());
    notify(&mut resumed, Phase::Paused, true);
    notify(&mut resumed, Phase::Ended, true);
    let mut next = attach();
    notify(&mut next, Phase::Connected, true);
    notify(&mut next, Phase::Ended, true);
    assert_eq!(*calls.lock().unwrap(), ["pause", "resume"]);
}

#[test]
fn the_last_input_hook_checks_translations_and_preserves_provider_outcomes() {
    use std::cell::Cell;
    use vibeshine_sdk::stream::{FeedbackHooks, GamepadFeedback, InputHooks, InputProvider};
    struct Sink(Arc<Mutex<Vec<InputEvent>>>);
    impl InputProvider for Sink {
        fn apply(&mut self, event: InputEvent, decision: &mut Decision) -> ProviderResult<()> {
            self.0.lock().unwrap().push(event);
            if matches!(event, InputEvent::PointerMove { dx: 0, .. }) {
                return Ok(()); // Missing acknowledgement must remain detectable.
            }
            decision.fulfill(Ok(()))
        }
        fn poll_feedback(&mut self, _: &mut Decision) -> ProviderResult<Vec<GamepadFeedback>> {
            panic!("controller feedback must not reach this provider")
        }
    }

    let grants = std::rc::Rc::new(Cell::new(Grants(VIEW | KEYBOARD)));
    let current = grants.clone();
    let mut apply = InputHooks::default();
    let mut feedback = FeedbackHooks::default();
    // Earlier hooks can translate keyboard input to pointer input.
    apply.push(|event, next, _| match event {
        InputEvent::Key { .. } => next.call(InputEvent::PointerMove { dx: 1, dy: 2 }),
        _ => next.call(event),
    });
    protect_input(&mut apply, &mut feedback, move || current.get(), logger());
    let output = Arc::new(Mutex::new(Vec::new()));
    let mut route = feedback.wrap(apply.wrap(Sink(output.clone())));
    let key = InputEvent::Key {
        usage: 4,
        pressed: true,
    };
    let mut decision = Decision::default();
    route.apply(key, &mut decision).unwrap();
    decision
        .check(Some(Disposition::Changed(FailureAction::Degrade)))
        .unwrap();
    assert!(output.lock().unwrap().is_empty());
    assert!(
        route
            .poll_feedback(&mut Decision::default())
            .unwrap()
            .is_empty()
    );
    grants.set(Grants(VIEW | MOUSE));
    let mut missing = Decision::default();
    route
        .apply(InputEvent::PointerMove { dx: 0, dy: 1 }, &mut missing)
        .unwrap();
    assert!(missing.check_result(true).is_err());
    let mut healthy = Decision::default();
    route.apply(key, &mut healthy).unwrap();
    healthy.check(Some(Disposition::Fulfilled)).unwrap();
    assert_eq!(output.lock().unwrap().len(), 2);
    grants.set(Grants(VIEW));
    route.apply(key, &mut Decision::default()).unwrap();
    assert_eq!(output.lock().unwrap().len(), 2);
    assert!(!grants.get().uses_input_provider());
    route.cleanup().unwrap();
}

// Exercise the normal router and TLS entry point with a failing log sink
// on both sides of the native provider boundary.
impl crate::Pairing {
    pub(crate) fn with_diagnostic_fixture(
        mut self,
        logger: Logger,
        provider: impl vibeshine_sdk::client::Protocol,
    ) -> Self {
        let source = super::provider::Source::native(&logger, provider).unwrap();
        let mut installed = super::Installed::install(
            &self,
            "example.diagnostic".into(),
            source,
            super::Role::Extension,
        )
        .unwrap();
        installed.logger = logger;
        self.protocol.install(installed).unwrap();
        self
    }
}
