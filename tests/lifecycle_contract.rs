use std::time::{Duration, Instant};
use streaming_host_sdk::{
    audio::AudioHooks,
    encoder::{BitDepth, Chroma, Codec},
    lifecycle::{
        ProviderContext,
        contract::{self, Fixture},
    },
    session::{Phase, SessionEvent, SessionHooks, StreamInfo, StreamPlan},
    stream::{
        CaptureHooks, CaptureProvider, FeedbackHooks, GamepadEffect, GamepadFeedback, InputEvent,
        InputHooks, InputProvider, ProviderResult, VideoHooks, VideoProvider,
    },
};
use vibeshine::stream_layers::{CaptureLayer, InputLayer, LayerError, SessionLayer, VideoLayer};

// The host grace is 250 ms. Leave room for dispatch and scheduler latency.
const BUDGET: Duration = Duration::from_millis(500);

struct Device(Fixture);

impl Device {
    fn open(ctx: ProviderContext, fixture: Fixture) -> ProviderResult<Self> {
        fixture.prepare_with_cleanup_hook(&ctx)?;
        fixture.start()?;
        Ok(Self(fixture))
    }
}

impl InputProvider for Device {
    fn cleanup(&mut self) -> streaming_host_sdk::lifecycle::CleanupResult {
        self.0.cleanup()
    }
    fn apply(
        &mut self,
        _: InputEvent,
        decision: &mut streaming_host_sdk::outcome::Decision,
    ) -> ProviderResult<()> {
        *decision = streaming_host_sdk::outcome::Decision::fulfilled();
        Ok(self.0.operate()?)
    }
    fn poll_feedback(
        &mut self,
        decision: &mut streaming_host_sdk::outcome::Decision,
    ) -> ProviderResult<Vec<GamepadFeedback>> {
        self.0.operate()?;
        decision.fulfill(Ok(vec![GamepadFeedback {
            pad: 2,
            effect: GamepadEffect::Lightbar([1, 2, 3]),
        }]))
    }
}

impl CaptureProvider for Device {
    type Frame = u8;
    fn cleanup(&mut self) -> streaming_host_sdk::lifecycle::CleanupResult {
        self.0.cleanup()
    }
    fn capture(
        &mut self,
        decision: &mut streaming_host_sdk::outcome::Decision,
    ) -> ProviderResult<Option<u8>> {
        self.0.operate()?;
        *decision = streaming_host_sdk::outcome::Decision::fulfilled();
        Ok(Some(42))
    }
}

impl VideoProvider<u8> for Device {
    type Output = u8;
    fn cleanup(&mut self) -> streaming_host_sdk::lifecycle::CleanupResult {
        self.0.cleanup()
    }
    fn encode(
        &mut self,
        frame: u8,
        decision: &mut streaming_host_sdk::outcome::Decision,
    ) -> ProviderResult<Option<u8>> {
        self.0.operate()?;
        *decision = streaming_host_sdk::outcome::Decision::fulfilled();
        Ok(Some(frame))
    }
}

const STREAM: StreamInfo = StreamInfo {
    session_id: 22,
    generation: 23,
    resuming: true,
    app_id: 1,
    width: 1920,
    height: 1080,
    fps: 60,
    bitrate_bps: 10_000_000,
    codec: Codec::H264,
    bit_depth: BitDepth::Eight,
    chroma: Chroma::Yuv420,
    hdr_requested: false,
    audio: true,
    audio_duration_ms: 5,
    controller: true,
    haptics_pcm: false,
};

const CONNECTED: SessionEvent = SessionEvent {
    phase: Phase::Connected,
    stream: STREAM,
};

impl SessionHooks for Device {
    fn cleanup(&mut self) -> streaming_host_sdk::lifecycle::CleanupResult {
        self.0.cleanup()
    }

    fn prepare(
        &mut self,
        info: &StreamInfo,
        _: &ProviderContext,
        decision: &mut streaming_host_sdk::outcome::Decision,
    ) -> ProviderResult<StreamPlan> {
        assert_eq!(*info, STREAM);
        self.0.operate()?;
        decision.fulfill(Ok(StreamPlan {
            rumble_percent: Some(35),
            ..Default::default()
        }))
    }

