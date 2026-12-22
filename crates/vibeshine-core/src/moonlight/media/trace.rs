use super::{Activity, Outcome, Trace, Track};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

pub(super) type FrameStamp = (u64, u64);
const MAX_TRACED_FRAMES: usize = 128;

struct PendingFrame {
    stamp: FrameStamp,
    flow: Activity,
    waiting_for_transport: bool,
}

pub(super) struct Frames {
    trace: Trace,
    budget: Duration,
    pending: VecDeque<PendingFrame>,
}

impl Frames {
    pub fn new(fps: u32) -> Self {
        Self {
            trace: Trace::bind("moonlight-session"),
            budget: Duration::from_secs(1) / fps.max(1),
            pending: VecDeque::new(),
        }
    }

    pub fn captured(&self, timestamp_ns: u64) -> Activity {
        if !self.trace.enabled() {
            return Activity::default();
        }
        let observed = Instant::now();
        let presented = super::super::video::capture_clock_ns()
            .checked_sub(timestamp_ns)
            .filter(|age| timestamp_ns != 0 && *age <= 2_000_000_000)
            .and_then(|age| observed.checked_sub(Duration::from_nanos(age)));
        let flow = self.trace.queue_at(
            if presented.is_some() {
                "video.presentation"
            } else {
                "video.capture_observed"
            },
            Track::Video,
            self.budget,
            presented.unwrap_or(observed),
        );
        let _scope = flow.enter();
        flow.mark("capture.observed");
        flow
    }

    pub fn submitted(&mut self, stamp: FrameStamp, flow: Activity) {
        if !self.trace.enabled() {
            return;
        }
        if self.pending.len() >= MAX_TRACED_FRAMES
            && let Some(previous) = self.pending.pop_front()
        {
            previous.flow.finish(Outcome::Interrupted);
        }
        flow.mark("encoder.submitted");
        self.pending.push_back(PendingFrame {
            stamp,
            flow,
            waiting_for_transport: false,
        });
    }

    pub fn await_transport(&mut self, units: &[super::AccessUnit]) {
        for unit in units {
            let stamp = (unit.sequence, unit.timestamp_ns);
            if let Some(frame) = self.pending.iter_mut().find(|frame| frame.stamp == stamp) {
                frame.flow.mark("encoder.output_observed");
                frame.waiting_for_transport = true;
            }
        }
    }

    fn take(&mut self, stamp: FrameStamp) -> Option<PendingFrame> {
        let index = self.pending.iter().position(|frame| frame.stamp == stamp)?;
        self.pending.remove(index)
    }

    pub fn encoded(&mut self, stamp: FrameStamp) -> Activity {
        if let Some(frame) = self.take(stamp) {
            frame.flow.mark(if frame.waiting_for_transport {
                "admission.transport_ready"
            } else {
                "encoder.output_observed"
            });
            return frame.flow;
        }
        let flow = self
            .trace
            .queue("video.output_observed", Track::Video, self.budget);
        let _scope = flow.enter();
        flow.mark("encoder.output_observed");
        flow
    }

    pub fn failed(&mut self, stamp: FrameStamp) {
        if let Some(frame) = self.take(stamp) {
            frame.flow.finish(Outcome::Failed);
        }
    }
}
