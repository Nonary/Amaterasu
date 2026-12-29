//! Measure one round trip through the capture and video workers at a time.
//! Run `cargo run --release --example plugin_baseline -- 10000 0 1000`
//! with iterations, hooks per stage (0–32) and warmup iterations. Repeat with
//! depths 1 and 3. Compare like builds under similar scheduler load.
//!
//! The timer includes queues, worker scheduling, callbacks and reply delivery.
//! The movable eight-byte token models a handle. No GPU, codec or IPC is used.
//! CSV output and verification run outside the timed region.

use std::{
    error::Error,
    io::{self, Write},
    time::{Duration, Instant},
};
use streaming_host_sdk::{
    outcome::Decision,
    stream::{CaptureHooks, CaptureProvider, ProviderResult, VideoHooks, VideoProvider},
};
use vibeshine::stream_layers::{CaptureLayer, VideoLayer};

struct Frame {
    sequence: u32,
    stage: u32,
}

impl Frame {
    // A skipped, duplicate or reordered hook must invalidate the entire run.
    fn visit(&mut self, expected: u32) {
        self.stage = if self.stage == expected {
            expected + 1
        } else {
            u32::MAX
        };
    }
}

struct Source(u32);

impl CaptureProvider for Source {
    type Frame = Frame;

    fn capture(&mut self, decision: &mut Decision) -> ProviderResult<Option<Frame>> {
        self.0 += 1;
        decision.fulfill(Ok(Some(Frame {
            sequence: self.0,
            stage: 0,
        })))
    }
}

struct Sink;

impl VideoProvider<Frame> for Sink {
    type Output = (u32, u32);

    fn encode(
        &mut self,
        frame: Frame,
        decision: &mut Decision,
    ) -> ProviderResult<Option<Self::Output>> {
        decision.fulfill(Ok(Some((frame.sequence, frame.stage))))
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let iterations = args
        .next()
        .map(|s| s.parse::<u32>())
        .transpose()?
        .unwrap_or(10_000);
    let depth = args
        .next()
        .map(|s| s.parse::<u32>())
        .transpose()?
        .unwrap_or(0);
    let warmup = args
        .next()
        .map(|s| s.parse::<u32>())
        .transpose()?
        .unwrap_or(1_000);
    if args.next().is_some() || depth > 32 || iterations == 0 {
        return Err("usage: plugin_baseline [iterations] [hooks_per_stage 0..32] [warmup]".into());
    }
    let total = warmup
        .checked_add(iterations)
        .ok_or("too many iterations")?;
    let mut samples = Vec::new();
    samples.try_reserve_exact(iterations as usize)?;

    let video = VideoLayer::start(move || {
        let mut hooks = VideoHooks::<Frame, (u32, u32)>::default();
        for index in 0..depth {
            hooks.push(move |mut frame, next, _| {
                frame.visit(depth + index);
                next.call(frame)
            });
        }
        Ok(hooks.wrap(Sink))
    })?;
    let capture = CaptureLayer::start(
        move || {
            let mut hooks = CaptureHooks::<Frame>::default();
            for index in 0..depth {
                hooks.push(move |(), next, _| {
                    let mut result = next.call(())?;
                    if let Some(frame) = &mut result {
                        // Capture edits on return, innermost first.
                        frame.visit(depth - index - 1);
                    }
                    Ok(result)
                });
            }
            Ok(hooks.wrap(Source(0)))
        },
        &video,
    )?;

    for sequence in 1..=total {
        let start = Instant::now();
        let output = capture
            .request_frame()?
            .wait_timeout(Duration::from_secs(5))?;
        let elapsed = start.elapsed();
        if output != Some((sequence, depth * 2)) {
            return Err(format!("unexpected handoff at frame {sequence}: {output:?}").into());
        }
        if sequence > warmup {
            samples.push(elapsed);
        }
    }
    drop(capture);
    drop(video);

    let mut out = io::BufWriter::new(io::stdout().lock());
    writeln!(out, "hooks_per_stage,iteration,elapsed_ns")?;
    for (i, elapsed) in samples.iter().enumerate() {
        writeln!(out, "{depth},{},{}", i + 1, elapsed.as_nanos())?;
    }
    out.flush()?;
    Ok(())
}