    fn event(
        &mut self,
        event: &SessionEvent,
        _: &ProviderContext,
        decision: &mut streaming_host_sdk::outcome::Decision,
    ) -> ProviderResult<()> {
        assert_eq!(*event, CONNECTED);
        self.0.operate()?;
        decision.fulfill(Ok(()))
    }
}

#[test]
fn session_plans_and_events_use_supervised_provider_lifetimes() {
    check(|fixture| {
        let layer =
            SessionLayer::start_with_context(fixture.logger(), |ctx| Device::open(ctx, fixture))?;
        let plan = layer
            .prepare(STREAM, Instant::now() + Duration::from_secs(1))?
            .wait()?;
        assert_eq!(plan.rumble_percent, Some(35));
        Ok(())
    });
    check(|fixture| {
        let layer =
            SessionLayer::start_with_context(fixture.logger(), |ctx| Device::open(ctx, fixture))?;
        layer.notify(CONNECTED)?.wait()
    });
}

struct Pass;
impl VideoProvider<u8> for Pass {
    type Output = u8;
    fn encode(
        &mut self,
        frame: u8,
        decision: &mut streaming_host_sdk::outcome::Decision,
    ) -> ProviderResult<Option<u8>> {
        *decision = streaming_host_sdk::outcome::Decision::fulfilled();
        Ok(Some(frame))
    }
}

fn check(run: impl Fn(Fixture) -> Result<(), LayerError>) {
    contract::verify(BUDGET, |fixture| run(fixture).map_err(|e| e.to_string()))
}

const EVENT: InputEvent = InputEvent::PointerMove { dx: 1, dy: 0 };

#[test]
fn input_feedback_keeps_observed_effects_and_recovers_after_missing_idle_outcome() {
    use streaming_host_sdk::{logging::Logger, outcome::Decision};

    struct Feedback(u8);
    impl InputProvider for Feedback {
        fn apply(&mut self, _: InputEvent, decision: &mut Decision) -> ProviderResult<()> {
            decision.fulfill(());
            Ok(())
        }

        fn poll_feedback(
            &mut self,
            decision: &mut Decision,
        ) -> ProviderResult<Vec<GamepadFeedback>> {
            self.0 += 1;
            match self.0 {
                1 => Ok(Vec::new()),
                2 => Ok(vec![GamepadFeedback {
                    pad: 3,
                    effect: GamepadEffect::Rumble {
                        low: 500,
                        high: 900,
                    },
                }]),
                _ => {
                    decision.fulfill(());
                    Ok(Vec::new())
                }
            }
        }
    }

    let logger = Logger::stderr("gamepad feedback");
    let worker = InputLayer::start_with_context(logger, |_| {
        let mut hooks = FeedbackHooks::default();
        hooks.push(|(), next, _| {
            let mut messages = next.call(())?;
            for message in &mut messages {
                message.effect.attenuate(50, 100);
            }
            Ok(messages)
        });
        Ok(hooks.wrap(InputHooks::default().wrap(Feedback(0))))
    })
    .unwrap();
    assert!(worker.poll_feedback().unwrap().wait().is_err());
    assert_eq!(
        worker.poll_feedback().unwrap().wait().unwrap(),
        [GamepadFeedback {
            pad: 3,
            effect: GamepadEffect::Rumble {
                low: 250,
                high: 450
            }
        },]
    );
    assert!(worker.poll_feedback().unwrap().wait().unwrap().is_empty());
    worker.submit(EVENT).unwrap().wait().unwrap();
}

#[test]
fn feedback_wrappers_and_callback_lifecycle() {
    check(|fixture| {
        let input = InputLayer::start_with_context(fixture.logger(), move |ctx| {
            let mut hooks = FeedbackHooks::default();
            hooks.after(|batch| {
                if let Ok(messages) = batch {
                    assert_eq!(messages.len(), 1);
                }
            });
            Ok(hooks.wrap(InputHooks::default().wrap(Device::open(ctx, fixture)?)))
        })?;
        assert_eq!(input.poll_feedback()?.wait()?[0].pad, 2);
        Ok(())
    });
    check(|fixture| {
        let input = InputLayer::start_with_context(fixture.logger(), move |ctx| {
            fixture.prepare(&ctx)?;
            fixture.start()?;
            let mut hooks = FeedbackHooks::default();
            hooks.push(move |(), next, _| {
                fixture.operate()?;
                next.call(())
            });
            struct Sink;
            impl InputProvider for Sink {
                fn apply(
                    &mut self,
                    _: InputEvent,
                    decision: &mut streaming_host_sdk::outcome::Decision,
                ) -> ProviderResult<()> {
                    decision.fulfill(Ok(()))
                }
            }
            Ok(hooks.wrap(Sink))
        })?;
        assert!(input.poll_feedback()?.wait()?.is_empty());
        Ok(())
    });
}

