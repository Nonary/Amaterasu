use super::*;
use crate::capture::{CaptureFormat, FrameCheck, WindowsCapture};
use crate::{moonlight::negotiation::Mode, tests::Database};
use vibeshine_module_state::operation::{self, Next};
use vibeshine_sdk::stream::CaptureHooks;
use vibeshine_sdk::{
    encoder::{ColorInfo, CpuFrame, CpuPlane},
    lifecycle::CleanupResult,
    session::{StreamHooks, StreamInfo},
};

#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<&'static str>>>);

impl Events {
    fn record(&self, event: &'static str) {
        self.0.lock().unwrap().push(event);
    }

    fn count(&self, event: &str) -> usize {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|e| **e == event)
            .count()
    }
}

impl StreamHooks for Events {
    fn capture(&self, _: &StreamInfo, _: &ProviderContext, hooks: &mut CaptureHooks<EncoderFrame>) {
        let events = self.clone();
        hooks.push(move |(), next, _| {
            let mut frame = next.call(())?;
            if let Some(EncoderFrame::Cpu(frame)) = &mut frame {
                events.record("stream hook");
                frame.sequence *= 2;
            }
            Ok(frame)
        });
    }
}

struct Source(Option<EncoderFrame>, Events);

impl CaptureProvider for Source {
    type Frame = EncoderFrame;

    fn capture(&mut self, decision: &mut Decision) -> ProviderResult<Option<EncoderFrame>> {
        Ok(decision.fulfill(self.0.take()))
    }

    fn cleanup(&mut self) -> CleanupResult {
        self.1.record("source cleanup");
        Ok(())
    }
}

fn cpu(width: u32, height: u32, value: u8) -> EncoderFrame {
    EncoderFrame::Cpu(CpuFrame {
        width,
        height,
        format: PixelFormat::Bgra8,
        color: Some(ColorInfo::default()),
        sequence: u64::from(value),
        timestamp_ns: 1_000_000,
        bytes: vec![value; (width * height * 4) as usize],
        planes: vec![CpuPlane {
            offset: 0,
            stride: width as usize * 4,
        }],
    })
}

