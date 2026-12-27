use super::*;
use std::{collections::VecDeque, io, time::Duration};
use vibeshine::stream_layers::{CaptureLayer, VideoLayer};
use vibeshine_sdk::{
    encoder::{CpuFrame, CpuPlane, PixelFormat},
    lifecycle::contract::{self, Fixture},
    logging::Diagnostic,
    outcome::contract::{self as outcomes, Effect, Scenario},
    stream::{CaptureHooks, VideoProvider},
};

pub(super) enum BackendFixture {
    Lifecycle(Fixture),
    Frames(VecDeque<CaptureResult<Option<Picture>>>),
}

impl BackendFixture {
    pub(super) fn capture(&mut self) -> CaptureResult<Option<Picture>> {
        match self {
            Self::Lifecycle(fixture) => fixture
                .operate()
                .map(|()| None)
                .map_err(|_| CaptureError::new("fixture operation failed")),
            Self::Frames(frames) => frames.pop_front().expect("one entry per fixture poll"),
        }
    }

    pub(super) fn cleanup(&self) -> CleanupResult {
        match self {
            Self::Lifecycle(fixture) => fixture.cleanup(),
            Self::Frames(_) => Ok(()),
        }
    }
}

fn capture(backend: BackendFixture, logger: Logger) -> WindowsCapture {
    WindowsCapture {
        backend: Backend::Fixture(backend),
        format: CaptureFormat {
            width: 2,
            height: 2,
            input: FrameKind::Cpu(PixelFormat::Bgra8),
            adapter: None,
        },
        clock: PresentationClock(10_000_000),
        sequence: 0,
        replay: None,
        _desktop: None,
        _dpi: DpiScope {
            previous: None,
            logger: logger.clone(),
        },
        logger,
        last_degradation: None,
    }
}

fn pixel(value: u8) -> EncoderFrame {
    EncoderFrame::Cpu(CpuFrame {
        width: 2,
        height: 2,
        format: PixelFormat::Bgra8,
        color: Some(SDR_COLOR),
        sequence: 0,
        timestamp_ns: 1_000_000,
        bytes: vec![value; 16],
        planes: vec![CpuPlane {
            offset: 0,
            stride: 8,
        }],
    })
}

struct Video;

impl VideoProvider<EncoderFrame> for Video {
    type Output = u8;
    fn encode(
        &mut self,
        frame: EncoderFrame,
        decision: &mut Decision,
    ) -> ProviderResult<Option<u8>> {
        let EncoderFrame::Cpu(frame) = frame else {
            panic!("expected the CPU fixture frame");
        };
        frame.validate()?;
        Ok(decision.fulfill(Some(frame.bytes[0])))
    }
}

#[test]
fn windows_desktop_capture_lifecycle() {
    let video = VideoLayer::start(|| Ok(Video)).unwrap();
    contract::verify(Duration::from_millis(500), |fixture| {
        let capture = CaptureLayer::start_with_context(
            fixture.logger(),
            move |ctx| {
                fixture.prepare_with_cleanup_hook(&ctx)?;
                fixture.start()?;
                Ok(capture(
                    BackendFixture::Lifecycle(fixture),
                    ctx.logger().clone(),
                ))
            },
            &video,
        )
        .map_err(|err| err.to_string())?;
        capture
            .request_frame()
            .and_then(|receipt| receipt.wait())
            .map(|_| ())
            .map_err(|err| err.to_string())
    });
}

