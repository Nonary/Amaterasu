use super::super::color::{Pixels, transform};
use super::*;
use vibeshine_sdk::{
    encoder::{
        ColorInfo, ColorRange, ColorSpace, CpuFrame, CpuPlane, EncoderConfig, EncoderFrame,
        FrameKind, FrameRate, PixelFormat,
    },
    session::{ColorMatrix, FRAME_PLAN},
};

fn tint() -> ColorMatrix {
    ColorMatrix::new([[500, 0, 0, 500], [0, 500, 0, 0], [0, 0, 500, 0]]).unwrap()
}

fn input(format: PixelFormat) -> EncoderFrame {
    EncoderFrame::Cpu(CpuFrame {
        width: 1,
        height: 2,
        format,
        color: Some(ColorInfo {
            space: ColorSpace::Srgb,
            range: ColorRange::Full,
            hdr: None,
        }),
        sequence: 91,
        timestamp_ns: 12345,
        bytes: vec![39, 10, 20, 30, 45, 198, 199, 0, 0, 0, 255],
        planes: vec![CpuPlane {
            offset: 1,
            stride: 6,
        }],
    })
}

fn encoded(bindings: &Bindings, format: PixelFormat, matrix: Option<ColorMatrix>) -> Vec<u8> {
    let scope = ProviderScope::new(Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into())));
    let mut hooks = bindings.picture_encoder(&scope.context(), matrix);
    let mut pixels = None;
    let frame = input(format);
    let expected_color = frame.color();
    let mut decision = Decision::fulfilled();
    hooks
        .run(
            frame,
            &mut decision,
            vibeshine_sdk::stream::frame_observation,
            |frame, d| {
                assert_eq!((frame.sequence(), frame.timestamp_ns()), (91, 12345));
                assert_eq!(frame.color(), expected_color);
                let EncoderFrame::Cpu(cpu) = frame else {
                    panic!()
                };
                assert_eq!((cpu.planes[0].offset, cpu.planes[0].stride), (1, 6));
                pixels = Some(cpu.bytes);
                d.fulfill(Ok(None))
            },
        )
        .unwrap();
    assert_eq!(decision, Decision::fulfilled());
    pixels.unwrap()
}

#[test]
fn frame_plan_runs_once_preserving_timing_layout_channels_and_alpha() {
    let plain = Bindings::default();
    let swap = ColorMatrix::new([[0, 0, 1000, 0], [0, 1000, 0, 0], [1000, 0, 0, 0]]).unwrap();
    assert_eq!(
        encoded(&plain, PixelFormat::Rgba8, Some(swap)),
        [39, 30, 20, 10, 45, 198, 199, 0, 0, 0, 255]
    );
    assert_eq!(
        encoded(&plain, PixelFormat::Rgba8, None),
        [39, 10, 20, 30, 45, 198, 199, 0, 0, 0, 255]
    );
    assert_eq!(
        encoded(&plain, PixelFormat::Rgba8, Some(tint())),
        [39, 133, 10, 15, 45, 198, 199, 128, 0, 0, 255]
    );
    assert_eq!(
        encoded(&plain, PixelFormat::Bgra8, Some(tint())),
        [39, 5, 10, 143, 45, 198, 199, 0, 0, 128, 255]
    );
}

fn video(input: FrameKind) -> EncoderConfig {
    EncoderConfig::new(
        Codec::H264,
        1280,
        720,
        FrameRate {
            numerator: 60,
            denominator: 1,
        },
        4_000_000,
        input,
    )
}

#[test]
fn unsupported_colors_preserve_the_frame_and_never_enable_gpu_tuning() {
    let mut ext = Extensions::default();
    let logger = Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into()));
    ext.listeners.add(Plan(StreamPlan::default()), &logger);
    let (mut bindings, _watch) = bind(&ext, None);
    Arc::get_mut(bindings.bound.as_mut().unwrap())
        .unwrap()
        .color = Some(tint());
    let mut config = video(FrameKind::DmaBuf);
    config.color.space = ColorSpace::Bt2020Pq;
    assert!(bindings.prepare_color(&mut config, &logger).is_none());
    assert!(ColorMatrix::from_tuning(&config.tuning).is_none());
    config.color.space = ColorSpace::Bt709;
    assert!(bindings.prepare_color(&mut config, &logger).is_none());
    assert_eq!(
        ColorMatrix::from_tuning(&config.tuning),
        cfg!(target_os = "linux").then_some(tint())
    );
    let mut config = video(FrameKind::Cpu(PixelFormat::Nv12));
    assert!(bindings.prepare_color(&mut config, &logger).is_none());
    assert!(config.tuning.is_empty());
    let EncoderFrame::Cpu(mut frame) = input(PixelFormat::Rgba8) else {
        panic!()
    };
    let original = frame.bytes.clone();
    frame.color.as_mut().unwrap().space = ColorSpace::Bt2020Pq;
    assert!(!transform(&mut frame, &Pixels::compile(tint())));
    frame.color = None;
    frame.planes[0].stride = usize::MAX;
    assert!(!transform(&mut frame, &Pixels::compile(tint())));
    assert_eq!(frame.bytes, original);
}

