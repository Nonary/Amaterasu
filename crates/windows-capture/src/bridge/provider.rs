//! Implementation exported by windows_capture.dll. Never enter the updater
//! from the DLL. Selection and authority belong to the calling application.
use super::*;

static API: Table = Table {
    version: 1,
    size: size_of::<Table>() as u32,
    open: Some(open),
    poll: Some(poll),
    release: Some(crate::wire::release),
    close: Some(close),
};

#[doc(hidden)]
pub fn provider_api() -> *const c_void {
    std::ptr::from_ref(&API).cast()
}

struct Provider {
    source: Backend,
    clock: PresentationClock,
    format: CaptureFormat,
    logger: Logger,
}

unsafe extern "C" fn open(data: *const u8, len: usize, log: Log, context: usize) -> usize {
    catch_unwind(|| {
        if data.is_null() || len > 64 * 1024 {
            return None;
        }
        // SAFETY: request is borrowed from the capture thread only for open.
        let request: Request =
            serde_json::from_slice(unsafe { std::slice::from_raw_parts(data, len) }).ok()?;
        let logger = Logger::with_diagnostics(move |event| {
            let bytes = serde_json::to_vec(event)?;
            // SAFETY: the session holds a stable host logger through close.
            // No asynchronous callback uses the logger after the session closes.
            unsafe { log(context, bytes.as_ptr(), bytes.len()) };
            Ok(())
        });
        let start = || -> CaptureResult<Provider> {
            let clock = PresentationClock::open()?;
            let monitor = gdi::select(Some(&request.name))?;
            gdi::verify_devices(&request.name, &request.devices)?;
            let mut pinned = monitor.output();
            pinned.adapter = request.format.adapter.clone();
            let (mut source, format) =
                Backend::builtin(request.route, monitor, Some(&pinned), request.size, &logger)?;
            if format != request.format {
                let _ = source.cleanup();
                return Err(CaptureError::new(
                    "The selected Windows route changed its frame format",
                ));
            }
            Ok(Provider {
                source,
                clock,
                format,
                logger: logger.clone(),
            })
        };
        match start() {
            Ok(provider) => Some(Box::into_raw(Box::new(provider)) as usize),
            Err(error) => {
                let _ = logger.record_warning(
                    Warning::new(
                        "The updated desktop capture provider could not start",
                        &error.to_string(),
                        "The host can retry with its built-in provider.",
                    )
                    .for_operation("capture.open", FailureAction::UseFallback),
                );
                None
            }
        }
    })
    .ok()
    .flatten()
    .unwrap_or(0)
}

unsafe extern "C" fn poll(token: usize, sequence: u64, out: *mut Frame) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if token == 0 || out.is_null() {
            return -1;
        }
        // SAFETY: only the owning capture thread can call poll, before close.
        let provider = unsafe { &mut *(token as *mut Provider) };
        let reason = match provider.source.pull(&provider.clock, sequence) {
            Ok(None) => return 0,
            Ok(Some(picture)) => match Frame::export(picture, &provider.format, sequence) {
                Some(frame) => {
                    // SAFETY: caller provides a writable v1 frame. The token
                    // now belongs to the caller until one matching release.
                    unsafe { out.write(frame) };
                    return 1;
                }
                None => "The updated provider returned an incompatible frame".to_owned(),
            },
            Err(error) => error.to_string(),
        };
        let _ = provider.logger.record_warning(
            Warning::new(
                "The updated desktop capture provider failed",
                &reason,
                "The host can retry the same pinned monitor with built-in capture.",
            )
            .for_operation("capture.frame", FailureAction::UseFallback),
        );
        -1
    }))
    .unwrap_or(-1)
}

unsafe extern "C" fn close(token: usize) -> i32 {
    catch_unwind(|| {
        if token == 0 {
            return -1;
        }
        // SAFETY: the session token is consumed once on its original thread.
        let mut provider = unsafe { Box::from_raw(token as *mut Provider) };
        if let Err(reason) = provider.source.cleanup() {
            let _ = provider.logger.record_warning(
                Warning::new(
                    "Windows capture module cleanup was incomplete",
                    reason.reason(),
                    "The host continues independent cleanup.",
                )
                .for_operation("capture.cleanup", FailureAction::Degrade),
            );
            return -1;
        }
        0
    })
    .unwrap_or(-1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_checks_version_size_and_all_calls_before_open() {
        let mut table = Table {
            version: 1,
            size: size_of::<Table>() as u32,
            open: Some(open),
            poll: Some(poll),
            release: Some(crate::wire::release),
            close: Some(close),
        };
        let valid = |table: &Table| {
            // SAFETY: an aligned immutable table covers the fixed header and v1 body.
            unsafe { Api::read(std::ptr::from_ref(table).cast()) }.is_some()
        };
        assert!(valid(&table));
        table.version = 2;
        assert!(!valid(&table));
        table.version = 1;
        table.size -= 1;
        assert!(!valid(&table));
        table.size += 1;
        table.release = None;
        assert!(!valid(&table));
    }

    #[test]
    fn dll_table_distinguishes_idle_from_failure_and_retains_a_frame_after_close() {
        use crate::platform::tests::BackendFixture;
        use vibeshine_sdk::encoder::{CpuFrame, CpuPlane};
        let format = CaptureFormat {
            width: 2,
            height: 2,
            input: FrameKind::Cpu(PixelFormat::Bgra8),
            adapter: None,
        };
        let picture = Picture {
            frame: EncoderFrame::Cpu(CpuFrame {
                width: 2,
                height: 2,
                format: PixelFormat::Bgra8,
                color: Some(SDR_COLOR),
                sequence: 7,
                timestamp_ns: 9,
                bytes: vec![101; 16],
                planes: vec![CpuPlane {
                    offset: 0,
                    stride: 8,
                }],
            }),
            replay: false,
            degraded: None,
        };
        let frames = [
            Ok(None),
            Err(CaptureError::new("fixture")),
            Ok(Some(picture)),
        ]
        .into();
        let owner = Provider {
            source: Backend::Fixture(BackendFixture::Frames(frames)),
            clock: PresentationClock(1),
            format: format.clone(),
            logger: Logger::stderr("capture.fixture"),
        };
        let token = Box::into_raw(Box::new(owner)) as usize;
        let mut frame = Frame::default();
        // SAFETY: this test is the only owner of the session token. It closes
        // once, then consumes the independently owned frame lease.
        unsafe {
            let api = Api::read(provider_api()).unwrap();
            assert_eq!((api.poll)(token, 7, &mut frame), 0);
            assert_eq!((api.poll)(token, 7, &mut frame), -1);
            assert_eq!((api.poll)(token, 7, &mut frame), 1);
            assert_eq!((api.close)(token), 0);
            let image = frame.import(api.release, &format, 7).unwrap();
            let EncoderFrame::Cpu(cpu) = image.frame else {
                panic!("wrong frame type")
            };
            assert_eq!(cpu.bytes, vec![101; 16]);
        }
    }
}
