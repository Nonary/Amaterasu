//! Standalone host and worker for hardware_processor.py. Linked only for
//! this opt-in hardware run, never into the broker or packaged distribution.
use std::{
    env,
    fs::{File, OpenOptions},
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::Path,
    time::{Duration, Instant},
};
use streaming_host_sdk::{
    frame_processor::{self, Format, Frame, Processor},
    logging::{FailureAction, Logger, Warning},
    outcome::Decision as Outcome,
    privileges::EFFECTIVE_GRANTS_ENV,
    stream::dmabuf::{DmaBufFrame, DmaBufPlane, FrameColor},
};
use vibeshine_module_state::{
    Database, Error, VerifiedModule,
    interfaces::processor::ProcessorConfig,
    permissions::{self, Action, Decision, Review, Status},
};

const FORMAT: Format = Format {
    width: 256,
    height: 256,
};
unsafe extern "C" {
    fn wait_native(fd: i32) -> i32;
    fn start_processor() -> i32;
    fn stop_processor();
    fn surface(node: i32) -> i32;
    fn fence(fd: i32) -> i32;
    fn pattern(fd: i32, sequence: i32, verify: i32) -> i32;
    fn mirror(src: i32, dst: i32) -> i32;
}

fn owned(fd: i32) -> io::Result<OwnedFd> {
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: All three constructors return a fresh descriptor on success.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

struct Mirror(Logger);
impl Drop for Mirror {
    fn drop(&mut self) {
        // SAFETY: Only one processor exists, successfully opened on this thread.
        unsafe { stop_processor() };
    }
}
impl Processor for Mirror {
    fn process(&mut self, frame: Frame<'_>, decision: &mut Outcome) -> io::Result<OwnedFd> {
        // Fault injections use sequence numbers outside the measured sample.
        if frame.sequence == 41001 {
            return decision.fulfill(Ok(File::open("/dev/null")?.into()));
        }
        if frame.sequence == 42001 {
            std::thread::sleep(Duration::from_secs(5));
        }
        // SAFETY: Both checked linear 256x256 descriptors stay borrowed for
        // the call. The broker retains the allocation through GPU completion.
        let fd = unsafe { mirror(frame.input.as_raw_fd(), frame.output.as_raw_fd()) };
        if fd < 0 {
            *decision = Outcome::explained(
                &self.0,
                Warning::new(
                    "Could not mirror frame",
                    "VA-API submission failed",
                    "The qualification run will discard this destination.",
                )
                .for_operation("frame.process", FailureAction::FailOperation),
            );
            return Err(io::Error::other("VideoProc failed"));
        }
        decision.fulfill(owned(fd))
    }
}

fn frame(node: &File, sequence: i32) -> Result<DmaBufFrame, Error> {
    // SAFETY: The render node and its new export remain live, and pattern
    // only accesses a complete linear allocation from this fixture.
    let dma_buf = owned(unsafe { surface(node.as_raw_fd()) })?;
    if sequence > 0 {
        assert_eq!(unsafe { pattern(dma_buf.as_raw_fd(), sequence, 0) }, 0);
    }
    let acquire_fence = Some(owned(unsafe { fence(dma_buf.as_raw_fd()) })?);
    Ok(DmaBufFrame {
        width: FORMAT.width,
        height: FORMAT.height,
        fourcc: u32::from_le_bytes(*b"XR24"),
        modifier: 0,
        sequence: sequence as u64,
        timestamp_ns: sequence as u64 * 1_000_000,
        color: FrameColor::Srgb,
        gamma_lut: None,
        planes: vec![DmaBufPlane {
            dma_buf,
            acquire_fence,
            pitch: FORMAT.width * 4,
            offset: 0,
        }],
    })
}

fn main() -> Result<(), Error> {
    if env::var_os(EFFECTIVE_GRANTS_ENV).is_some() {
        frame_processor::serve(|format, ctx| {
            if format != FORMAT {
                return Err(io::ErrorKind::Unsupported.into());
            }
            // SAFETY: Called exactly once, before this process starts VPP.
            if unsafe { start_processor() } != 0 {
                return Err(io::Error::other("VideoProc initialization failed"));
            }
            Ok(Mirror(ctx.logger().clone()))
        })?;
        return Ok(());
    }

    let db = Database::open(Path::new(&env::args_os().nth(2).unwrap()))?;
    let module = VerifiedModule::verify_files(
        "fixture.gpu",
        Path::new("pub"),
        Path::new("package"),
        Path::new("sig"),
    )?;
    let mut config = ProcessorConfig {
        resource: "fixture.video".into(),
        render_node: env::args_os().nth(1).unwrap().into(),
        format: FORMAT,
        account: None,
    };
    let pending = config.review(&module, &db)?;
    assert_eq!(pending.status, Status::Pending);
    assert_eq!(pending.available.len(), 1);
    assert_eq!(pending.available[0].operation, "process");
    assert!(config.open(&module, &db).is_err());
    let decide = |review: Review, action| {
        permissions::decide(
            &db,
            Decision {
                owner: review.owner,
                artifact: review.artifact,
                scope: review.scope,
                revision: review.revision,
                action,
                confirm_combinations: vec![],
                optional: vec![],
            },
        )
    };
    let approved = decide(pending, Action::Approve)?;
    config.resource = "fixture.other".into();
    assert_eq!(config.review(&module, &db)?.status, Status::Pending);
    assert!(config.open(&module, &db).is_err());
    config.resource = "fixture.video".into();
    let node = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&config.render_node)?;
    let start = Instant::now();
    let mut session = config.open(&module, &db)?;
    let open_us = start.elapsed().as_micros();
    let deadline = || Instant::now() + Duration::from_millis(1_500);
    // One VA context per route. Both use the same device and native code.
    // Include acquire and final completion waits. Allocate, fill, and
    // independently inspect the entire output outside the measured window.
    let start = Instant::now();
    assert_eq!(unsafe { start_processor() }, 0);
    let native_us = start.elapsed().as_micros();
    // Columns are direct/direct (noise), direct/isolated (treatment).
    // Counterbalance both pair order and which member runs first.
    let mut pairs = Vec::new();
    let mut first = [0; 4];
    for sequence in 1..=272 {
        let mut pair = [0u128; 4];
        let order = (sequence - 1) as usize % 4;
        for position in 0..4 {
            let column = position ^ order;
            let signed = column == 3;
            let input = frame(&node, sequence)?;
            let mut output = frame(&node, 0)?;
            let start = Instant::now();
            if signed {
                let reply = session.process(input, output, deadline())?;
                reply.decision.check_result(true)?;
                output = reply.result.ok_or("missing output")?;
            } else {
                // SAFETY: host-generated matching exports remain alive until
                // the final sync_file. No other operation uses this context.
                let src = &input.planes[0];
                let dst = &mut output.planes[0];
                unsafe {
                    assert_eq!(
                        wait_native(src.acquire_fence.as_ref().unwrap().as_raw_fd()),
                        0
                    );
                    assert_eq!(
                        wait_native(dst.acquire_fence.as_ref().unwrap().as_raw_fd()),
                        0
                    );
                    let done = owned(mirror(src.dma_buf.as_raw_fd(), dst.dma_buf.as_raw_fd()))?;
                    assert_eq!(wait_native(done.as_raw_fd()), 0);
                    dst.acquire_fence = Some(done);
                }
                output.sequence = input.sequence;
                output.timestamp_ns = input.timestamp_ns;
            }
            pair[column] = start.elapsed().as_nanos();
            assert_eq!(output.sequence, sequence as u64);
            assert_eq!(output.timestamp_ns, sequence as u64 * 1_000_000);
            assert!(output.planes[0].acquire_fence.is_some());
            // SAFETY: process returns only after a successful native sync file.
            assert_eq!(
                unsafe { pattern(output.planes[0].dma_buf.as_raw_fd(), sequence, 1) },
                0
            );
        }
        if sequence == 1 {
            first = pair;
        } else if sequence > 16 {
            pairs.push(pair)
        }
    }
    unsafe { stop_processor() };
    let revoked = decide(approved, Action::Revoke)?;
    assert!(
        session
            .process(frame(&node, 37)?, frame(&node, 0)?, deadline())
            .is_err()
    );
    assert!(config.open(&module, &db).is_err());
    let approved = decide(revoked, Action::Approve)?;
    let mut fresh = config.open(&module, &db)?;
    let mut missing = frame(&node, 38)?;
    missing.planes[0].acquire_fence = None;
    assert!(
        fresh
            .process(missing, frame(&node, 0)?, deadline())
            .is_err()
    );
    assert!(
        fresh
            .process(frame(&node, 39)?, frame(&node, 0)?, deadline())
            .is_err()
    );
    let mut aliased = config.open(&module, &db)?;
    let source = frame(&node, 41)?;
    let mut target = frame(&node, 0)?;
    target.planes[0].dma_buf = source.planes[0].dma_buf.try_clone()?;
    assert!(aliased.process(source, target, deadline()).is_err());
    // Keep a healthy worker ready while two separate sessions fail.
    let mut fresh = config.open(&module, &db)?;
    for fault in [41001, 42001] {
        let mut failing = config.open(&module, &db)?;
        let start = Instant::now();
        assert!(
            failing
                .process(
                    frame(&node, fault)?,
                    frame(&node, 0)?,
                    start + Duration::from_millis(100)
                )
                .is_err()
        );
        assert!(start.elapsed() < Duration::from_secs(2));
    }
    let output = fresh
        .process(frame(&node, 40)?, frame(&node, 0)?, deadline())?
        .result
        .unwrap();
    assert_eq!(
        unsafe { pattern(output.planes[0].dma_buf.as_raw_fd(), 40, 1) },
        0
    );
    decide(approved, Action::Revoke)?;
    println!(
        "PASS signed User i915 VideoProc 256x256 mirror, 272 matched frames, reapproval, rejected alias, missing acquire and invalid release fences, timeout, independent recovery. worker_open_us={open_us} direct_open_us={native_us} first_ns={first:?} aa_ab_ns={pairs:?}"
    );
    Ok(())
}
