use super::*;

fn with_desktop_stream(
    settings: serde_json::Value,
    verify: impl FnOnce(&dyn Fn(&str) -> String, &MemoryAuditRecorder),
) {
    with_configured_desktop_stream(settings, std::convert::identity, |tls, audit, _| {
        verify(tls, audit)
    });
}

fn with_configured_desktop_stream(
    settings: serde_json::Value,
    configure: impl FnOnce(Pairing) -> Pairing,
    verify: impl FnOnce(&dyn Fn(&str) -> String, &MemoryAuditRecorder, &Pairing),
) {
    let db = Database::new();
    // The test store isolates credentials. The real managed service, TLS,
    // RTSP admission, capture, and encoder remain in the path.
    let fixture = Service::configure(&db, configure);
    fixture.pairing.config.save(&settings, false, None).unwrap();
    let device = Device::new();
    let (pin, proof, matched) = transcript(&fixture, &device, PIN);
    assert!(matched);
    assert_eq!(
        field(
            &pair_command(&fixture.server, "clientpairingsecret", &proof),
            "paired"
        ),
        "1"
    );
    assert_eq!(
        field(
            &https(&fixture.server, &pin, Some(&device), CONFIRM),
            "paired"
        ),
        "1"
    );

    let host = NetworkHost::new(fixture.audit.clone(), Arc::new(StderrEmergencyLog));
    let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    let mut grants = PluginNetworkGrants::default();
    grants.allow_tcp_listen(bind, [bind.ip()]);
    grants.allow_rtsp(bind, [bind.ip()]);
    let network = host.plugin_network("test-windows-stream", grants);
    let mut server =
        PairingService::bind(fixture.pairing.clone(), host, &network, bind, bind).unwrap();
    server.enable_desktop_streaming(&network, bind).unwrap();
    let service = server.start().unwrap();
    let tls = |path: &str| exchange_tls(service.https_addr(), &pin, Some(&device), path);
    assert_eq!(field(&tls("/applist"), "AppTitle"), "Desktop");
    verify(&tls, &fixture.audit, &fixture.pairing);
}

fn assert_no_media_rejection(audit: &MemoryAuditRecorder, expected: Option<u64>) {
    let audit = audit.snapshot().unwrap();
    assert!(!audit.iter().any(|entry| {
        Some(entry.id.get()) != expected
            && matches!(
                entry.condition.reason,
                ReasonCode::CaptureNoViableBackend | ReasonCode::EncoderNoViableBackend
            )
            && matches!(entry.decision, Decision::Reject | Decision::Terminate)
    }));
}

fn h264_settings() -> serde_json::Value {
    serde_json::json!({
        "pyrowave": false, "stream_audio": false, "output_name": "",
        "hevc_mode": 1, "av1_mode": 1, "virtual_display_mode": "disabled",
    })
}

#[test]
#[ignore = "requires an isolated presenting Windows desktop and a working H.264 encoder"]
fn windows_desktop_qualifies_play_and_relaunches() {
    with_desktop_stream(h264_settings(), |tls, audit| {
        assert_eq!(field(&tls("/serverinfo"), "ServerCodecModeSupport"), "1");
        for key in [[0x81; 16], [0x82; 16]] {
            let reply = play_h264(tls, &key, false);
            assert!(reply.starts_with("RTSP/1.0 200"), "{reply}");
            assert_eq!(field(&tls("/cancel"), "cancel"), "1");
        }
        assert_no_media_rejection(audit, None);
    });
}

