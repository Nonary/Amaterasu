//! Opt-in Linux and Windows comparison. Only the endpoint is synthetic. The operator
//! graph, process launch, repeated callbacks, revocation and input mailbox
//! use the ordinary host paths. See the sibling signed plan fixture.
use super::*;
use std::hint::black_box;
use vibeshine::stream_layers::InputLayer;
use vibeshine_audio::AudioProcessing;
use vibeshine_sdk::stream::GAMEPAD_HAPTICS_BYTES;

const WARMUP: usize = 128;
const SAMPLES: usize = 2048;
const EVENTS: usize = 64;
const BLOCKS: usize = 16;
const WAIT: Duration = Duration::from_secs(1);

fn pointer(active: bool) -> InputEvent {
    let dx = if active { 9 } else { 12 };
    InputEvent::PointerMove { dx, dy: -dx }
}

pub(super) fn stick(pad: u8, active: bool) -> InputEvent {
    InputEvent::GamepadState {
        pad,
        active_mask: 3,
        buttons: 18,
        left_trigger: 19,
        right_trigger: 20,
        left_x: if active && pad == 0 { 0 } else { -2200 },
        left_y: 12000,
        right_x: 16000,
        right_y: i16::MIN,
    }
}

pub(super) fn effects(active: bool) -> Vec<GamepadFeedback> {
    let mut pcm = Box::new([0; GAMEPAD_HAPTICS_BYTES]);
    for sample in pcm.as_chunks_mut::<2>().0 {
        *sample = (if active { -2500i16 } else { -5000i16 }).to_le_bytes();
    }
    vec![
        GamepadFeedback {
            pad: 0,
            effect: GamepadEffect::Rumble {
                low: if active { 600 } else { 1000 },
                high: if active { 1200 } else { 2000 },
            },
        },
        GamepadFeedback {
            pad: 0,
            effect: GamepadEffect::HapticsPcm(pcm),
        },
        GamepadFeedback {
            pad: 1,
            effect: GamepadEffect::Rumble {
                low: 1000,
                high: 2000,
            },
        },
    ]
}

#[derive(Default, Clone)]
struct Recorder(Arc<Mutex<Option<InputEvent>>>);

impl InputProvider for Recorder {
    fn apply(&mut self, event: InputEvent, decision: &mut Decision) -> ProviderResult<()> {
        *self.0.lock().unwrap() = Some(event);
        decision.fulfill(Ok(()))
    }
    fn poll_feedback(&mut self, decision: &mut Decision) -> ProviderResult<Vec<GamepadFeedback>> {
        decision.fulfill(Ok(effects(false)))
    }
}

struct Route {
    direct: InputHooks,
    audio: Option<AudioProcessing>,
    worker: InputLayer,
    sink: Recorder,
    _scope: ProviderScope,
}

impl Route {
    fn open(bindings: Bindings) -> Self {
        let logger = Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into()));
        let scope = ProviderScope::new(logger.clone());
        let (direct, _) = bindings.input(
            &scope.context(),
            #[cfg(windows)]
            None,
        );
        scope.started();
        let audio = bindings.audio_processing(&logger);
        let sink = Recorder::default();
        let device = sink.clone();
        let worker = InputLayer::start_with_context(logger, move |ctx| {
            let (apply, feedback) = bindings.input(
                &ctx,
                #[cfg(windows)]
                None,
            );
            Ok(feedback.wrap(apply.wrap(device)))
        })
        .unwrap();
        Self {
            direct,
            audio,
            worker,
            sink,
            _scope: scope,
        }
    }

    fn batch(&mut self, event: InputEvent, expected: InputEvent) -> u128 {
        let mut out = [None; EVENTS];
        let start = Instant::now();
        for slot in &mut out {
            let mut decision = Decision::default();
            self.direct
                .run(black_box(event), &mut decision, Result::is_ok, |e, d| {
                    *slot = Some(e);
                    d.fulfill(Ok(()))
                })
                .unwrap();
            black_box(decision);
        }
        let ns = start.elapsed().as_nanos();
        assert_eq!(out, [Some(expected); EVENTS]);
        ns
    }

    fn sample(&mut self, active: bool) -> [u128; 5] {
        let pointer_ns = self.batch(pointer(false), pointer(active));
        let stick_ns = self.batch(stick(0, false), stick(0, active));
        let mut pcm = [[[10000i16, -10000i16]; 240]; BLOCKS];
        let start = Instant::now();
        for packet in &mut pcm {
            if let Some(audio) = black_box(&mut self.audio) {
                audio.apply(black_box(packet));
            }
        }
        let audio_ns = start.elapsed().as_nanos();
        let left = if active { 5000 } else { 10000 };
        assert!(pcm.iter().flatten().all(|frame| *frame == [left, -10000]));

        let start = Instant::now();
        self.worker
            .submit(stick(0, false))
            .unwrap()
            .wait_timeout(WAIT)
            .unwrap();
        let ack_ns = start.elapsed().as_nanos();
        assert_eq!(self.sink.0.lock().unwrap().take(), Some(stick(0, active)));

        let start = Instant::now();
        let feedback = self
            .worker
            .poll_feedback()
            .unwrap()
            .wait_timeout(WAIT)
            .unwrap();
        let feedback_ns = start.elapsed().as_nanos();
        assert_eq!(feedback, effects(active));
        [pointer_ns, stick_ns, audio_ns, ack_ns, feedback_ns]
    }
}

fn paired(off: &mut Route, candidate: &mut Route, active: bool) -> Vec<[[u128; 5]; 2]> {
    let mut results = Vec::with_capacity(SAMPLES);
    for i in 0..WARMUP + SAMPLES {
        let pair = if i % 2 == 0 {
            [off.sample(false), candidate.sample(active)]
        } else {
            let b = candidate.sample(active);
            [off.sample(false), b]
        };
        if i >= WARMUP {
            results.push(pair);
        }
    }
    results
}

#[test]
#[ignore = "release-only signed processing comparison, requires VIBESHINE_TEST_PROCESSING_WORKER"]
fn signed_processing_latency() {
    let (bindings, revoke, setup) = super::processing::signed_bindings();
    let mut off = Route::open(Bindings::default());
    let mut active = Route::open(bindings);
    assert!(off.audio.is_none() && off.direct.is_empty());
    assert!(active.audio.is_some() && !active.direct.is_empty());
    active.batch(stick(1, false), stick(1, false));
    let enabled = paired(&mut off, &mut active, true);
    let start = Instant::now();
    revoke();
    let revoke_ns = start.elapsed().as_nanos();
    // No re-open or rebind. Check the first dispatch separately, including
    // any one-time warning about the grant being withdrawn.
    let first_revoked = active.sample(false);
    let revoked = paired(&mut off, &mut active, false);
    println!(
        "PROCESSING {}",
        serde_json::json!({
            "columns":["pointer", "stick", "stereo_5ms", "worker_stick", "worker_feedback"],
            "batch":[EVENTS, EVENTS, BLOCKS, 1, 1],
            "warmup": WARMUP, "samples": SAMPLES,
            "backend": setup.isolation.backend, "active_workers": setup.isolation.active,
            "debug_assertions": cfg!(debug_assertions),
            "play_setup_ns": setup.pairs, "enabled_ns": enabled, "revoked_ns": revoked,
            "revoke_ns": revoke_ns, "first_revoked_ns": first_revoked,
        })
    );
}