#[test]
#[ignore = "build the standalone SDK frame_plan example and set VIBESHINE_TEST_FRAME_PLAN_WORKER"]
fn signed_frame_plan_requires_specific_authority_on_every_play() -> Result<(), crate::Error> {
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use std::{fs, num::NonZeroUsize, path::PathBuf};
    use vibeshine::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog};
    use vibeshine_module_state::{
        VerifiedModule, package_worker,
        permissions::{self, Action, Review},
        session_config, signing_message,
    };
    use vibeshine_sdk::interfaces::InterfaceError;
    let worker = PathBuf::from(
        std::env::var_os("VIBESHINE_TEST_FRAME_PLAN_WORKER").expect("missing worker"),
    );
    let (db, pairing) = crate::tests::moonlight_pairing_fixture();
    let mut pairing = Arc::into_inner(pairing).unwrap();
    struct Package(PathBuf);
    impl Drop for Package {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let root = db.0.with_extension("color");
    fs::create_dir(&root)?;
    let _cleanup = Package(root.clone());
    let key = SigningKey::from_bytes(&[17; 32]);
    let path = root.join("graph.json");
    fs::write(
        root.join("plugin.pem"),
        key.verifying_key().to_public_key_pem(Default::default())?,
    )?;
    fs::write(
        &path,
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../sdk/host/examples/frame_plan.json"
        )),
    )?;
    let image = VerifiedModule::read_artifact(&worker)?;
    let sign = |manifest: &[u8]| -> Result<(), crate::Error> {
        let package = package_worker(image.clone(), manifest)?;
        fs::write(
            root.join("plugin.sig"),
            key.sign(&signing_message("example.color", &package)?)
                .to_bytes(),
        )?;
        fs::write(root.join("worker"), package)?;
        Ok(())
    };
    let store = pairing.host.database.clone();
    let decide = |r: Review, action| {
        permissions::decide(
            &store,
            permissions::Decision {
                owner: r.owner,
                scope: r.scope,
                artifact: r.artifact,
                revision: r.revision,
                action,
                confirm_combinations: vec![],
                optional: vec![],
            },
        )
    };
    let network = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let settings = pairing.plugin_settings.clone();
    let load = || session_config::load(&path, settings.clone(), network.clone());
    // The correct publisher and callback are insufficient without a grant.
    sign(br#"{"version":2,"drivers":[],"privileges":{"level":"user","optional":[{"interface":"vibeshine.worker","major":1,"operation":"frame_plan"}]}}"#)?;
    let denied = decide(
        session_config::review(&store, &path)?.remove(0),
        Action::Approve,
    )?;
    assert!(denied.approved.is_empty());
    let (original, _watch) = bind(
        &{
            let mut e = Extensions::default();
            e.listeners
                .add(Plan(StreamPlan::default()), &Logger::stderr("test"));
            e
        },
        None,
    );
    let info = original.bound.unwrap().info;
    {
        let graph = load()?;
        assert!(graph.provider_owner("example.color", 1).is_some());
        let grants = graph.hook_grants(FRAME_PLAN.name()).unwrap();
        let host = graph.builtin("moonlight", &grants)?;
        let reply = FRAME_PLAN.broadcast(&host, &info)?;
        assert!(matches!(reply[0].reply, Err(InterfaceError::Denied)));
    }
    sign(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../sdk/host/examples/frame_plan.manifest.json"
    )))?;
    let mut selected: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    selected["providers"][0]["session_scope"] = serde_json::json!({"applications":[1]});
    fs::write(&path, serde_json::to_vec(&selected)?)?;
    let pending = session_config::review(&store, &path)?.remove(0);
    assert!(load()?.provider_owner("example.color", 1).is_none());
    let approval = decide(pending, Action::Approve)?;
    let graph = load()?;
    {
        let grants = graph.hook_grants(FRAME_PLAN.name()).unwrap();
        let wrong = graph.builtin("other", &grants)?;
        assert!(matches!(
            FRAME_PLAN.broadcast(&wrong, &info)?[0].reply,
            Err(InterfaceError::Denied)
        ));
    }
    pairing = pairing.with_session_interfaces(graph);
    let (other, _other_watch) = pairing.extensions.begin(
        config(),
        &super::settings(),
        2,
        None,
        Instant::now() + Duration::from_secs(2),
    );
    let (first, watch) = bind(&pairing.extensions, None);
    let id = watch.session_id().unwrap();
    let (resumed, _) = bind(&pairing.extensions, Some(id));
    let mut config = video(FrameKind::Cpu(PixelFormat::Rgba8));
    let logger = Logger::stderr("frame-plan");
    let unchanged = other.prepare_color(&mut config, &logger);
    assert!(unchanged.is_none());
    assert_eq!(encoded(&other, PixelFormat::Rgba8, unchanged)[7], 0);
    for (n, b) in [first, resumed].into_iter().enumerate() {
        let plan = b.prepare_color(&mut config, &logger);
        assert_eq!(plan, Some(tint()));
        assert_eq!(encoded(&b, PixelFormat::Rgba8, plan)[7], 128);
        check_tinted_keyframe(b, &network, &root, n)?;
    }
    let revoked = decide(approval, Action::Revoke)?;
    assert!(
        bind(&pairing.extensions, Some(id))
            .0
            .prepare_color(&mut config, &logger)
            .is_none()
    );
    decide(revoked, Action::Approve)?;
    assert!(
        bind(&pairing.extensions, None)
            .0
            .prepare_color(&mut config, &logger)
            .is_none()
    );
    Ok(())
}