#[test]
#[ignore = "requires a presenting Windows desktop and a working H.264 encoder"]
fn windows_capture_plugins_qualify_encrypted_play_and_restore_the_owner() {
    use crate::capture::{CaptureRoute, WindowsCapture};
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use vibeshine_module_state::operation::{self, Next};
    use vibeshine_sdk::{
        encoder::EncoderFrame, outcome::Decision as Outcome, stream::CaptureHooks,
    };

    // Use a fresh, loopback-only host. Never change the monitor mode or
    // request a virtual display, input device, audio, or media receiver.
    let mut settings = h264_settings();
    settings["dd_configuration_option"] = "verify_only".into();
    settings["controller"] = false.into();
    let calls = Arc::new(AtomicUsize::new(0));
    let decorated = calls.clone();
    let configure = move |pairing: Pairing| {
        pairing
            .with_capture_plugins(|builder| {
                builder.replace_for("play.alternate", "GDI only", [], |_, context, request| {
                    if request.route != CaptureRoute::Gdi {
                        return Err(std::io::Error::from(std::io::ErrorKind::Unsupported).into());
                    }
                    let source = WindowsCapture::open_pinned_scaled(
                        &request.output,
                        request.width,
                        request.height,
                        context,
                    )?;
                    let mut hooks = CaptureHooks::<EncoderFrame>::default();
                    hooks.push(|(), next, _| {
                        let mut frame = next.call(())?;
                        if let Some(EncoderFrame::Cpu(cpu)) = &mut frame {
                            cpu.sequence += 1 << 32;
                        }
                        Ok(frame)
                    });
                    Ok(operation::capture(context, hooks.wrap(source)))
                })?;
                builder.decorate_for(
                    "play.probe",
                    "Observe selected frames",
                    [],
                    move |_, _, request| {
                        assert_eq!((request.width, request.height, request.fps), (640, 480, 60));
                        let calls = decorated.clone();
                        Ok(
                            move |input: &mut (),
                                  next: Next<'_, (), Option<EncoderFrame>>,
                                  _: &mut Outcome| {
                                let mut frame = next.call(input)?;
                                if let Some(picture) = frame.as_mut() {
                                    if let EncoderFrame::Cpu(cpu) = picture
                                        && cpu.sequence >= 1 << 32
                                    {
                                        cpu.sequence -= 1 << 32;
                                        calls.fetch_or(2, SeqCst);
                                    } else {
                                        calls.fetch_or(1, SeqCst);
                                    }
                                }
                                Ok(frame)
                            },
                        )
                    },
                )
            })
            .unwrap()
    };
    with_configured_desktop_stream(settings, configure, |tls, audit, pairing| {
        let manager = pairing.plugin_manager();
        manager
            .set_enabled(
                "play.probe",
                manager.snapshot("play.probe").unwrap().revision,
                true,
            )
            .unwrap();
        for (id, expected) in [("play.alternate", 2), ("capture.acquire", 1)] {
            manager
                .save(
                    "capture.acquire",
                    manager.snapshot("capture.acquire").unwrap().revision,
                    [("provider".into(), id.into())].into(),
                )
                .unwrap();
            calls.store(0, SeqCst);
            let reply = play_h264(tls, &[0x80 + expected as u8; 16], false);
            assert!(reply.starts_with("RTSP/1.0 200"), "{reply}");
            assert_eq!(
                calls.load(SeqCst),
                expected,
                "wrong capture provider for {id}"
            );
            assert_eq!(field(&tls("/cancel"), "cancel"), "1");
            println!("Encrypted PLAY qualified decorated {id} and cancelled");
        }
        assert_no_media_rejection(audit, None);
    });
}

