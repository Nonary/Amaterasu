//! Two approved workers share audio and input hook membership. Only the
//! provider holds the input grant. Verify no unauthorized layer invocation
//! occurs and that revoking the layer affects just its own operation.
use super::*;
use vibeshine_module_state::interfaces::{HookConfig, Participant};
use vibeshine_sdk::{
    encoder::{BitDepth, Chroma, Codec},
    session::{
        StreamInfo,
        processing::{AUDIO_PLAN, AudioPlan, INPUT_PLAN},
    },
};
use vibeshine_sdk_security::session::Subject;

const MIX: Method<StreamInfo, Option<AudioPlan>> = AUDIO_PLAN.method("fixture.audio", 1, 0, "mix");
const OTHER: Method<StreamInfo, Option<AudioPlan>> =
    AUDIO_PLAN.method("fixture.audio", 1, 0, "other");

const EXIT: Method<bool, ()> = Method::new("fixture.audio", 1, 0, "exit");

pub(super) fn serve(grants: &EffectiveGrants) -> Result<(), Error> {
    if grants.allows(WORKER_INTERFACE, WORKER_MAJOR, "input_plan") {
        let mut provider = Router::new(MIX.interface, 1, 0);
        for method in [MIX, OTHER] {
            provider.add(method, |caller, _, decision| {
                assert_eq!(caller, "builtin:moonlight");
                Ok(decision.fulfill(AudioPlan::new(50, 80)))
            })?;
        }
        provider.add(EXIT, |_, idle, decision| {
            if !idle {
                std::process::exit(17);
            }
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                std::process::exit(18);
            });
            decision.fulfill(Ok(()))
        })?;
        provider.publish()?;
    } else {
        let mut called = false;
        layer::wrap_method(MIX, 0, |caller, _, next, _, _| {
            assert_eq!(caller, "builtin:moonlight");
            assert!(!called, "denied request entered the layer");
            called = true;
            next.original()
        })?;
    }
    Ok(())
}

fn configured(db: &Database) -> Result<SessionInterfaces, Error> {
    let mut registry = session(db)?;
    for (hook, participants) in [
        (
            AUDIO_PLAN.name(),
            vec![Participant::method(MIX), Participant::method(OTHER)],
        ),
        (INPUT_PLAN.name(), vec![Participant::method(MIX)]),
    ] {
        registry.register_hook(HookConfig {
            name: hook.into(),
            participants,
            timeout_ms: 1000,
        })?;
    }
    Ok(registry)
}