// Exercise the real encoder hook on the first picture, including resume.
pub(super) fn encode_keyframe(
    bindings: Bindings,
    network: &vibeshine::NetworkHost,
) -> Result<Vec<u8>, crate::Error> {
    use vibeshine::encoder::{EncoderRegistry, EncoderSelection};
    let mut registry = EncoderRegistry::default();
    let logger = Logger::stderr("frame-plan");
    registry.add_builtin(
        "vibeshine.encode",
        Arc::new(vibeshine_encode::FfmpegProvider::default()),
        logger.clone(),
    );
    let mut config = video(FrameKind::Cpu(PixelFormat::Rgba8));
    config.width = 320;
    config.height = 180;
    let color = bindings.prepare_color(&mut config, &logger);
    let encoder = registry.start_with_hooks(
        config,
        network.manage_request(|_| {}),
        EncoderSelection::Require("software".into()),
        move |ctx| bindings.picture_encoder(ctx, color),
    )?;
    encoder.activate(network.manage_session(|_| {}))?;
    let mut sequence = 0;
    let units = crate::encoder::check_keyframe(&encoder, |_| {
        sequence += 1;
        Ok(Some(EncoderFrame::Cpu(CpuFrame {
            width: 320,
            height: 180,
            format: PixelFormat::Rgba8,
            color: Some(ColorInfo {
                space: ColorSpace::Srgb,
                range: ColorRange::Full,
                hdr: None,
            }),
            sequence,
            timestamp_ns: sequence * 16_666_667,
            bytes: [0, 0, 0, 255].repeat(320 * 180),
            planes: vec![CpuPlane {
                offset: 0,
                stride: 320 * 4,
            }],
        })))
    })?;
    Ok(units.into_iter().flat_map(|unit| unit.bytes).collect())
}

// For a headless Windows lab without ffmpeg.exe, retain the elementary streams
// in a new test directory for independent decoding on the controller.
fn check_tinted_keyframe(
    bindings: Bindings,
    network: &vibeshine::NetworkHost,
    root: &std::path::Path,
    index: usize,
) -> Result<(), crate::Error> {
    let bytes = encode_keyframe(bindings, network)?;
    let export = std::env::var_os("VIBESHINE_TEST_EXPORT_KEYFRAMES").map(std::path::PathBuf::from);
    let path = export
        .as_deref()
        .unwrap_or(root)
        .join(format!("frame-{index}.h264"));
    {
        use std::io::Write;
        let mut out = std::fs::File::create_new(&path)?;
        out.write_all(&bytes)?;
    }
    if export.is_none() {
        let decoded = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-xerror", "-i"])
            .arg(&path)
            .args(["-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo", "-"])
            .output()?;
        assert!(
            decoded.status.success(),
            "{}",
            String::from_utf8_lossy(&decoded.stderr)
        );
        assert_eq!(decoded.stdout.len(), 320 * 180 * 3);
        assert!(
            decoded
                .stdout
                .as_chunks::<3>()
                .0
                .iter()
                .all(|&[r, g, b]| r.abs_diff(128) <= 6 && g <= 6 && b <= 6)
        );
    }
    Ok(())
}

#[test]
fn a_busy_retry_reuses_the_already_transformed_frame() {
    let (video, submissions) = crate::encoder::test_busy_encoder(|ctx| {
        Bindings::default().picture_encoder(ctx, Some(tint()))
    });
    let mut frame = Some(EncoderFrame::Cpu(CpuFrame {
        width: 16,
        height: 16,
        format: PixelFormat::Rgba8,
        color: None,
        sequence: 7,
        timestamp_ns: 125,
        bytes: [0, 0, 0, 255].repeat(16 * 16),
        planes: vec![CpuPlane {
            offset: 0,
            stride: 64,
        }],
    }));
    let output = crate::encoder::check_keyframe(&video, |_| Ok(frame.take())).unwrap();
    assert_eq!((output[0].sequence, output[0].timestamp_ns), (7, 125));
    assert_eq!(*submissions.lock().unwrap(), [[128, 0, 0, 255]; 2]);
}
