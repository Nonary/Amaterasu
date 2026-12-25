use super::*;
use crate::{PluginManager, capture::CaptureOutput, tests::Database};
use vibeshine_module_state::operation::{self, Next};
use vibeshine_sdk::{
    encoder::{CpuFrame, CpuPlane, PixelFormat},
    stream::VideoProvider,
};

fn request() -> CaptureRequest {
    #[cfg(windows)]
    {
        CaptureRequest {
            output: CaptureOutput::fixture(),
            route: crate::capture::CaptureRoute::Gdi,
            width: 16,
            height: 16,
            fps: 60,
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut output = CaptureOutput::default();
        output.display_id = 24;
        output.width = 640;
        output.height = 360;
        CaptureRequest::new(output, 16, 16, 60)
            .with_input(vibeshine_sdk::encoder::FrameKind::Cpu(PixelFormat::Bgra8))
    }
}

struct Source(u8);
impl CaptureProvider for Source {
    type Frame = EncoderFrame;

    fn capture(&mut self, decision: &mut Decision) -> ProviderResult<Option<EncoderFrame>> {
        Ok(decision.fulfill(Some(EncoderFrame::Cpu(CpuFrame {
            width: 16,
            height: 16,
            format: PixelFormat::Bgra8,
            color: None,
            sequence: 1,
            timestamp_ns: 123,
            planes: vec![CpuPlane {
                stride: 64,
                offset: 0,
            }],
            bytes: vec![self.0; 16 * 64],
        }))))
    }
}

struct ReadPixel;
impl VideoProvider<EncoderFrame> for ReadPixel {
    type Output = u8;
    fn encode(
        &mut self,
        frame: EncoderFrame,
        decision: &mut Decision,
    ) -> ProviderResult<Option<u8>> {
        let EncoderFrame::Cpu(cpu) = frame else {
            panic!("expected the supplied CPU frame")
        };
        Ok(decision.fulfill(Some(cpu.bytes[0])))
    }
}

#[test]
fn desktop_capture_plugins_reuse_an_existing_manager_without_pairing_or_desktop_access() {
    let database = Database::new();
    let m = PluginManager::open(&database.0).unwrap();
    let desktop = DesktopCapture::register(&m, |builder| {
        builder.replace_for("test.source", "Solid frame", [], |_, ctx, pinned| {
            assert_eq!(pinned, &request());
            Ok(operation::capture(ctx, Source(30)))
        })?;
        builder.decorate_for("test.filter", "Add one", [], |_, _, pinned| {
            assert_eq!(pinned, &request());
            Ok(
                move |item: &mut (), next: Next<'_, (), Option<EncoderFrame>>, _: &mut Decision| {
                    let mut frame = next.call(item)?;
                    if let Some(EncoderFrame::Cpu(cpu)) = &mut frame {
                        cpu.bytes[0] += 1;
                    }
                    Ok(frame)
                },
            )
        })
    })
    .unwrap();
    let video = VideoLayer::start(|| Ok(ReadPixel)).unwrap();
    let own = || {
        desktop
            .start_with_provider(
                request(),
                &video,
                |_, _, _| {},
                |pinned, _| {
                    assert_eq!(pinned, &request());
                    Ok(Source(20))
                },
            )
            .unwrap()
    };
    let select = |id: &str| {
        m.save(
            "capture.acquire",
            m.snapshot("capture.acquire").unwrap().revision,
            [("provider".into(), id.into())].into(),
        )
        .unwrap()
    };
    let original = own();
    m.set_enabled(
        "test.filter",
        m.snapshot("test.filter").unwrap().revision,
        true,
    )
    .unwrap();
    let decorated = own();
    select("test.source");
    // A native desktop open cannot supply this fictitious monitor. The
    // replacement must be selected before any native provider initialization.
    let replacement = desktop.start(request(), &video, |_, _, _| {}).unwrap();
    select("capture.acquire");
    let restored = own();
    for (worker, pixel) in [
        (original, 20),
        (decorated, 21),
        (replacement, 31),
        (restored, 21),
    ] {
        assert_eq!(worker.request_frame().unwrap().wait().unwrap(), Some(pixel));
    }
}
