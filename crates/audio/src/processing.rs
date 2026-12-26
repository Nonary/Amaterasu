//! One host-owned PCM effect for a single approved capture stream.
use vibeshine_sdk::{logging::Logger, session::processing::AudioPlan};

/// Created by the host when opening a desktop stream. The authorization
/// callback sees no PCM, cannot select a device and must never block.
pub struct AudioProcessing {
    levels: [i32; 2],
    active: Option<Box<dyn Fn() -> bool + Send>>,
    logger: Logger,
}

impl AudioProcessing {
    pub fn new(
        plan: AudioPlan,
        active: impl Fn() -> bool + Send + 'static,
        logger: Logger,
    ) -> Self {
        Self {
            levels: plan.percentages().map(i32::from),
            active: Some(Box::new(active)),
            logger,
        }
    }

    /// Apply once to each newly captured stereo block before Opus encoding.
    /// A withdrawn lease can never be reactivated on this capture thread.
    pub fn apply(&mut self, pcm: &mut [[i16; 2]]) {
        let Some(active) = &self.active else {
            return;
        };
        if !active() {
            self.active = None;
            let _ = self.logger.log_warning(
                "Desktop audio effect stopped",
                "The approved audio plan is no longer active",
                "The stream returns to the original channel levels",
            );
            return;
        }
        let [left, right] = self.levels;
        for [l, r] in pcm {
            *l = (i32::from(*l) * left / 100) as i16;
            *r = (i32::from(*r) * right / 100) as i16;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use vibeshine_sdk::logging::Diagnostic;

    #[test]
    fn withdrawal_restores_this_stream_once_even_if_logging_fails() {
        let active = Arc::new(AtomicBool::new(true));
        let warnings = Arc::new(AtomicUsize::new(0));
        let logger = Logger::with_diagnostics({
            let warnings = warnings.clone();
            move |event| {
                if matches!(event, Diagnostic::Warning(_)) {
                    warnings.fetch_add(1, Ordering::Relaxed);
                }
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
        });
        let plan = AudioPlan::new(50, 100).unwrap();
        let bind = || {
            let active = active.clone();
            AudioProcessing::new(plan, move || active.load(Ordering::Acquire), logger.clone())
        };
        let mut first = bind();
        let mut independent =
            AudioProcessing::new(AudioPlan::new(100, 0).unwrap(), || true, logger.clone());
        let original = [[i16::MIN, i16::MAX], [i16::MAX, i16::MIN]];
        let mut pcm = original;
        first.apply(&mut pcm);
        assert_eq!(pcm, [[-16384, i16::MAX], [16383, i16::MIN]]);
        active.store(false, Ordering::Release);
        for _ in 0..3 {
            let mut pcm = original;
            first.apply(&mut pcm);
            assert_eq!(pcm, original);
        }
        let mut pcm = original;
        independent.apply(&mut pcm);
        assert_eq!(pcm, [[i16::MIN, 0], [i16::MAX, 0]]);
        assert_eq!(warnings.load(Ordering::Relaxed), 1);

        // Only a fresh stream can pick up a new approval.
        active.store(true, Ordering::Release);
        let mut pcm = original;
        first.apply(&mut pcm);
        assert_eq!(pcm, original);
        bind().apply(&mut pcm);
        assert_eq!(pcm[0], [-16384, i16::MAX]);
    }
}