#[test]
#[ignore = "requires an isolated presenting desktop without an available Sunshine virtual driver"]
fn windows_explicit_virtual_without_driver_refuses_then_physical_plays() {
    assert!(!vibeshine_display_engine::windows::virtual_display::supports_owned_leases());
    with_desktop_stream(h264_settings(), |tls, audit| {
        let reply = play_h264(tls, &[0x81; 16], true);
        assert!(reply.starts_with("RTSP/1.0 503"), "{reply}");
        assert!(
            reply
                .lines()
                .any(|line| line == "X-Vibeshine-Reason: CAPTURE_NO_VIABLE_BACKEND"),
            "{reply}"
        );
        let id: u64 = reply
            .lines()
            .find_map(|line| line.strip_prefix("X-Vibeshine-Audit-ID: "))
            .unwrap()
            .parse()
            .unwrap();
        let events = audit.snapshot().unwrap();
        let refused = events.iter().find(|entry| entry.id.get() == id).unwrap();
        assert_eq!(refused.target.kind(), TargetKind::Request);
        assert_eq!(refused.condition.reason, ReasonCode::CaptureNoViableBackend);
        assert_eq!(refused.decision, Decision::Reject);
        assert_eq!(field(&tls("/serverinfo"), "currentgame"), "0");
        let healthy = play_h264(tls, &[0x82; 16], false);
        assert!(healthy.starts_with("RTSP/1.0 200"), "{healthy}");
        assert_eq!(field(&tls("/cancel"), "cancel"), "1");
        assert_no_media_rejection(audit, Some(id));
        println!(
            "Explicit virtual request received governed refusal audit {id}; physical relaunch played"
        );
    });
}

fn play_h264(tls: &dyn Fn(&str) -> String, key: &[u8; 16], virtual_display: bool) -> String {
    let launch = format!(
        "/launch?appid=1&mode=640x480x60&virtualDisplay={}&rikey={}&rikeyid=-7",
        u8::from(virtual_display),
        HEXLOWER.encode(key),
    );
    let xml = tls(&launch);
    encrypted_h264_play(&xml, key)
}

#[test]
#[ignore = "requires an isolated presenting Windows desktop, HEVC encoder, Moonlight oracle, and FFmpeg"]
fn windows_desktop_sends_hevc_and_relaunches() {
    verify_codec("hevc", 0x0000_0100, 0x0000_0200, 0x0008_0000, "hevc_mode");
}

#[test]
#[ignore = "requires an isolated presenting Windows desktop, AV1 encoder, Moonlight oracle, and FFmpeg"]
fn windows_desktop_sends_av1_and_relaunches() {
    verify_codec("av1", 0x0001_0000, 0x0002_0000, 0x0020_0000, "av1_mode");
}