pub(super) fn exercise(db: &Database) -> Result<(), Error> {
    let mut registry = configured(db)?;
    let channels = ["audio_plan", "input_plan"].map(|name| Operation {
        interface: WORKER_INTERFACE.into(),
        major: WORKER_MAJOR,
        operation: name.into(),
    });
    let provider = signed("plans.provider", &channels, &[])?;
    assert!(registry.register(&provider, MIX.interface, 1).is_err());
    decide(db, &review(db, ":plans.provider")?, Action::Approve, &[])?;
    registry.register(&provider, MIX.interface, 1)?;

    let layer = signed("plans.layer", &channels[..1], &channels[1..])?.with_session_scope(
        serde_json::from_value(json!({"clients":["client-a"],"seats":["primary"]}))?,
    )?;
    let attach = |registry: &mut SessionInterfaces| {
        registry.register_layer(
            &layer,
            MIX.interface,
            1,
            &[MIX.operation.into()],
            &WorkerMedia::default(),
        )
    };
    assert!(attach(&mut registry).is_err());
    let pending = review(db, ":plans.layer")?;
    assert!(pending.available.contains(&channels[1]));
    assert!(pending.scope.contains("primary"));
    let approved = decide(db, &pending, Action::Approve, &[])?;
    attach(&mut registry)?;

    let info = StreamInfo {
        session_id: 1,
        generation: 2,
        resuming: false,
        app_id: 41,
        width: 1280,
        height: 720,
        fps: 60,
        bitrate_bps: 2_000_000,
        codec: Codec::H264,
        bit_depth: BitDepth::Eight,
        chroma: Chroma::Yuv420,
        hdr_requested: false,
        audio: true,
        audio_duration_ms: 5,
        controller: true,
        haptics_pcm: false,
    };
    let subject = Subject {
        client: Some("client-a".into()),
        seat: Some("primary".into()),
    };
    let deadline = || Instant::now() + Duration::from_secs(2);
    {
        let grants = registry.hook_grants(INPUT_PLAN.name()).unwrap();
        let caller = registry.builtin_for_play(&grants, &info, &subject, deadline())?;
        assert!(matches!(
            INPUT_PLAN.broadcast(&caller, &info)?[0].reply,
            Err(InterfaceError::Denied)
        ));
        // The provider is eligible, but MIX's layer lacks input approval
        // and OTHER isn't registered for this hook.
        for method in [MIX, OTHER] {
            assert!(
                registry
                    .plan_lease_for_play(
                        INPUT_PLAN.name(),
                        method.interface,
                        1,
                        method.operation,
                        &info,
                        &subject
                    )
                    .is_none()
            );
        }
    }
    let (mixed, other) = {
        let grants = registry.hook_grants(AUDIO_PLAN.name()).unwrap();
        let wrong = registry.builtin("another", &grants)?;
        assert!(matches!(
            AUDIO_PLAN.broadcast(&wrong, &info)?[0].reply,
            Err(InterfaceError::Denied)
        ));
        // A worker wrapping only MIX must never receive another seat's
        // callback. OTHER still returns a plan for that same request.
        let missing = registry.builtin("moonlight", &grants)?;
        assert!(matches!(
            AUDIO_PLAN.broadcast(&missing, &info)?[0].reply,
            Err(InterfaceError::Denied)
        ));
        assert!(
            registry
                .plan_lease(AUDIO_PLAN.name(), MIX.interface, 1, MIX.operation)
                .is_none()
        );
        for other in [
            Subject {
                client: Some("client-b".into()),
                ..subject.clone()
            },
            Subject {
                seat: Some("viewer".into()),
                ..subject.clone()
            },
        ] {
            let caller = registry.builtin_for_play(&grants, &info, &other, deadline())?;
            let replies = AUDIO_PLAN.broadcast(&caller, &info)?;
            assert!(matches!(replies[0].reply, Err(InterfaceError::Denied)));
            assert_eq!(replies[1].value(), Some(&AudioPlan::new(50, 80)));
            assert!(
                registry
                    .plan_lease_for_play(
                        AUDIO_PLAN.name(),
                        MIX.interface,
                        1,
                        MIX.operation,
                        &info,
                        &other
                    )
                    .is_none()
            );
        }
        // The fixture layer rejects a second entry, so the positive
        // result also verifies that previous calls stopped before dispatch.
        let caller = registry.builtin_for_play(&grants, &info, &subject, deadline())?;
        // A session-scoped participant accepts the plan hook only.
        assert_eq!(MIX.call(&caller, &info), Err(InterfaceError::Denied));
        let stale = StreamInfo {
            generation: info.generation - 1,
            ..info
        };
        assert!(matches!(
            AUDIO_PLAN.broadcast(&caller, &stale)?[0].reply,
            Err(InterfaceError::Denied)
        ));
        let replies = AUDIO_PLAN.broadcast(&caller, &info)?;
        let lease = |i: usize| {
            let answer = &replies[i];
            assert_eq!(answer.value(), Some(&AudioPlan::new(50, 80)));
            registry
                .plan_lease_for_play(
                    AUDIO_PLAN.name(),
                    &answer.interface,
                    answer.major,
                    &answer.operation,
                    &info,
                    &subject,
                )
                .unwrap()
        };
        (lease(0), lease(1))
    };
    assert!(mixed.active() && other.active());
    let revoked = decide(db, &approved, Action::Revoke, &[])?;
    assert!(!mixed.active() && other.active());
    decide(db, &revoked, Action::Approve, &[])?;
    assert!(!mixed.active() && other.active());
    drop(registry);
    assert!(!other.active());

    // Reuse the same approval for fresh processes. An accepted plan must
    // expire on transport failure and on idle exit with no further calls.
    for idle in [false, true] {
        let mut graph = configured(db)?;
        graph.register(&provider, MIX.interface, 1)?;
        let mut grants = graph.hook_grants(AUDIO_PLAN.name()).unwrap();
        grants.push(Grant::method(EXIT));
        let caller = graph.builtin("moonlight", &grants)?;
        let replies = AUDIO_PLAN.broadcast(&caller, &info)?;
        assert_eq!(replies[1].value(), Some(&AudioPlan::new(50, 80)));
        let lease = graph
            .plan_lease(AUDIO_PLAN.name(), OTHER.interface, 1, OTHER.operation)
            .unwrap();
        assert!(lease.active() && !other.active());
        if idle {
            EXIT.call(&caller, &true)?;
            let limit = Instant::now() + Duration::from_secs(3);
            while lease.active() {
                assert!(Instant::now() < limit, "an exited provider kept its lease");
                std::thread::sleep(Duration::from_millis(10));
            }
        } else {
            assert_eq!(EXIT.call(&caller, &false), Err(InterfaceError::Unavailable));
            assert!(!lease.active());
        }
        assert!(
            graph
                .plan_lease(AUDIO_PLAN.name(), OTHER.interface, 1, OTHER.operation)
                .is_none()
        );
    }
    Ok(())
}
