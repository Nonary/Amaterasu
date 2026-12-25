//! Exercise the same worker and selector with and without a real display.
use super::*;
use crate::{Pairing, tests::Database};
use std::sync::Arc;
use std::{
    io,
    num::NonZeroUsize,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};
use vibeshine::stream_layers::{CaptureLayer, LayerError, VideoLayer};
use vibeshine::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog, encoder::EncoderRegistry};
use vibeshine_module_state::operation::{self, Next};
use vibeshine_sdk::{
    encoder::{Codec, PixelFormat},
    lifecycle::CleanupResult,
    stream::{BlackFrames, VideoProvider},
};
use vibeshine_sdk::{outcome::Decision, stream::CaptureProvider};

struct Keep;
impl VideoProvider<EncoderFrame> for Keep {
    type Output = EncoderFrame;

    fn encode(
        &mut self,
        frame: EncoderFrame,
        decision: &mut Decision,
    ) -> ProviderResult<Option<EncoderFrame>> {
        Ok(decision.fulfill(Some(frame)))
    }
}

#[derive(Default)]
struct Events {
    frame: Mutex<Option<EncoderFrame>>,
    opens: AtomicUsize,
    cleanups: AtomicUsize,
    decorated: AtomicUsize,
    retired: AtomicUsize,
}

struct Source(Option<EncoderFrame>, Arc<Events>);
impl CaptureProvider for Source {
    type Frame = EncoderFrame;

    fn capture(&mut self, decision: &mut Decision) -> ProviderResult<Option<EncoderFrame>> {
        Ok(decision.fulfill(self.0.take()))
    }

