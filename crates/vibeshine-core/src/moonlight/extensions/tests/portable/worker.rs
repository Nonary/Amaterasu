use super::*;
use vibeshine_sdk::stream::GAMEPAD_HAPTICS_BYTES;

fn pcm(sample: i16) -> GamepadFeedback {
    let mut bytes = Box::new([0; GAMEPAD_HAPTICS_BYTES]);
    for channel in bytes.as_chunks_mut::<2>().0 {
        *channel = sample.to_le_bytes();
    }
    GamepadFeedback {
        pad: 3,
        effect: GamepadEffect::HapticsPcm(bytes),
    }
}

#[test]
#[ignore = "requires a trusted portable bridge configured for the signed session_hooks worker"]
fn portable_signed_session_worker() {
    let path = plugin_path("VIBESHINE_TEST_PORTABLE_WORKER");
    let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
    let (phases, rx) = mpsc::channel();
    let pairing = Arc::into_inner(pairing).unwrap().with_session_hook_factory(
        &Logger::stderr("portable.worker"),
        move |_| {
            Ok(Observer {
                plugin: Listener::load_trusted(trusted_fixture(&path))?,
                phases,
                receipt: |_, phase| Ok(phase),
            })
        },
    );
    let (bindings, mut watch) = bind(&pairing.extensions, None);
    assert_eq!(
        bindings.bound.as_ref().unwrap().plan,
        StreamPlan {
            stick_deadzone: Some(2400),
            invert_right_y: Some(false),
            rumble_percent: Some(70),
            haptics_percent: Some(60),
            ..Default::default()
        }
    );
    watch.activate();
    watch.connected();
    assert_eq!(
        route(
            &bindings,
            state(-2400, 2401, -3200),
            vec![rumble(1000), pcm(-1000)]
        ),
        (state(0, 2401, -3200), vec![rumble(700), pcm(-600)])
    );
    drop((watch, bindings));
    // The stock worker increments its private counter on Connected. Wait
    // for the complete queue before closing its broker and checking state.
    let next = || rx.recv_timeout(Duration::from_secs(3)).unwrap();
    for expected in [
        Phase::Preparing,
        Phase::Activated,
        Phase::Connected,
        Phase::Ended,
    ] {
        assert_eq!(next(), Some(expected));
    }
    drop(pairing);
    assert_eq!(next(), None);
}
