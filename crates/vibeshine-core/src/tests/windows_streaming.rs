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
#[ignore = "requires an idle presenting Windows desktop, Sunshine VDD and an H.264 encoder"]
fn windows_explicit_virtual_plays_and_releases() {
    assert!(vibeshine_display_engine::windows::virtual_display::supports_owned_leases());
    with_desktop_stream(h264_settings(), |tls, audit| {
        let reply = play_h264(tls, &[0x81; 16], true);
        assert!(reply.starts_with("RTSP/1.0 200"), "{reply}");
        assert_eq!(field(&tls("/cancel"), "cancel"), "1");
        assert_eq!(field(&tls("/serverinfo"), "currentgame"), "0");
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

/// Run only in a preconfigured simultaneous-session lab. The supervisor
/// creates and deletes the disposable account. Its binary binding arrives
/// over redirected stdin, never through the test command line or a file.
#[test]
#[ignore = "requires a disposable RDP account, packaged worker and Moonlight receiver"]
fn paired_desktop_worker_plays_alongside_console() {
    use vibeshine_multiuser as plugin;
    let hdr = std::env::var("VIBESHINE_TEST_MOONLIGHT_HDR").as_deref() == Ok("1");
    let mut binding = zeroize::Zeroizing::new(Vec::new());
    std::io::stdin()
        .take(133)
        .read_to_end(&mut binding)
        .unwrap();
    assert!((113..=132).contains(&binding.len()));
    let device = Device::new();
    let vault = Arc::new(TestVault::default());
    let id = client::client_id(&HEXLOWER.encode(&identity::hash(&[&device.cert])));
    vault
        .compare_exchange_secret(&format!("players/v1/{id}"), None, Some(&binding))
        .unwrap();
    drop(binding);
    let vault: Arc<dyn ProtectedStateStore> = vault;
    let db = Database::new();
    let mut service = Service::configure(&db, |p| {
        let feature = plugin::suggestion(plugin::seat_capability);
        let mut p = apollo::install(p);
        if hdr {
            use crate::windows_providers::Provider;
            let settings = p
                .register_plugin_settings(plugin::MODULE_ID, plugin::settings().unwrap())
                .unwrap();
            p.register_windows_providers_with_options(
                plugin::MODULE_ID,
                [Provider::Managed {
                    launch: plugin::handoff(),
                    desktops: plugin::desktops(vault.clone(), settings),
                }],
                plugin::Controller::Managed.launch_options(),
            )
            .unwrap();
        }
        let (target, start) =
            plugin::session_worker(vault).expect("install the packaged desktop controller");
        p.with_client_extension(plugin::MODULE_ID, plugin::DesktopAccounts)
            .unwrap()
            .with_client_feature(feature)
            .unwrap()
            .with_device_status(plugin::managed_status(), plugin::worker_status())
            .unwrap()
            .with_session_worker(
                plugin::MODULE_ID,
                feature.exclusive.unwrap().namespace,
                target,
                start,
            )
            .unwrap()
    });
    service.enable_streaming();
    service
        .pairing
        .config
        .save(
            &if hdr {
                serde_json::json!({"virtual_display_mode":"per_client","virtual_display_layout":"extended",
                    "capture": std::env::var("VIBESHINE_TEST_SEAT_CAPTURE").unwrap_or_default(),
                    "controller":true, "stream_audio":true, "hevc_mode":3, "av1_mode":1,"dd_hdr_option":"auto"})
            } else {
                serde_json::json!({"virtual_display_mode":"disabled",
                    "controller":false, "stream_audio":true, "encoder":"software"})
            },
            false,
            None,
        )
        .unwrap();
    let (pin, proof, matched) = transcript(&service, &device, PIN);
    assert!(matched);
    pair_command(&service.server, "clientpairingsecret", &proof);
    let call = |path: &str| https(&service.server, &pin, Some(&device), path);
    assert_eq!(field(&call(CONFIRM), "paired"), "1");
    super::client_protocol::save(
        &service,
        &device,
        serde_json::json!({"windows_account":"@paired"}),
    );
    let status = "/seat-v1/isolated/serverinfo";
    let info = call(status);
    assert!(info.contains("session-worker"), "{info}");
    assert_eq!(field(&info, "currentgame"), "0");
    let advertised = if hdr {
        let end = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            let mask = field(&call(status), "ServerCodecModeSupport")
                .parse::<u32>()
                .unwrap();
            if mask & 0x300 == 0x300 {
                break mask.to_string();
            }
            assert!(
                std::time::Instant::now() < end,
                "Missing HEVC Main 10 in {mask:#x}"
            );
            thread::sleep(Duration::from_millis(250));
        }
    } else {
        "1".to_owned()
    };
    let path = |op: &str, key: &str| {
        let options = if hdr {
            "&hdrMode=1&virtualDisplay=1&remoteControllersBitmap=1&gcmap=1"
        } else {
            ""
        };
        format!(
            "/seat-v1/isolated/{op}?appid=1&mode=1280x720x60{options}&rikey={}&rikeyid=7&localAudioPlayMode=0",
            key.repeat(16)
        )
    };
    let isolated = call(&path("launch", "81"));
    assert!(isolated.contains("<gamesession>1"), "{isolated}");
    let console = call(&path("launch", "82").replace("/isolated/", "/console/"));
    assert!(console.contains("<gamesession>1"), "{console}");
    assert_ne!(
        field(&console, "sessionUrl0"),
        field(&isolated, "sessionUrl0")
    );
    let run = |xml: &str, key: &str| {
        std::process::Command::new(
            std::env::var_os("VIBESHINE_TEST_MOONLIGHT_CODEC_ORACLE").unwrap(),
        )
        .args([
            field(xml, "sessionUrl0"),
            "1280x720x60",
            key,
            if hdr { "hevc" } else { "vibeshine-monitor" },
            if hdr { "hdr" } else { "sdr" },
            &advertised,
            "2",
            "NUL",
        ])
        .spawn()
        .unwrap()
    };
    let mut left = run(&console, "82");
    let mut right = run(&isolated, "81");
    // Retire both reservations and the controller even when a receiver
    // exits early. A failed assertion must not strand desktop devices.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let isolated_result = right.wait().unwrap();
        if !isolated_result.success() {
            let _ = left.wait();
            panic!("Isolated receiver failed with {isolated_result}");
        }
        if hdr {
            assert!(
                left.try_wait().unwrap().is_none(),
                "console ended before isolated resume"
            );
        }
        thread::sleep(Duration::from_secs(2));
        assert_eq!(field(&call(status), "currentgame"), "1");
        let resumed = call(&(path("resume", "83") + "&pairedSessionApp=1"));
        assert!(resumed.contains("<resume>1"), "{resumed}");
        let reconnected = run(&resumed, "83").wait().unwrap();
        let overlapping = left.try_wait().unwrap().is_none();
        assert!(left.wait().unwrap().success());
        assert!(reconnected.success());
        assert!(!hdr || overlapping, "console ended during isolated resume");
    }));
    // The detached broker removes the seat only after the controller's
    // destructor finishes logoff and releases the physical gamepad lease.
    // A fixed sleep can end this process while Windows is still signing out.
    let retired = || {
        let broker = service.pairing.extensions.broker.as_ref().unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while broker.owns_seat(&device.cert) {
            if std::time::Instant::now() >= end {
                return false;
            }
            thread::sleep(Duration::from_millis(100));
        }
        true
    };
    if let Err(reason) = result {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| call("/cancel")));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| call("/unpair")));
        let _ = retired();
        std::panic::resume_unwind(reason);
    }
    assert_eq!(field(&call("/cancel"), "cancel"), "1");
    call("/unpair");
    assert!(retired(), "desktop broker still owns the seat after unpair");
}

