use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use vibeshine_sdk::{logging::Diagnostic, session::ColorMatrix};

fn dma_buf() -> EncoderConfig {
    EncoderConfig::new(
        Codec::H264,
        320,
        180,
        FrameRate {
            numerator: 60,
            denominator: 1,
        },
        6_000_000,
        FrameKind::DmaBuf,
    )
}

#[test]
fn color_plan_requires_a_qualified_sdr_conversion() {
    let mut config = dma_buf();
    for route in [
        "vibeshine.nvenc/nvenc",
        "vibeshine.encode/nvenc_legacy",
        "vibeshine.encode/software",
        "vibeshine.pyrowave/pyrowave",
    ] {
        assert!(playback::supports_color_matrix(route, &config));
    }
    for route in ["vibeshine.encode/vaapi", "external/software"] {
        assert!(!playback::supports_color_matrix(route, &config));
    }
    config.color.space = ColorSpace::Bt601;
    assert!(!playback::supports_color_matrix(
        "vibeshine.pyrowave/pyrowave",
        &config
    ));
    assert!(playback::supports_color_matrix(
        "vibeshine.nvenc/nvenc",
        &config
    ));
    for space in [ColorSpace::Bt2020, ColorSpace::Bt2020Pq] {
        config.color.space = space;
        assert!(!playback::supports_color_matrix(
            "vibeshine.nvenc/nvenc",
            &config
        ));
    }
    config.color.space = ColorSpace::Bt709;
    config
        .tuning
        .insert("rtx_hdr_active".into(), TuningValue::Bool(true));
    assert!(!playback::supports_color_matrix(
        "vibeshine.nvenc/nvenc",
        &config
    ));
    config.tuning.clear();
    config.input = FrameKind::Cpu(PixelFormat::Bgra8);
    assert!(!playback::supports_color_matrix(
        "vibeshine.encode/software",
        &config
    ));
}

#[test]
fn color_plan_follows_the_selected_route_across_probe_and_reopen() {
    let host = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(8).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let matrix = ColorMatrix::new([[500, 0, 0, 500], [0, 500, 0, 0], [0, 0, 500, 0]]).unwrap();
    for (builtin, planned) in [(true, true), (false, true), (false, false)] {
        let mut config = dma_buf();
        config.tuning.insert("qp".into(), TuningValue::Integer(24));
        if planned {
            matrix.write_tuning(&mut config.tuning);
        }
        let warnings = Arc::new(AtomicUsize::new(0));
        let logger = Logger::with_diagnostics({
            let count = warnings.clone();
            move |event| {
                if let Diagnostic::Warning(w) = event
                    && w.operation == "encoder.color"
                {
                    count.fetch_add(1, Ordering::SeqCst);
                }
                Err(std::io::Error::other("test sink unavailable"))
            }
        });
        let provider = Arc::new(TestProvider {
            reopen_on_bitrate: true,
            ..Default::default()
        });
        let mut registry = EncoderRegistry::default();
        registry.set_color_matrix_support(playback::supports_color_matrix);
        // Even with an identical route name, only a built-in can implement
        // this host plan. Signed registration also reserves these names.
        let rejected = Arc::new(TestProvider {
            reject_probe: true,
            ..Default::default()
        });
        if builtin {
            // Reject an earlier configured candidate during both discovery
            // and PLAY. The compatible fallback must keep the original plan.
            registry.add_configured("example.encoder", rejected.clone(), logger.clone());
            registry.add_builtin(FFMPEG_PROVIDER, provider.clone(), logger.clone());
        } else {
            registry.add_configured(FFMPEG_PROVIDER, provider.clone(), logger.clone());
        }
        let selection = EncoderSelection::Require("software".into());
        assert!(registry.qualifies_offer(&config, &selection, &logger));
        assert_eq!(warnings.load(Ordering::SeqCst), 0);
        let video = registry
            .start_with_logger_and_hooks(
                config.clone(),
                host.manage_request(check_stopped),
                selection,
                logger,
                |_| EncoderHooks::default(),
            )
            .unwrap();
        assert_eq!(
            video
                .control(EncoderControl::SetBitrate(3_000_000))
                .unwrap(),
            ControlResult::Applied
        );
        assert_eq!(
            warnings.load(Ordering::SeqCst),
            usize::from(planned && !builtin)
        );
        let mut unplanned = config.clone();
        ColorMatrix::clear_tuning(&mut unplanned.tuning);
        if builtin {
            assert_eq!(
                *rejected.probed.lock().unwrap(),
                [unplanned.clone(), unplanned]
            );
            assert!(rejected.opened.lock().unwrap().is_empty());
        } else {
            config = unplanned;
        }
        let mut reopened = config.clone();
        reopened.bitrate_bps = 3_000_000;
        assert_eq!(
            *provider.probed.lock().unwrap(),
            [config.clone(), config.clone(), reopened.clone()]
        );
        assert_eq!(*provider.opened.lock().unwrap(), [config, reopened]);
    }
}