fn display(output: CaptureOutput, logger: &Logger) -> DisplayHold {
    let mut display = DisplayHold::fixture(Mode::parse("1280x720x60").unwrap(), logger.clone());
    display.output = Some(output);
    display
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

fn enable(pairing: &Pairing) {
    let manager = pairing.plugin_manager();
    manager
        .set_enabled(
            "fixture.overlay",
            manager.snapshot("fixture.overlay").unwrap().revision,
            true,
        )
        .unwrap();
}

fn plugins(pairing: Pairing, display: &DisplayHold, events: &Events) -> Pairing {
    let output = display.output.clone().unwrap();
    let mode = display.mode;
    let replacements = events.clone();
    let decorators = events.clone();
    let dxgi = events.clone();
    pairing
        .with_capture_plugins(|builder| {
            builder.replace_for(
                "fixture.source",
                "Fixture source",
                [],
                move |_, context, request| {
                    replacements.record("replacement");
                    if request.route != CaptureRoute::Gdi {
                        return Err(io::Error::from(io::ErrorKind::Unsupported).into());
                    }
                    let frame = cpu(request.width, request.height, 23);
                    Ok(operation::capture(
                        context,
                        Source(Some(frame), replacements.clone()),
                    ))
                },
            )?;
            builder.replace_for(
                "fixture.dxgi",
                "DXGI source",
                [],
                move |_, context, request| {
                    dxgi.record("DXGI replacement");
                    let release = dxgi.clone();
                    context.defer_cleanup(move || {
                        release.record("DXGI cleanup");
                        Ok(())
                    });
                    let capture = WindowsCapture::open_pinned(
                        CaptureRoute::DesktopDuplication,
                        &request.output,
                        context,
                    )?;
                    // Give the alternate texture its own sequence before the
                    // outer decorator runs, so the keyframe proves both ran.
                    let mut marker = CaptureHooks::<EncoderFrame>::default();
                    marker.push(|(), next, _| {
                        let mut frame = next.call(())?;
                        if let Some(EncoderFrame::Native(texture)) = &mut frame {
                            texture.sequence += 21;
                        }
                        Ok(frame)
                    });
                    Ok(operation::capture(context, marker.wrap(capture)))
                },
            )?;
            builder.decorate_for(
                "fixture.overlay",
                "Overlay",
                [],
                move |_, context, request| {
                    assert!(request.output == output);
                    assert_eq!(
                        (request.width, request.height, request.fps),
                        (mode.width, mode.height, mode.fps)
                    );
                    let cleanup = decorators.clone();
                    context.defer_cleanup(move || {
                        cleanup.record("decorator cleanup");
                        Ok(())
                    });
                    let events = decorators.clone();
                    Ok(
                        move |input: &mut (),
                              next: Next<'_, (), Option<EncoderFrame>>,
                              _: &mut Decision| {
                            let mut result = next.call(input)?;
                            if let Some(frame) = &mut result {
                                events.record("decorator");
                                match frame {
                                    EncoderFrame::Cpu(frame) => {
                                        frame.bytes[0] = 0xa5;
                                        frame.sequence += 10;
                                    }
                                    EncoderFrame::Native(frame) => frame.sequence += 17,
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

fn request(layer: &CaptureLayer<SessionFrame>) -> Result<Option<SessionFrame>, LayerError> {
    layer.request_frame()?.wait_timeout(Duration::from_secs(2))
}

#[test]
fn windows_capture_plugins_keep_the_owner_and_outer_hooks_until_a_new_open() {
    let database = Database::new();
    let events = Events::default();
    let pairing = database.capture_pairing().with_stream_hooks(events.clone());
    let (hooks, _watch) = pairing.extensions.windows_test_bindings();
    let logger = Logger::new(|_| Ok(()));
    let display = display(CaptureOutput::fixture(), &logger);
    let retained = VideoLayer::start(|| Ok(KeepFrame)).unwrap();
    let open = |pairing: &Pairing| {
        let events = events.clone();
        WindowsRoute(CaptureRoute::Gdi)
            .open_with(
                &logger,
                &display,
                &retained,
                &hooks,
                pairing.desktop_capture(),
                Arc::new(AtomicBool::new(false)),
                move |request, _| {
                    events.record("owner");
                    assert_eq!(request.output, CaptureOutput::fixture());
                    assert_eq!(request.route, CaptureRoute::Gdi);
                    let frame = cpu(request.width, request.height, 7);
                    Ok((Source(Some(frame), events), None))
                },
            )
            .unwrap()
    };
    let original = open(&pairing);
    let pairing = plugins(pairing, &display, &events);
    let managed = open(&pairing);
    enable(&pairing);
    let decorated = open(&pairing);
    select(&pairing, "fixture.source");
    let alternate = open(&pairing);
    select(&pairing, "capture.acquire");
    let restored = open(&pairing);
    assert_eq!(events.count("owner"), 4);
    assert_eq!(events.count("replacement"), 1);
    for (layer, sequence, pixel) in [
        (original, 14, 7),
        (managed, 14, 7),
        (decorated, 34, 0xa5),
        (alternate, 66, 0xa5),
        (restored, 34, 0xa5),
    ] {
        let frame = request(&layer).unwrap().unwrap();
        assert!(frame.adapter.is_none());
        assert_eq!(frame.sequence, sequence);
        let EncoderFrame::Cpu(frame) = frame.frame else {
            panic!("expected CPU frame")
        };
        assert_eq!(frame.bytes[0], pixel);
        assert!(request(&layer).unwrap().is_none());
    }
    assert_eq!(events.count("stream hook"), 5);
    assert_eq!(events.count("decorator"), 3);
    assert_eq!(events.count("decorator cleanup"), 3);
    assert_eq!(events.count("source cleanup"), 5);
}

#[test]
fn windows_capture_plugins_preserve_typed_failures_and_reopen_only_the_selected_provider() {
    let database = Database::new();
    let logger = Logger::new(|_| Ok(()));
    let display = display(CaptureOutput::fixture(), &logger);
    let events = Events::default();
    let pairing = plugins(database.capture_pairing(), &display, &events);
    let retained = VideoLayer::start(|| Ok(KeepFrame)).unwrap();
    let hooks = Default::default();
    let route = WindowsRoute(CaptureRoute::WindowsGraphicsCaptureCpu);
    let open = || {
        let events = events.clone();
        route.open_with(
            &logger,
            &display,
            &retained,
            &hooks,
            pairing.desktop_capture(),
            Arc::new(AtomicBool::new(false)),
            move |request, context| {
                events.record("owner");
                request.check_format(
                    context,
                    Source(None, events),
                    CaptureFormat {
                        width: request.output.width,
                        height: request.output.height,
                        input: request.input(),
                        adapter: None,
                    },
                )
            },
        )
    };
    assert!(
        matches!(open(), Err(LayerError::Provider("capture", error)) if error.is::<FrameSizeMismatch>())
    );
    select(&pairing, "fixture.source");
    assert!(matches!(open(), Err(LayerError::Provider("capture", error))
        if error.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::Unsupported)));
    assert_eq!(events.count("owner"), 1);
    assert_eq!(events.count("source cleanup"), 1);
    enable(&pairing);
    // The stream lost WGC. The plugin rejects DXGI too, then supplies
    // the decorated GDI frame without opening another built-in provider.
    let retained = Arc::new(retained);
    let (layer, frame) = recovery::tests::recover_plugin(
        route,
        &logger,
        &display,
        &retained,
        &hooks,
        pairing.desktop_capture(),
    );
    assert_eq!(frame.sequence, 33);
    drop(layer);
    assert_eq!(events.count("owner"), 1);
    assert_eq!(events.count("replacement"), 3);
    assert_eq!(events.count("decorator cleanup"), 1);
    assert_eq!(events.count("source cleanup"), 2);
}

#[test]
fn windows_capture_plugins_discard_bad_cpu_dimensions_and_native_layout_mismatches() {
    let database = Database::new();
    let pairing = database
        .capture_pairing()
        .with_capture_plugins(|_| Ok(()))
        .unwrap();
    let logger = Logger::new(|_| Err(io::ErrorKind::BrokenPipe.into()));
    let display = display(CaptureOutput::fixture(), &logger);
    let retained = VideoLayer::start(|| Ok(KeepFrame)).unwrap();
    for route in CaptureRoute::candidates(false, true) {
        let layer = WindowsRoute(route)
            .open_with(
                &logger,
                &display,
                &retained,
                &Default::default(),
                pairing.desktop_capture(),
                Arc::new(AtomicBool::new(false)),
                move |request, _| {
                    let width = if route.cpu() {
                        request.width - 1
                    } else {
                        request.width
                    };
                    let frame = cpu(width, request.height, 1);
                    Ok((
                        Source(Some(frame), Events::default()),
                        request.output.adapter.clone().filter(|_| !route.cpu()),
                    ))
                },
            )
            .unwrap();
        assert!(
            matches!(request(&layer), Err(LayerError::Provider("capture", error)) if !error.is::<FrameSizeMismatch>())
        );
    }
}

#[test]
fn windows_capture_plugins_recover_without_replaying_a_failed_replacement() {
    let database = Database::new();
    let logger = Logger::new(|_| Err(io::ErrorKind::BrokenPipe.into()));
    let display = display(CaptureOutput::fixture(), &logger);
    let events = Events::default();
    let trace = events.clone();
    let pairing = database
        .capture_pairing()
        .with_capture_plugins(|builder| {
            builder.replace_for(
                "fixture.faults",
                "Faults",
                [],
                move |_, context, request| {
                    let (width, height) = (request.width, request.height);
                    let events = trace.clone();
                    let release = events.clone();
                    context.defer_cleanup(move || {
                        release.record("cleanup");
                        Ok(())
                    });
                    let mut calls = 0;
                    Ok(
                        move |_: &mut (),
                              decision: &mut Decision|
                              -> ProviderResult<Option<EncoderFrame>> {
                            calls += 1;
                            events.record("call");
                            match calls {
                                1 => {
                                    *decision = Decision::with_explanation(
                                        Warning::new(
                                            "Capture failed",
                                            "Fixture interruption",
                                            "Retry on the next request",
                                        )
                                        .for_operation(
                                            "capture.frame",
                                            FailureAction::FailOperation,
                                        ),
                                    );
                                    Err(io::Error::from(io::ErrorKind::Interrupted).into())
                                }
                                2 => Ok(decision.fulfill(None)),
                                3 => {
                                    let mut invalid = cpu(width, height, 2);
                                    if let EncoderFrame::Cpu(frame) = &mut invalid {
                                        frame.bytes.clear();
                                    }
                                    Ok(decision.fulfill(Some(invalid)))
                                }
                                4 => Ok(decision.fulfill(Some(cpu(width, height, 3)))),
                                // An unexplained response retires the provider.
                                _ => Ok(None),
                            }
                        },
                    )
                },
            )
        })
        .unwrap();
    select(&pairing, "fixture.faults");
    let retained = VideoLayer::start(|| Ok(KeepFrame)).unwrap();
    let open = |display: &DisplayHold| {
        WindowsRoute(CaptureRoute::Gdi).open_with(
            &logger,
            display,
            &retained,
            &Default::default(),
            pairing.desktop_capture(),
            Arc::new(AtomicBool::new(false)),
            |_, _| -> ProviderResult<(Source, Option<String>)> {
                panic!("owner unexpectedly opened")
            },
        )
    };
    let mut missing = display.clone();
    missing.output = None;
    assert!(matches!(
        open(&missing),
        Err(LayerError::Unavailable("capture"))
    ));
    let layer = open(&display).unwrap();
    assert!(
        matches!(request(&layer), Err(LayerError::Provider("capture", error))
        if error.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::Interrupted))
    );
    assert!(request(&layer).unwrap().is_none());
    assert!(matches!(
        request(&layer),
        Err(LayerError::Provider("capture", _))
    ));
    assert_eq!(request(&layer).unwrap().unwrap().sequence, 3);
    assert!(matches!(
        request(&layer),
        Err(LayerError::Provider("capture", _))
    ));
    assert!(matches!(
        request(&layer),
        Err(LayerError::Provider("capture", _))
    ));
    drop(layer);
    assert_eq!(events.count("call"), 5);
    assert_eq!(events.count("cleanup"), 1);
}

// Run only on an interactive test desktop. Use the existing primary output,
// retain frames in memory just long enough to check the handoff, and leave
// the display topology, current mode and installed application untouched.
#[test]
#[ignore = "requires an unlocked Windows desktop"]
fn windows_capture_plugins_live_desktop() {
    let database = Database::new();
    let logger = Logger::stderr("windows-capture-test");
    let display = display(CaptureOutput::select(None, &logger).unwrap(), &logger);
    let events = Events::default();
    let pairing = plugins(database.capture_pairing(), &display, &events);
    let retained = VideoLayer::start(|| Ok(KeepFrame)).unwrap();
    let route = WindowsRoute(CaptureRoute::Gdi);
    enable(&pairing);
    for (provider, expected) in [
        ("capture.acquire", 10),
        ("fixture.source", 33),
        ("capture.acquire", 10),
    ] {
        select(&pairing, provider);
        let layer = route
            .open(
                &logger,
                &display,
                &retained,
                &Default::default(),
                pairing.desktop_capture(),
            )
            .unwrap();
        assert_eq!(route.0, CaptureRoute::Gdi);
        let frame = request(&layer).unwrap().unwrap();
        assert!(frame.adapter.is_none());
        assert_eq!(frame.sequence, expected);
        assert_eq!(
            frame.frame.dimensions(),
            (display.mode.width, display.mode.height)
        );
        let EncoderFrame::Cpu(frame) = frame.frame else {
            panic!("expected CPU output")
        };
        assert!(frame.bytes[0] == 0xa5);
        if provider == "fixture.source" {
            assert!(frame.bytes[1] == 23);
            assert!(request(&layer).unwrap().is_none());
        }
    }
    assert_eq!(events.count("replacement"), 1);
    assert_eq!(events.count("source cleanup"), 1);
    assert_eq!(events.count("decorator"), 3);
    assert_eq!(events.count("decorator cleanup"), 3);
}

#[test]
#[ignore = "requires an unlocked Windows desktop with DXGI desktop duplication"]
fn windows_capture_plugins_live_dxgi() {
    let database = Database::new();
    let logger = Logger::stderr("windows-capture-test");
    let output = CaptureOutput::select(None, &logger).unwrap();
    let adapter = output.native_adapter().unwrap();
    let display = display(output, &logger);
    let events = Events::default();
    let pairing = plugins(database.capture_pairing(), &display, &events);
    let retained = VideoLayer::start(|| Ok(KeepFrame)).unwrap();
    enable(&pairing);
    for (provider, route, expected) in [
        ("capture.acquire", CaptureRoute::WindowsGraphicsCapture, 17),
        ("capture.acquire", CaptureRoute::DesktopDuplication, 17),
        ("fixture.dxgi", CaptureRoute::WindowsGraphicsCapture, 38),
    ] {
        select(&pairing, provider);
        let started = Instant::now();
        let layer = WindowsRoute(route)
            .open(
                &logger,
                &display,
                &retained,
                &Default::default(),
                pairing.desktop_capture(),
            )
            .unwrap();
        eprintln!("{route:?} via {provider} opened in {:?}", started.elapsed());
        let deadline = Instant::now() + Duration::from_secs(2);
        let frame = loop {
            if let Some(frame) = request(&layer).unwrap() {
                break frame;
            }
            assert!(Instant::now() < deadline, "no fresh desktop texture");
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(frame.adapter.as_deref(), Some(adapter.as_str()));
        assert_eq!(frame.sequence, expected);
        assert_eq!(
            frame.frame.kind(),
            FrameKind::Native(NativeFormat::D3d11Texture(PixelFormat::Bgra8))
        );
        drop(layer);
        // The encoder handoff retains the actual shared texture even after
        // retirement. Verify it independently against both GPU identities.
        let request = CaptureRequest {
            route,
            output: display.output.clone().unwrap(),
            width: display.mode.width,
            height: display.mode.height,
            fps: display.mode.fps,
        };
        FrameCheck::new(&request, Some(&adapter))
            .validate(&frame.frame)
            .unwrap();
        let other = if adapter == "dxgi:00000000:00000001" {
            "dxgi:00000000:00000002"
        } else {
            "dxgi:00000000:00000001"
        };
        assert_eq!(
            FrameCheck::new(&request, Some(other)).validate(&frame.frame),
            Err("The shared texture belongs to a different DXGI adapter")
        );
    }
    assert_eq!(events.count("decorator"), 3);
    assert_eq!(events.count("decorator cleanup"), 3);
    assert_eq!(events.count("DXGI replacement"), 1);
    assert_eq!(events.count("DXGI cleanup"), 1);
}

#[test]
#[ignore = "requires an unlocked Windows desktop and a working H.264 encoder"]
fn windows_capture_plugins_encode_desktop() {
    encode_desktop([
        (CaptureRoute::Gdi, "capture.acquire", 10),
        (CaptureRoute::Gdi, "fixture.source", 33),
        (CaptureRoute::Gdi, "capture.acquire", 10),
    ]);
}

#[test]
#[ignore = "requires an unlocked Windows desktop and a D3D11-capable H.264 encoder"]
fn windows_capture_plugins_encode_desktop_dxgi() {
    encode_desktop([
        (CaptureRoute::WindowsGraphicsCapture, "capture.acquire", 17),
        (CaptureRoute::WindowsGraphicsCapture, "fixture.dxgi", 38),
        (CaptureRoute::WindowsGraphicsCapture, "capture.acquire", 17),
        (CaptureRoute::DesktopDuplication, "capture.acquire", 17),
    ]);
}

fn encode_desktop<const N: usize>(attempts: [(CaptureRoute, &str, u64); N]) {
    use vibeshine::{MemoryAuditRecorder, StderrEmergencyLog};

    let host = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(32.try_into().unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let database = Database::new();
    let logger = Logger::stderr("windows-capture-encode-test");
    let output = CaptureOutput::select(None, &logger).unwrap();
    let mut display = display(output.clone(), &logger);
    if !attempts[0].0.cpu() {
        // Exercise native import without requiring a separate GPU scaler.
        display.mode.width = output.width;
        display.mode.height = output.height;
    }
    let events = Events::default();
    let pairing = plugins(database.capture_pairing(), &display, &events);
    enable(&pairing);
    let module = pairing.encoder();
    let mut registry = EncoderRegistry::default();
    register_builtin(&mut registry);
    let retained = VideoLayer::start(|| Ok(KeepFrame)).unwrap();
    for (route, provider, sequence) in attempts {
        select(&pairing, provider);
        let layer = WindowsRoute(route)
            .open(
                &logger,
                &display,
                &retained,
                &Default::default(),
                pairing.desktop_capture(),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let first = loop {
            if let Some(frame) = request(&layer).unwrap() {
                break frame;
            }
            assert!(Instant::now() < deadline, "no fresh desktop frame");
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(first.sequence, sequence);
        assert_eq!(
            first.frame.dimensions(),
            (display.mode.width, display.mode.height)
        );
        assert_eq!(first.adapter.is_none(), route.cpu());
        let mut config = EncoderConfig::new(
            Codec::H264,
            display.mode.width,
            display.mode.height,
            FrameRate {
                numerator: display.mode.fps,
                denominator: 1,
            },
            7_000_000,
            first.frame.kind(),
        );
        config.max_reference_frames = 1;
        config.adapter = first.adapter.as_deref().map(str::to_owned);
        let mut target = host.manage_request(|_| panic!("encoder admission failed"));
        let encoder = module.start(&registry, config, &mut target).unwrap();
        encoder
            .activate(host.manage_session(|_| panic!("encoder session ended")))
            .unwrap();
        let timestamp = first.timestamp_ns;
        let mut frame = Some(into_encoder_frame(first));
        let units = crate::encoder::check_keyframe(&encoder, |_| Ok(frame.take())).unwrap();
        let key = units.iter().find(|unit| unit.keyframe).unwrap();
        assert_eq!((key.sequence, key.timestamp_ns), (sequence, timestamp));
        // Confirm actual Annex B parameter sets and IDR without logging or
        // writing any image data or compressed bytes to disk.
        for nal in [7, 8, 5] {
            assert!(
                key.bytes
                    .windows(4)
                    .any(|word| word[..3] == [0, 0, 1] && word[3] & 31 == nal),
                "missing H.264 NAL type {nal}"
            );
        }
        eprintln!(
            "{route:?} via {provider} produced H.264 sequence {sequence} with {}",
            encoder.selected().unwrap()
        );
    }
    assert_eq!(events.count("decorator"), N);
    assert_eq!(events.count("decorator cleanup"), N);
    assert_eq!(
        events.count("replacement") + events.count("DXGI replacement"),
        1
    );
}

#[test]
#[ignore = "requires an unlocked Windows desktop and an H.264 encoder"]
fn windows_capture_plugins_diagnostic_honors_the_same_provider_selection() {
    use vibeshine::{MemoryAuditRecorder, StderrEmergencyLog};
    let host = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(64.try_into().unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let mut registry = EncoderRegistry::default();
    register_builtin(&mut registry);
    let database = Database::new();
    let logger = Logger::stderr("windows-capture-diagnostic");
    let output = CaptureOutput::select(None, &logger).unwrap();
    let mut display = display(output.clone(), &logger);
    display.mode.width = output.width;
    display.mode.height = output.height;
    let events = Events::default();
    let pairing = plugins(database.capture_pairing(), &display, &events);
    enable(&pairing);
    select(&pairing, "fixture.source");
    let check = pairing
        .encoder()
        .check_windows_desktop_with_capture(
            pairing.desktop_capture(),
            &registry,
            &host,
            Codec::H264,
        )
        .unwrap();
    // This provider declines every route except GDI. A fallback must not
    // capture the owner's real desktop on the way to the compatible route.
    assert_eq!(check.capture_backend, Some(CaptureRoute::Gdi.name()));
    assert!(
        check
            .units
            .iter()
            .any(|u| u.sequence == 33 && u.keyframe && !u.bytes.is_empty())
    );
    assert_eq!(events.count("source cleanup"), 1);
    assert_eq!(events.count("decorator"), 1);
    assert_eq!(events.count("decorator cleanup"), 1);
    eprintln!("Selected replacement produced H.264 with {}", check.backend);
}