#[test]
fn input_and_input_wrappers() {
    check(|fixture| {
        let input =
            InputLayer::start_with_context(fixture.logger(), |ctx| Device::open(ctx, fixture))?;
        input.submit(EVENT)?.wait()
    });
    check(|fixture| {
        let input = InputLayer::start_with_context(fixture.logger(), move |ctx| {
            Ok(InputHooks::default().wrap(Device::open(ctx, fixture)?))
        })?;
        input.submit(EVENT)?.wait()
    });
    check(|fixture| {
        let input = InputLayer::start_with_context(fixture.logger(), move |ctx| {
            fixture.prepare(&ctx)?;
            fixture.start()?;
            let mut hooks = InputHooks::default();
            hooks.push(move |event, next, _decision| {
                fixture.operate()?;
                next.call(event)
            });
            struct Sink;
            impl InputProvider for Sink {
                fn apply(
                    &mut self,
                    _: InputEvent,
                    decision: &mut streaming_host_sdk::outcome::Decision,
                ) -> ProviderResult<()> {
                    *decision = streaming_host_sdk::outcome::Decision::fulfilled();
                    Ok(())
                }
            }
            Ok(hooks.wrap(Sink))
        })?;
        input.submit(EVENT)?.wait()
    });
}

#[test]
fn capture_and_capture_wrappers() {
    let video = VideoLayer::start(|| Ok(Pass)).unwrap();
    check(|fixture| {
        let capture = CaptureLayer::start_with_context(
            fixture.logger(),
            move |ctx| Ok(CaptureHooks::default().wrap(Device::open(ctx, fixture)?)),
            &video,
        )?;
        assert_eq!(capture.request_frame()?.wait()?, Some(42));
        Ok(())
    });
    check(|fixture| {
        let capture = CaptureLayer::start_with_context(
            fixture.logger(),
            |ctx| Device::open(ctx, fixture),
            &video,
        )?;
        assert_eq!(capture.request_frame()?.wait()?, Some(42));
        Ok(())
    });
    check(|fixture| {
        let capture = CaptureLayer::start_with_context(
            fixture.logger(),
            move |ctx| {
                fixture.prepare(&ctx)?;
                fixture.start()?;
                let mut hooks = CaptureHooks::default();
                hooks.push(move |(), next, _decision| {
                    fixture.operate()?;
                    next.call(())
                });
                struct Source;
                impl CaptureProvider for Source {
                    type Frame = u8;
                    fn capture(
                        &mut self,
                        decision: &mut streaming_host_sdk::outcome::Decision,
                    ) -> ProviderResult<Option<u8>> {
                        *decision = streaming_host_sdk::outcome::Decision::fulfilled();
                        Ok(Some(7))
                    }
                }
                Ok(hooks.wrap(Source))
            },
            &video,
        )?;
        assert_eq!(capture.request_frame()?.wait()?, Some(7));
        Ok(())
    });
}

#[test]
fn video_and_video_wrappers() {
    check(|fixture| {
        let video =
            VideoLayer::start_with_context(fixture.logger(), |ctx| Device::open(ctx, fixture))?;
        assert_eq!(video.encode(3)?.wait()?, Some(3));
        Ok(())
    });
    check(|fixture| {
        let video = VideoLayer::start_with_context(fixture.logger(), move |ctx| {
            Ok(VideoHooks::default().wrap(Device::open(ctx, fixture)?))
        })?;
        assert_eq!(video.encode(3)?.wait()?, Some(3));
        Ok(())
    });
    check(|fixture| {
        let video = VideoLayer::start_with_context(fixture.logger(), move |ctx| {
            fixture.prepare(&ctx)?;
            fixture.start()?;
            let mut hooks = VideoHooks::default();
            hooks.push(move |frame, next, _decision| {
                fixture.operate()?;
                next.call(frame)
            });
            Ok(hooks.wrap(Pass))
        })?;
        assert_eq!(video.encode(5)?.wait()?, Some(5));
        Ok(())
    });
}