#[test]
#[ignore = "run alone on a moving Windows desktop with the recovery Moonlight receiver"]
fn windows_capture_stall_recovers_while_moonlight_keeps_decoding() {
    use std::{
        io::Read,
        process::{Command, Stdio},
        sync::atomic::Ordering,
    };
    let oracle = std::env::var_os("VIBESHINE_TEST_RECOVERY_ORACLE").unwrap();
    for preference in ["ddx", "wgc"] {
        let mut settings = h264_settings();
        settings["capture"] = preference.into();
        with_desktop_stream(settings, |tls, audit| {
            let launch = tls(&format!(
                "/launch?appid=1&mode=640x480x60&virtualDisplay=0&rikey={}&rikeyid=7",
                HEXLOWER.encode(&[0x51; 16]),
            ));
            assert_eq!(field(&launch, "gamesession"), "1");
            let mut receiver = Command::new(&oracle)
                .args([
                    field(&launch, "sessionUrl0"),
                    "640x480x60",
                    "51",
                    "vibeshine-monitor",
                    "sdr",
                    "1",
                    "2",
                    "NUL",
                ])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut signal = [0; 1];
            receiver
                .stdout
                .take()
                .unwrap()
                .read_exact(&mut signal)
                .unwrap();
            assert_eq!(signal, [b'R']);
            crate::capture::STALL_NEXT.store(true, Ordering::SeqCst);
            let result = receiver.wait().unwrap();
            assert!(!crate::capture::STALL_NEXT.swap(false, Ordering::SeqCst));
            assert!(
                result.success(),
                "receiver failed with {preference} preferred"
            );
            assert_eq!(field(&tls("/cancel"), "cancel"), "1");
            assert_no_media_rejection(audit, None);
        });
    }
}