#[test]
fn windows_desktop_capture_outcomes_keep_confirmed_frames_and_recover() {
    let video = VideoLayer::start(|| Ok(Video)).unwrap();
    let (send, diagnostics) = std::sync::mpsc::channel();
    let logger = Logger::with_diagnostics(move |event| {
        if let Diagnostic::Warning(warning) = event {
            send.send(warning.clone()).unwrap();
        }
        Err(io::Error::other("fixture warning destination unavailable"))
    });
    let frame = || Picture {
        replay: false,
        frame: pixel(42),
        degraded: None,
    };
    let capture = CaptureLayer::start_with_context(
        logger,
        move |ctx| {
            let backend = BackendFixture::Frames(
                [
                    Ok(Some(frame())),
                    Ok(None),
                    Err(CaptureError::new("The desktop adapter became unavailable")),
                    Err(CaptureError::new("The desktop adapter became unavailable")),
                    Ok(Some(frame())),
                    Ok(Some(frame())),
                    Ok(Some(frame())),
                ]
                .into(),
            );
            let mut hooks = CaptureHooks::default();
            let mut call = 0;
            hooks.push(move |(), next, decision| {
                call += 1;
                match call {
                    3 => {
                        let original = next.call(());
                        assert!(original.is_err());
                        *decision = Decision::with_explanation(
                            Warning::new(
                                "Another capture route acquired a frame",
                                "The original desktop adapter became unavailable",
                                "The host delivers a frame from the fallback route.",
                            )
                            .for_operation("capture.frame", FailureAction::UseFallback),
                        );
                        Ok(Some(pixel(24)))
                    }
                    5 => Ok(None),
                    6 => {
                        let _ = next.call(())?;
                        Ok(None)
                    }
                    7 => {
                        let _ = next.call(())?;
                        *decision = Decision::with_explanation(
                            Warning::new(
                                "Capture operation failed",
                                "The capture adapter failed",
                                "No frame can be sent.",
                            )
                            .for_operation("capture.frame", FailureAction::FailOperation),
                        );
                        Ok(Some(pixel(42)))
                    }
                    _ => next.call(()),
                }
            });
            Ok(hooks.wrap(capture(backend, ctx.logger().clone())))
        },
        &video,
    )
    .unwrap();
    outcomes::verify_with_invalid_effects(
        outcomes::InvalidEffects {
            contradictory_disposition: Effect::Delivered,
            ..Default::default()
        },
        |scenario| {
            let result = capture.request_frame().unwrap().wait();
            let warnings: Vec<_> = diagnostics.try_iter().collect();
            if scenario == Scenario::Failed {
                assert!(
                    result
                        .as_ref()
                        .unwrap_err()
                        .to_string()
                        .contains("The desktop adapter became unavailable")
                );
                assert!(warnings.iter().any(|warning| warning.reason
                    == "The desktop adapter became unavailable"
                    && warning.outcome.contains("No frame is sent")));
            }
            let effect = match result {
                Ok(Some(24)) => Effect::Fallback,
                Ok(Some(42)) => Effect::Delivered,
                Ok(None) => Effect::Idle,
                Err(_) => Effect::Failed,
                Ok(Some(value)) => panic!("unexpected captured fixture pixel {value}"),
            };
            let violated = warnings.iter().any(|warning| {
                warning.operation == "capture.frame"
                    && warning.warning == "Plugin operation outcome violated its contract"
            });
            (effect, violated)
        },
    );
}

#[test]
fn qpc_capture_clock_matches_the_windows_monotonic_epoch() {
    assert_eq!(
        PresentationClock(10_000_000).nanos(10_000_001).unwrap(),
        1_000_000_100
    );
    assert!(PresentationClock(10_000_000).nanos(-1).is_err());
    let older = monotonic_us().unwrap();
    let current = PresentationClock::open().unwrap().now().unwrap() / 1_000;
    assert!(current >= older);
    assert!(monotonic_us().unwrap() >= current);
}

#[test]
fn desktop_capture_takes_and_restores_thread_dpi_context() {
    use windows::Win32::UI::HiDpi::AreDpiAwarenessContextsEqual;
    let logger = Logger::stderr("capture.dpi.test");
    // SAFETY: read the current test thread's context without changing process-wide settings.
    let previous = unsafe { GetThreadDpiAwarenessContext() };
    {
        let _scope = DpiScope::enter(&logger).unwrap();
        // SAFETY: Windows returns the effective context for this thread.
        let aware = unsafe { GetAwarenessFromDpiAwarenessContext(GetThreadDpiAwarenessContext()) };
        assert_eq!(aware, DPI_AWARENESS_PER_MONITOR_AWARE);
    }
    // SAFETY: compare the original context to the same thread's current context.
    assert!(
        unsafe { AreDpiAwarenessContextsEqual(previous, GetThreadDpiAwarenessContext()) }.as_bool()
    );
}

// Armed only by the single-process interactive receiver test after it decodes
// the first IDR. The faulty worker stays idle until the host retires it.
pub(crate) static STALL_NEXT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(super) fn simulate_stall(backend: &Backend) -> bool {
    thread_local! { static STALLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if matches!(backend, Backend::Fixture(_)) {
        return false;
    }
    STALLED.with(|stalled| {
        if STALL_NEXT.swap(false, std::sync::atomic::Ordering::SeqCst) {
            stalled.set(true);
        }
        stalled.get()
    })
}