#[test]
fn feature_outcomes_through_native_providers_and_wrappers() {
    use std::sync::{Arc, Mutex};
    use streaming_host_sdk::{
        logging::{Diagnostic, FailureAction, Logger, Warning},
        outcome::{
            Decision,
            contract::{Effect, InvalidEffects, Scenario, verify_with_invalid_effects},
        },
    };

    #[derive(Clone)]
    struct Device {
        scenario: Arc<Mutex<Scenario>>,
        logger: Logger,
        applied_input: Arc<Mutex<Option<u8>>>,
    }
    impl Device {
        fn perform(&self, decision: &mut Decision) -> ProviderResult<Option<u8>> {
            match *self.scenario.lock().unwrap() {
                Scenario::Fulfilled | Scenario::Recovery => {
                    *decision = Decision::fulfilled();
                    Ok(Some(1))
                }
                Scenario::Idle => {
                    *decision = Decision::fulfilled();
                    Ok(None)
                }
                Scenario::ExplainedFallback => {
                    *decision = Decision::explained(
                        &self.logger,
                        Warning::new(
                            "Primary device unavailable",
                            "Device disconnected",
                            "The secondary device supplies this request.",
                        )
                        .for_operation("device.perform", FailureAction::UseFallback),
                    );
                    Ok(Some(2))
                }
                Scenario::Failed => {
                    *decision = Decision::explained(
                        &self.logger,
                        Warning::new(
                            "Device unavailable",
                            "Both devices disconnected",
                            "The provider returns a local failure.",
                        )
                        .for_operation("device.perform", FailureAction::FailOperation),
                    );
                    Err(std::io::Error::other("fixture failure").into())
                }
                Scenario::Unanswered => Ok(Some(1)),
                Scenario::UnexplainedFallback => {
                    let _ = self.logger.log_warning(
                        "Unrelated notification",
                        "Another device disconnected",
                        "Other device unavailable.",
                    );
                    *decision = Decision::explained(
                        &self.logger,
                        Warning::new(
                            "Primary device unavailable",
                            "",
                            "The secondary device supplies this request.",
                        )
                        .for_operation("device.perform", FailureAction::UseFallback),
                    );
                    Ok(Some(2))
                }
                Scenario::ContradictoryDisposition => {
                    *decision = Decision::explained(
                        &self.logger,
                        Warning::new(
                            "Device unavailable",
                            "Both devices disconnected",
                            "The provider returns a local failure.",
                        )
                        .for_operation("device.perform", FailureAction::FailOperation),
                    );
                    Ok(Some(1))
                }
            }
        }
    }
    impl VideoProvider<u8> for Device {
        type Output = u8;
        fn encode(&mut self, _: u8, decision: &mut Decision) -> ProviderResult<Option<u8>> {
            self.perform(decision)
        }
    }
    impl CaptureProvider for Device {
        type Frame = u8;
        fn capture(&mut self, decision: &mut Decision) -> ProviderResult<Option<u8>> {
            self.perform(decision)
        }
    }
    impl InputProvider for Device {
        fn apply(&mut self, _: InputEvent, decision: &mut Decision) -> ProviderResult<()> {
            *self.applied_input.lock().unwrap() = self.perform(decision)?;
            Ok(())
        }

        fn poll_feedback(
            &mut self,
            decision: &mut Decision,
        ) -> ProviderResult<Vec<GamepadFeedback>> {
            Ok(self
                .perform(decision)?
                .into_iter()
                .map(|value| GamepadFeedback {
                    pad: value,
                    effect: GamepadEffect::Lightbar([1, 2, 3]),
                })
                .collect())
        }
    }
    impl SessionHooks for Device {
        fn prepare(
            &mut self,
            _: &StreamInfo,
            _: &ProviderContext,
            decision: &mut Decision,
        ) -> ProviderResult<StreamPlan> {
            Ok(StreamPlan {
                rumble_percent: self.perform(decision)?,
                ..Default::default()
            })
        }

        fn event(
            &mut self,
            _: &SessionEvent,
            _: &ProviderContext,
            decision: &mut Decision,
        ) -> ProviderResult<()> {
            *self.applied_input.lock().unwrap() = self.perform(decision)?;
            Ok(())
        }
    }
    let scenario = Arc::new(Mutex::new(Scenario::Fulfilled));
    let records = Arc::new(Mutex::new(Vec::new()));
    let sink = records.clone();
    let logger = Logger::with_diagnostics(move |event| {
        if let Diagnostic::Warning(w) = event {
            sink.lock().unwrap().push(w.clone());
        }
        Ok(())
    });
    let applied_input = Arc::new(Mutex::new(None));
    let warning_attempts = Arc::new(Mutex::new(Vec::new()));
    let device = Device {
        scenario: scenario.clone(),
        logger: Logger::with_diagnostics({
            let warning_attempts = warning_attempts.clone();
            move |event| {
                if let Diagnostic::Warning(w) = event {
                    warning_attempts.lock().unwrap().push(w.clone());
                }
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
        }),
        applied_input: applied_input.clone(),
    };
    let session = SessionLayer::start_with_context(logger.clone(), {
        let device = device.clone();
        move |_| Ok(device)
    })
    .unwrap();
    let input = InputLayer::start_with_context(logger.clone(), {
        let device = device.clone();
        move |_| {
            let mut hooks = InputHooks::default();
            hooks.push(|event, next, _| next.call(event));
            let mut feedback = FeedbackHooks::default();
            feedback.push(|(), next, _| next.call(()));
            Ok(feedback.wrap(hooks.wrap(device)))
        }
    })
    .unwrap();
    let video = VideoLayer::start_with_context(logger.clone(), {
        let device = device.clone();
        move |_| {
            let mut hooks = VideoHooks::default();
            hooks.push(|frame, next, _| next.call(frame));
            Ok(hooks.wrap(device))
        }
    })
    .unwrap();
    let pass = VideoLayer::start(|| Ok(Pass)).unwrap();
    let capture = CaptureLayer::start_with_context(
        logger,
        move |_| {
            let mut hooks = CaptureHooks::default();
            hooks.push(|(), next, _| next.call(()));
            Ok(hooks.wrap(device))
        },
        &pass,
    )
    .unwrap();
    for operation in [
        "session.prepare",
        "session.event",
        "input.apply",
        "input.feedback",
        "video.encode",
        "capture.frame",
    ] {
        let invalid = if matches!(
            operation,
            "input.apply" | "session.prepare" | "session.event"
        ) {
            InvalidEffects::default()
        } else {
            InvalidEffects {
                unanswered: Effect::Delivered,
                unexplained_fallback: Effect::Fallback,
                contradictory_disposition: Effect::Delivered,
            }
        };
        verify_with_invalid_effects(invalid, |case| {
            records.lock().unwrap().clear();
            warning_attempts.lock().unwrap().clear();
            *scenario.lock().unwrap() = case;
            let result = match operation {
                "session.prepare" => session
                    .prepare(STREAM, Instant::now() + Duration::from_secs(1))
                    .unwrap()
                    .wait()
                    .map(|plan| plan.rumble_percent),
                "session.event" => session
                    .notify(CONNECTED)
                    .unwrap()
                    .wait()
                    .map(|()| *applied_input.lock().unwrap()),
                "input.apply" => input
                    .submit(EVENT)
                    .unwrap()
                    .wait()
                    .map(|()| *applied_input.lock().unwrap()),
                "input.feedback" => input
                    .poll_feedback()
                    .unwrap()
                    .wait()
                    .map(|messages| messages.first().map(|message| message.pad)),
                "capture.frame" => capture.request_frame().unwrap().wait(),
                _ => video.encode(42).unwrap().wait(),
            };
            let records = records.lock().unwrap();
            let violation = records.iter().any(|w| {
                w.operation == operation
                    && w.warning == "Plugin operation outcome violated its contract"
            });
            if case == Scenario::ExplainedFallback {
                assert!(warning_attempts.lock().unwrap().iter().any(|w| {
                    w.reason == "Device disconnected"
                        && w.action == FailureAction::UseFallback
                        && w.outcome == "The secondary device supplies this request."
                }));
                assert!(records.is_empty());
            }
            if case == Scenario::UnexplainedFallback {
                assert!(records.iter().any(|w| {
                    w.operation == operation
                        && w.reason == "The changed outcome has no reason or effect"
                }));
            }
            let effect = match result {
                Ok(Some(1)) => Effect::Delivered,
                Ok(Some(2)) => Effect::Fallback,
                Ok(None) => Effect::Idle,
                Err(_) => Effect::Failed,
                other => panic!("unexpected output {other:?}"),
            };
            (effect, violation)
        });
    }
}

impl streaming_host_sdk::audio::AudioStream for Device {
    fn cleanup(&mut self) -> streaming_host_sdk::lifecycle::CleanupResult {
        self.0.cleanup()
    }
    fn next_packet(
        &mut self,
        _: Duration,
        decision: &mut streaming_host_sdk::outcome::Decision,
    ) -> std::io::Result<Option<streaming_host_sdk::audio::AudioPacket>> {
        self.0.operate()?;
        *decision = streaming_host_sdk::outcome::Decision::fulfilled();
        Ok(Some(streaming_host_sdk::audio::AudioPacket {
            sequence: 0,
            data: vec![1],
        }))
    }
}

#[test]
fn audio_provider_lifecycle() {
    check(|fixture| {
        let audio =
            vibeshine::stream_layers::AudioLayer::start_with_context(fixture.logger(), |ctx| {
                Device::open(ctx, fixture)
            })?;
        assert_eq!(
            audio.request_packet(Duration::ZERO)?.wait()?.unwrap().data,
            vec![1]
        );
        Ok(())
    });
}

#[test]
fn audio_hook_lifecycle() {
    use vibeshine::stream_layers::AudioLayer;
    check(|fixture| {
        let audio = AudioLayer::start_with_context(fixture.logger(), move |ctx| {
            let mut hooks = AudioHooks::default();
            hooks.after(|packet| {
                if let Ok(Some(packet)) = packet {
                    assert_eq!(packet.sequence, 0);
                }
            });
            Ok(hooks.wrap(Device::open(ctx, fixture)?))
        })?;
        assert_eq!(
            audio.request_packet(Duration::ZERO)?.wait()?.unwrap().data,
            [1]
        );
        Ok(())
    });
    check(|fixture| {
        let audio = AudioLayer::start_with_context(fixture.logger(), move |ctx| {
            fixture.prepare(&ctx)?;
            fixture.start()?;
            let mut hooks = AudioHooks::default();
            hooks.push(move |_, next, _| {
                fixture.operate()?;
                next.call(Duration::MAX)
            });
            struct Silent;
            impl streaming_host_sdk::audio::AudioStream for Silent {
                fn next_packet(
                    &mut self,
                    timeout: Duration,
                    decision: &mut streaming_host_sdk::outcome::Decision,
                ) -> std::io::Result<Option<streaming_host_sdk::audio::AudioPacket>>
                {
                    assert_eq!(timeout, Duration::ZERO);
                    decision.fulfill(Ok(None))
                }
            }
            Ok(hooks.wrap(Silent))
        })?;
        assert!(audio.request_packet(Duration::ZERO)?.wait()?.is_none());
        Ok(())
    });
}

#[test]
fn audio_provider_outcomes_survive_diagnostic_failure_and_recover() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use streaming_host_sdk::{
        audio::{AudioPacket, AudioStream},
        logging::{Diagnostic, FailureAction, Logger, Warning},
        outcome::{
            Decision,
            contract::{self, Effect, InvalidEffects, Scenario},
        },
    };
    struct Script(Scenario);
    impl AudioStream for Script {
        fn next_packet(
            &mut self,
            _: Duration,
            decision: &mut Decision,
        ) -> std::io::Result<Option<AudioPacket>> {
            use Scenario::*;
            *decision = match self.0 {
                Fulfilled | Idle | Recovery => Decision::fulfilled(),
                ExplainedFallback => Decision::with_explanation(
                    Warning::new(
                        "audio fallback",
                        "monitor unavailable",
                        "alternate audio is used",
                    )
                    .for_operation("audio.capture", FailureAction::UseFallback),
                ),
                Failed | ContradictoryDisposition => Decision::with_explanation(
                    Warning::new(
                        "audio failed",
                        "monitor unavailable",
                        "audio operation failed",
                    )
                    .for_operation("audio.capture", FailureAction::FailOperation),
                ),
                Unanswered => Decision::default(),
                UnexplainedFallback => Decision::with_explanation(
                    Warning::new("audio fallback", "", "")
                        .for_operation("audio.capture", FailureAction::UseFallback),
                ),
            };
            match self.0 {
                Idle => Ok(None),
                Failed => Err(std::io::Error::other("original failure")),
                _ => Ok(Some(AudioPacket {
                    sequence: 4,
                    data: vec![1],
                })),
            }
        }
    }
    contract::verify_with_invalid_effects(
        InvalidEffects {
            unanswered: Effect::Delivered,
            unexplained_fallback: Effect::Delivered,
            contradictory_disposition: Effect::Delivered,
        },
        |scenario| {
            let seen = Arc::new(AtomicBool::new(false));
            let observed = seen.clone();
            let logger = Logger::with_diagnostics(move |diagnostic| {
                if matches!(diagnostic, Diagnostic::Warning(_)) {
                    observed.store(true, Ordering::SeqCst);
                }
                Err(std::io::Error::other("sink unavailable"))
            });
            let layer =
                vibeshine::stream_layers::AudioLayer::start_with_context(logger, move |_| {
                    let mut hooks = AudioHooks::default();
                    hooks.push(|wait, next, _| next.call(wait));
                    Ok(hooks.wrap(Script(scenario)))
                })
                .unwrap();
            let effect = match layer.request_packet(Duration::ZERO).unwrap().wait() {
                Ok(None) => Effect::Idle,
                Ok(Some(packet)) => {
                    assert_eq!(packet.sequence, 4);
                    if scenario == Scenario::ExplainedFallback {
                        Effect::Fallback
                    } else {
                        Effect::Delivered
                    }
                }
                Err(error) => {
                    assert!(error.to_string().contains("original failure"));
                    Effect::Failed
                }
            };
            (effect, seen.load(Ordering::SeqCst))
        },
    );
}

