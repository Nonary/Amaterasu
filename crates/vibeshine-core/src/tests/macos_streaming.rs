//! Exercise the real encrypted RTSP startup without recording the desktop.
//! Core Graphics resolves the display. A linked replacement supplies the pixels.
use super::*;
use crate::capture::MacCapture;
use std::sync::atomic::{AtomicUsize, Ordering};
use vibeshine::desktop_session::CadencedCapture;
use vibeshine_display_engine::macos::capture_clock_ns;
use vibeshine_module_state::operation::{self, Next};
use vibeshine_sdk::{encoder::EncoderFrame, outcome::Decision};

#[test]
#[ignore = "requires an active macOS display and VideoToolbox, uses generated Core Video buffers"]
fn encrypted_play_uses_the_selected_replacement_and_decorator() {
    let main = crate::capture::CaptureOutput::select(None).unwrap();
    assert!(
        vibeshine_display_engine::macos::active_outputs()
            .unwrap()
            .contains(&main)
    );
    let db = Database::new();
    let opened = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(AtomicUsize::new(0));
    let mut s = Service::configure(&db, |pairing| {
        let opens = opened.clone();
        let hits = seen.clone();
        pairing
            .with_capture_plugins(|plugins| {
                plugins.replace_for(
                    "fixture.desktop",
                    "Generated desktop",
                    [],
                    move |_, ctx, request| {
                        assert_eq!((request.width, request.height), (640, 480));
                        assert_ne!(request.output.display_id, 0);
                        assert_eq!(request.input(), MacCapture::input());
                        opens.fetch_add(1, Ordering::SeqCst);
                        let source = MacCapture::test_pattern(request.width, request.height, ctx)?;
                        Ok(operation::capture(
                            ctx,
                            CadencedCapture::new(
                                source,
                                Duration::from_secs(1) / request.fps,
                                capture_clock_ns,
                                EncoderFrame::retain_cv_pixel_buffer,
                            ),
                        ))
                    },
                )?;
                plugins.decorate_for("fixture.count", "Count samples", [], move |_, _, _| {
                    let hits = hits.clone();
                    Ok(
                        move |input: &mut (),
                              next: Next<'_, (), Option<EncoderFrame>>,
                              _: &mut Decision| {
                            let frame = next.call(input)?;
                            if frame.is_some() {
                                hits.fetch_add(1, Ordering::SeqCst);
                            }
                            Ok(frame)
                        },
                    )
                })
            })
            .unwrap()
    });
    let manager = s.pairing.plugin_manager();
    manager
        .save(
            "capture.acquire",
            manager.snapshot("capture.acquire").unwrap().revision,
            [("provider".into(), "fixture.desktop".into())].into(),
        )
        .unwrap();
    manager
        .set_enabled(
            "fixture.count",
            manager.snapshot("fixture.count").unwrap().revision,
            true,
        )
        .unwrap();
    s.enable_streaming();
    let mut config = s.pairing.config.snapshot().unwrap().value.wire();
    assert_eq!(config["virtual_display_mode"], "disabled");
    config["stream_audio"] = false.into();
    s.pairing.config.save(&config, true, None).unwrap();
    let device = Device::new();
    s.pairing.host.trust(&device.cert, None).unwrap();
    let query = |path| https(&s.server, &s.pairing.host.cert, Some(&device), path);
    let launch = query(
        "/launch?appid=1&mode=640x480x60&localAudioPlayMode=0&rikey=81818181818181818181818181818181&rikeyid=-7",
    );
    let reply = encrypted_h264_play(&launch, &[0x81; 16]);
    assert!(reply.starts_with("RTSP/1.0 200"), "{reply}");
    assert_eq!(opened.load(Ordering::SeqCst), 1);
    assert!(seen.load(Ordering::SeqCst) > 0);
    assert_eq!(field(&query("/cancel"), "cancel"), "1");
}