// The companion oracle uses Moonlight Common C for encrypted RTSP, ENet,
// RTP/FEC, and reassembly. FFmpeg independently decodes each first picture.
fn verify_codec(codec: &str, sdr_offer: u32, hdr_offer: u32, sdr_444_offer: u32, option: &str) {
    let oracle = std::env::var_os("VIBESHINE_TEST_MOONLIGHT_CODEC_ORACLE").unwrap();
    let ffmpeg = std::env::var_os("VIBESHINE_TEST_FFMPEG").unwrap();
    let output = std::path::PathBuf::from(std::env::var_os("VIBESHINE_TEST_VIDEO_DIR").unwrap());
    let settings = std::env::var("VIBESHINE_TEST_WINDOWS_STREAM_SETTINGS");
    let mut settings = settings.as_deref().map_or_else(
        |_| serde_json::json!({}),
        |settings| serde_json::from_str(settings).unwrap(),
    );
    let hdr = std::env::var("VIBESHINE_TEST_MOONLIGHT_HDR").as_deref() == Ok("1");
    let virtual_display = std::env::var("VIBESHINE_TEST_MOONLIGHT_VIRTUAL").as_deref() == Ok("1");
    let ffprobe = hdr.then(|| std::env::var_os("VIBESHINE_TEST_FFPROBE").unwrap());
    let mode =
        std::env::var("VIBESHINE_TEST_MOONLIGHT_MODE").unwrap_or_else(|_| "640x480x60".into());
    let mut dimensions = mode.split('x').map(|part| part.parse::<usize>().unwrap());
    let decoded_size = dimensions.next().unwrap() * dimensions.next().unwrap() * 3;
    let options = settings.as_object_mut().unwrap();
    options
        .entry("virtual_display_mode")
        .or_insert(serde_json::json!(if virtual_display {
            "per_client"
        } else {
            "disabled"
        }));
    for (name, value) in [
        ("pyrowave", serde_json::json!(false)),
        ("stream_audio", serde_json::json!(false)),
        ("controller", serde_json::json!(false)),
        ("hevc_mode", serde_json::json!(1)),
        ("av1_mode", serde_json::json!(1)),
    ] {
        options.insert(name.into(), value);
    }
    options.insert(option.into(), serde_json::json!(if hdr { 3 } else { 2 }));

    with_desktop_stream(settings, |tls, audit| {
        let expected = if hdr { hdr_offer } else { sdr_offer };
        let deadline = std::time::Instant::now() + Duration::from_secs(45);
        let advertised = loop {
            let xml = tls("/serverinfo");
            let mask = field(&xml, "ServerCodecModeSupport")
                .parse::<u32>()
                .unwrap();
            if mask & expected != 0 {
                break mask;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{codec} support was not advertised (expected {expected:#x}): {xml}"
            );
            thread::sleep(Duration::from_millis(250));
        };
        if !hdr {
            assert_eq!(advertised & !sdr_444_offer, 1 | sdr_offer);
        }

        for (index, key) in [0x51_u8, 0x52].into_iter().enumerate() {
            let launch = tls(&format!(
                "/launch?appid=1&mode={mode}&hdrMode={}&virtualDisplay={}&rikey={}&rikeyid=7",
                u8::from(hdr),
                u8::from(virtual_display),
                HEXLOWER.encode(&[key; 16]),
            ));
            assert_eq!(field(&launch, "gamesession"), "1", "{launch}");
            let url = field(&launch, "sessionUrl0");
            assert!(url.starts_with("rtspenc://"), "{url}");
            let format = if codec == "av1" { "obu" } else { "hevc" };
            let picture = output.join(format!(
                "{codec}-{}-{index}.{format}",
                if hdr { "hdr" } else { "sdr" },
            ));
            let result = std::process::Command::new(&oracle)
                .args([
                    url,
                    &mode,
                    &format!("{key:02x}"),
                    codec,
                    if hdr { "hdr" } else { "sdr" },
                    &advertised.to_string(),
                    if virtual_display { "1" } else { "2" },
                ])
                .arg(&picture)
                .output()
                .unwrap();
            eprint!("{}", String::from_utf8_lossy(&result.stderr));
            assert!(
                result.status.success(),
                "Moonlight exited with {}",
                result.status
            );
            assert!(
                std::fs::metadata(&picture).unwrap().len() > 0,
                "{picture:?}"
            );
            assert_eq!(field(&tls("/cancel"), "cancel"), "1");
            let decoded = std::process::Command::new(&ffmpeg)
                .args(["-nostdin", "-v", "error", "-xerror", "-f", format, "-i"])
                .arg(&picture)
                .args(["-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo", "-"])
                .output()
                .unwrap();
            assert!(
                decoded.status.success(),
                "Could not decode first {codec} picture: {}",
                String::from_utf8_lossy(&decoded.stderr)
            );
            assert_eq!(decoded.stdout.len(), decoded_size, "decoded {picture:?}");
            if let Some(ffprobe) = &ffprobe {
                let color = std::process::Command::new(ffprobe)
                    .args([
                        "-v",
                        "error",
                        "-f",
                        format,
                        "-select_streams",
                        "v:0",
                        "-show_entries",
                        "stream=pix_fmt,color_space,color_primaries,color_transfer",
                        "-of",
                        "json",
                    ])
                    .arg(&picture)
                    .output()
                    .unwrap();
                assert!(
                    color.status.success(),
                    "Could not inspect {picture:?}: {}",
                    String::from_utf8_lossy(&color.stderr)
                );
                let stream = serde_json::from_slice::<serde_json::Value>(&color.stdout).unwrap();
                let color = &stream["streams"][0];
                assert_eq!(color["pix_fmt"], "yuv420p10le");
                assert_eq!(color["color_space"], "bt2020nc");
                assert_eq!(color["color_primaries"], "bt2020");
                assert_eq!(color["color_transfer"], "smpte2084");
            }
        }
        assert_no_media_rejection(audit, None);
    });
}