    fn cleanup(&mut self) -> CleanupResult {
        self.1.cleanups.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn black(width: u32) -> EncoderFrame {
    BlackFrames::new(width, 180, || 123)
        .capture(&mut Decision::default())
        .unwrap()
        .unwrap()
}

fn fixture() -> CaptureRequest {
    let mut output = CaptureOutput::default();
    output.display_id = 24;
    output.width = 640;
    output.height = 360;
    CaptureRequest::new(output, 320, 180, 60).with_input(FrameKind::Cpu(PixelFormat::Rgba8))
}

fn register(database: &Database, expected: CaptureRequest, events: &Arc<Events>) -> Pairing {
    let source = events.clone();
    let overlay = events.clone();
    database
        .capture_pairing()
        .with_capture_plugins(|builder| {
            builder.replace_for(
                "fixture.source",
                "Saved frame",
                [],
                move |_, context, request| {
                    assert_eq!(request, &expected);
                    let mut frame = source.frame.lock().unwrap().take().expect("missing frame");
                    match &mut frame {
                        EncoderFrame::Cpu(f) => f.sequence = 21,
                        EncoderFrame::Native(f) => f.sequence = 21,
                    }
                    source.opens.fetch_add(1, Ordering::SeqCst);
                    Ok(operation::capture(
                        context,
                        Source(Some(frame), source.clone()),
                    ))
                },
            )?;
            builder.decorate_for(
                "fixture.stamp",
                "Sequence stamp",
                [],
                move |_, context, request| {
                    assert_eq!(request, &expected);
                    let cleanup = overlay.clone();
                    context.defer_cleanup(move || {
                        cleanup.retired.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    });
                    let events = overlay.clone();
                    Ok(
                        move |input: &mut (),
                              next: Next<'_, (), Option<EncoderFrame>>,
                              _: &mut Decision| {
                            let mut result = next.call(input)?;
                            if let Some(frame) = &mut result {
                                events.decorated.fetch_add(1, Ordering::SeqCst);
                                match frame {
                                    EncoderFrame::Cpu(f) => f.sequence += 7,
                                    EncoderFrame::Native(f) => f.sequence += 7,
                                }
                            }
                            Ok(result)
                        },
                    )
                },
            )
        })
        .unwrap()
}

fn enable(pairing: &Pairing) {
    let m = pairing.plugin_manager();
    m.set_enabled(
        "fixture.stamp",
        m.snapshot("fixture.stamp").unwrap().revision,
        true,
    )
    .unwrap();
}

fn select(pairing: &Pairing, id: &str) {
    let m = pairing.plugin_manager();
    m.save(
        "capture.acquire",
        m.snapshot("capture.acquire").unwrap().revision,
        [("provider".into(), id.into())].into(),
    )
    .unwrap();
}

fn read(layer: &CaptureLayer<EncoderFrame>) -> Result<Option<EncoderFrame>, LayerError> {
    layer.request_frame()?.wait_timeout(Duration::from_secs(2))
}

#[test]
fn macos_capture_plugins_wrap_the_owner_and_replacement_inside_the_same_host_hooks() {
    let database = Database::new();
    let request = fixture();
    let events = Arc::new(Events::default());
    *events.frame.lock().unwrap() = Some(black(request.width));
    let owner = Arc::new(Events::default());
    let pairing = register(&database, request, &events);
    let desktop = pairing.desktop_capture();
    let video = VideoLayer::start(|| Ok(Keep)).unwrap();
    let start = || {
        let owner = owner.clone();
        desktop
            .start_with_provider(
                request,
                &video,
                move |_, pinned, hooks| {
                    assert_eq!(*pinned, request);
                    hooks.push(|(), next, _| {
                        let mut result = next.call(())?;
                        if let Some(EncoderFrame::Cpu(frame)) = &mut result {
                            frame.sequence *= 3;
                        }
                        Ok(result)
                    });
                },
                move |pinned, _| {
                    assert_eq!(*pinned, request);
                    owner.opens.fetch_add(1, Ordering::SeqCst);
                    Ok(Source(Some(black(pinned.width)), owner))
                },
            )
            .unwrap()
    };
    let original = start();
    enable(&pairing);
    let decorated = start();
    select(&pairing, "fixture.source");
    let alternate = start();
    select(&pairing, "capture.acquire");
    let restored = start();
    // All four remain live across both operator changes.
    for (layer, sequence) in [
        (original, 3),
        (decorated, 24),
        (alternate, 84),
        (restored, 24),
    ] {
        let frame = read(&layer).unwrap().unwrap();
        assert_eq!(frame.sequence(), sequence);
        assert_eq!(frame.timestamp_ns(), 123);
        assert!(read(&layer).unwrap().is_none());
        drop(layer);
    }
    assert_eq!(owner.opens.load(Ordering::SeqCst), 3);
    assert_eq!(owner.cleanups.load(Ordering::SeqCst), 3);
    assert_eq!(events.opens.load(Ordering::SeqCst), 1);
    assert_eq!(events.cleanups.load(Ordering::SeqCst), 1);
    assert_eq!(events.decorated.load(Ordering::SeqCst), 3);
    assert_eq!(events.retired.load(Ordering::SeqCst), 3);
}

#[test]
fn macos_capture_plugins_reject_invalid_frames_and_preserve_open_errors() {
    let database = Database::new();
    let request = fixture();
    let events = Arc::new(Events::default());
    let pairing = register(&database, request, &events);
    let video = VideoLayer::start(|| Ok(Keep)).unwrap();
    let desktop = pairing.desktop_capture();
    for capture in [DesktopCapture::default(), desktop.clone()] {
        let result = capture.start_with_provider(
            request,
            &video,
            |_, _, _| {},
            |_, _| Err::<Source, _>(io::Error::from(io::ErrorKind::PermissionDenied).into()),
        );
        let Err(LayerError::Provider("capture", cause)) = result else {
            panic!("missing typed capture error");
        };
        assert_eq!(
            cause.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
    }
    select(&pairing, "fixture.source");
    let mut bad_plane = black(request.width);
    if let EncoderFrame::Cpu(frame) = &mut bad_plane {
        frame.planes[0].stride = 1;
    }
    let mut wrong_format = black(request.width);
    if let EncoderFrame::Cpu(frame) = &mut wrong_format {
        frame.format = PixelFormat::Bgra8;
    }
    for frame in [black(640), bad_plane, wrong_format] {
        *events.frame.lock().unwrap() = Some(frame);
        let capture = desktop.start(request, &video, |_, _, _| {}).unwrap();
        assert!(matches!(
            read(&capture),
            Err(LayerError::Provider("capture", _))
        ));
    }
    assert_eq!(events.cleanups.load(Ordering::SeqCst), 3);
}

fn encode(
    pairing: &Pairing,
    request: CaptureRequest,
    sequence: u64,
) -> crate::encoder::EncodeCheck {
    let mut registry = EncoderRegistry::default();
    crate::encoder::register_builtin(&mut registry);
    let host = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(64).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let check = pairing
        .encoder()
        .check_macos_desktop(
            pairing.desktop_capture(),
            request,
            &registry,
            &host,
            Codec::H264,
        )
        .unwrap();
    assert_eq!((check.width, check.height), (request.width, request.height));
    let key = check
        .units
        .iter()
        .find(|unit| unit.keyframe && unit.sequence == sequence)
        .expect("missing decorated keyframe");
    for nal in [7, 8, 5] {
        assert!(
            key.bytes
                .windows(4)
                .any(|w| w[..3] == [0, 0, 1] && w[3] & 31 == nal),
            "missing H.264 NAL type {nal}"
        );
    }
    if request.input() == MacCapture::input() {
        assert_eq!(check.backend, "vibeshine.encode/videotoolbox");
    }
    eprintln!(
        "H.264 via {} at {}x{}, verified sequence {sequence}",
        check.backend, check.width, check.height
    );
    check
}

#[test]
#[ignore = "requires an installed H.264 encoder, no screen recording access needed"]
fn macos_capture_plugins_encode_independent_replacement() {
    let database = Database::new();
    let request = fixture();
    let events = Arc::new(Events::default());
    *events.frame.lock().unwrap() = Some(black(request.width));
    let pairing = register(&database, request, &events);
    enable(&pairing);
    select(&pairing, "fixture.source");
    encode(&pairing, request, 28);
    assert_eq!(events.opens.load(Ordering::SeqCst), 1);
    assert_eq!(events.cleanups.load(Ordering::SeqCst), 1);
    assert_eq!(events.retired.load(Ordering::SeqCst), 1);
}

// Decode only the generated test card, never a live desktop frame.
fn check_pattern(check: crate::encoder::EncodeCheck) {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let mut decoder = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-xerror",
            "-f",
            "h264",
            "-i",
            "pipe:0",
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "yuv420p",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("install FFmpeg to check the generated test card");
    let mut input = decoder.stdin.take().unwrap();
    let writer = std::thread::spawn(move || {
        for unit in check.units {
            input.write_all(&unit.bytes)?;
        }
        Ok::<(), io::Error>(())
    });
    let decoded = decoder.wait_with_output().unwrap();
    writer.join().unwrap().unwrap();
    assert!(decoded.status.success());
    let (w, h) = (check.width as usize, check.height as usize);
    assert_eq!(decoded.stdout.len(), w * h * 3 / 2);
    // Check both halves away from the compression boundary.
    for row in decoded.stdout[..w * h].chunks_exact(w) {
        assert!(row[w / 4] < 32, "expected a black left half");
        assert!(row[3 * w / 4] > 218, "expected a white right half");
    }
    eprintln!("Decoded and verified the generated {w}x{h} black/white test card");
}

#[test]
#[ignore = "requires ScreenCaptureKit, VideoToolbox and FFmpeg, no desktop access needed"]
fn macos_capture_plugins_encode_native_pattern() {
    let database = Database::new();
    let request = CaptureRequest::new(fixture().output, 1280, 720, 60);
    let events = Arc::new(Events::default());
    let pairing = register(&database, request, &events);
    let video = VideoLayer::start(|| Ok(Keep)).unwrap();
    let original = || {
        let capture = pairing
            .desktop_capture()
            .start_with_provider(
                request,
                &video,
                |_, _, _| {},
                |pinned, ctx| MacCapture::test_pattern(pinned.width, pinned.height, ctx),
            )
            .unwrap();
        let frame = read(&capture).unwrap().unwrap();
        assert!(read(&capture).unwrap().is_none());
        drop(capture);
        assert_eq!(frame.kind(), MacCapture::input());
        assert_eq!(frame.timestamp_ns(), 123_000_000);
        frame
    };
    enable(&pairing);
    let frame = original();
    assert_eq!(frame.sequence(), 7);
    *events.frame.lock().unwrap() = Some(frame);
    select(&pairing, "fixture.source");
    let encoded = encode(&pairing, request, 28);
    check_pattern(encoded);
    select(&pairing, "capture.acquire");
    assert_eq!(original().sequence(), 7);
    assert_eq!(events.opens.load(Ordering::SeqCst), 1);
    assert_eq!(events.cleanups.load(Ordering::SeqCst), 1);
    assert_eq!(events.retired.load(Ordering::SeqCst), 3);
}

#[test]
#[ignore = "requires an approved active desktop and VideoToolbox"]
fn macos_capture_plugins_live_desktop() {
    // Only an explicitly opted-in interactive test may ask the OS for access.
    // The shipping host and provider never request permission themselves.
    #[allow(unsafe_code)]
    if !has_screen_capture_access()
        && std::env::var("AMATERASU_TEST_REQUEST_SCREEN_CAPTURE").as_deref() == Ok("1")
    {
        unsafe extern "C" {
            fn CGRequestScreenCaptureAccess() -> bool;
        }
        // SAFETY: Core Graphics takes no pointers and handles the user's choice.
        let _ = unsafe { CGRequestScreenCaptureAccess() };
    }
    assert!(
        has_screen_capture_access(),
        "Grant Screen Recording to this test app and relaunch it"
    );
    let database = Database::new();
    let request = CaptureRequest::new(CaptureOutput::select(None).unwrap(), 1280, 720, 60);
    let events = Arc::new(Events::default());
    let pairing = register(&database, request, &events);
    let video = VideoLayer::start(|| Ok(Keep)).unwrap();
    let capture = pairing
        .desktop_capture()
        .start(request, &video, |_, _, _| {})
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let first = loop {
        if let Some(frame) = read(&capture).unwrap() {
            break frame;
        }
        assert!(Instant::now() < deadline, "no fresh ScreenCaptureKit frame");
        std::thread::sleep(Duration::from_millis(8));
    };
    drop(capture);
    assert_eq!(first.kind(), MacCapture::input());
    assert_eq!(first.sequence(), 0);
    assert!(first.timestamp_ns() > 0);
    first.validate().unwrap();
    // Reuse that exact native lease after the owner is gone. Only the
    // replacement sees the saved image. No desktop image leaves the process.
    *events.frame.lock().unwrap() = Some(first);
    enable(&pairing);
    encode(&pairing, request, 7);
    select(&pairing, "fixture.source");
    encode(&pairing, request, 28);
    select(&pairing, "capture.acquire");
    encode(&pairing, request, 7);
    assert_eq!(events.opens.load(Ordering::SeqCst), 1);
    assert_eq!(events.cleanups.load(Ordering::SeqCst), 1);
    assert_eq!(events.retired.load(Ordering::SeqCst), 3);
    assert!(events.decorated.load(Ordering::SeqCst) >= 3);
}