#[test]
fn stalled_audio_operation_does_not_block_replacement() {
    use std::sync::mpsc;
    use streaming_host_sdk::{
        audio::{AudioPacket, AudioStream},
        logging::Logger,
        outcome::Decision,
    };
    struct Blocking {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    }
    impl AudioStream for Blocking {
        fn next_packet(
            &mut self,
            _: Duration,
            decision: &mut Decision,
        ) -> std::io::Result<Option<AudioPacket>> {
            self.entered.send(()).unwrap();
            self.release.recv().unwrap();
            *decision = Decision::fulfilled();
            Ok(Some(AudioPacket {
                sequence: 7,
                data: vec![1],
            }))
        }
    }
    struct Healthy;
    impl AudioStream for Healthy {
        fn next_packet(
            &mut self,
            _: Duration,
            decision: &mut Decision,
        ) -> std::io::Result<Option<AudioPacket>> {
            *decision = Decision::fulfilled();
            Ok(Some(AudioPacket {
                sequence: 0,
                data: vec![2],
            }))
        }
    }
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let old = vibeshine::stream_layers::AudioLayer::start_with_context(
        Logger::stderr("audio-stall-test"),
        move |_| {
            Ok(Blocking {
                entered: entered_tx,
                release: release_rx,
            })
        },
    )
    .unwrap();
    let pending = old.request_packet(Duration::ZERO).unwrap();
    entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    let started = std::time::Instant::now();
    drop(old);
    assert!(started.elapsed() < Duration::from_millis(500));
    let replacement = vibeshine::stream_layers::AudioLayer::start_with_context(
        Logger::stderr("audio-retry-test"),
        |_| Ok(Healthy),
    )
    .unwrap();
    assert_eq!(
        replacement
            .request_packet(Duration::ZERO)
            .unwrap()
            .wait()
            .unwrap()
            .unwrap()
            .data,
        vec![2]
    );
    release_tx.send(()).unwrap();
    assert_eq!(
        pending
            .wait_timeout(Duration::from_secs(1))
            .unwrap()
            .unwrap()
            .sequence,
        7
    );
}
