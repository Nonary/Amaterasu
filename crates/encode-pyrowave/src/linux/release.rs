//! Releases finished captures without delaying the pictures coded from them.
//!
//! Destroying a Vulkan import and closing the last descriptor of a 4K capture
//! can wait several milliseconds on NVIDIA driver locks, especially while a
//! game is rendering. The encoder thread hands both to one helper, which
//! releases them at once and needs neither another submit nor teardown.

use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::{Builder, JoinHandle};
use vibeshine_sdk::logging::{FailureAction, Logger, Warning};

/// One item can wait behind the one being released. This bounds the captures
/// held after encoding if the driver releases them slower than they arrive.
const WAITING: usize = 1;

pub(super) struct Releaser<T> {
    helper: Option<(SyncSender<T>, JoinHandle<()>)>,
    inline: bool,
    logger: Logger,
}

impl<T: Send + 'static> Releaser<T> {
    pub(super) fn new(logger: Logger) -> Self {
        Self {
            helper: None,
            inline: false,
            logger,
        }
    }

    /// Release by dropping `item` on the helper. Without a free helper, drop
    /// it here so the caller cannot accumulate captures.
    pub(super) fn release(&mut self, item: T) {
        if self.helper.is_none() && !self.inline {
            self.start();
        }
        if let Some((queue, _)) = &self.helper {
            // A full or closed queue returns the item, which drops here.
            drop(queue.try_send(item));
        }
    }

    fn start(&mut self) {
        let (queue, items) = sync_channel::<T>(WAITING);
        match Builder::new()
            .name("pyrowave-free".into())
            .spawn(move || items.into_iter().for_each(drop))
        {
            Ok(thread) => self.helper = Some((queue, thread)),
            Err(_) => {
                self.inline = true;
                let _ = self.logger.record_warning(
                    Warning::new(
                        "PyroWave could not start its capture release helper",
                        "The operating system did not create the helper thread",
                        "Encoding continues. Each capture is released before its picture is delivered, which can add latency.",
                    )
                    .for_operation("pyrowave.release", FailureAction::Degrade),
                );
            }
        }
    }
}

impl<T> Releaser<T> {
    /// Wait for every handed-off item. A later release starts a new helper.
    pub(super) fn settle(&mut self) {
        if let Some((queue, thread)) = self.helper.take() {
            drop(queue);
            let _ = thread.join();
        }
    }
}

impl<T> Drop for Releaser<T> {
    fn drop(&mut self) {
        self.settle();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::thread::{ThreadId, current};
    use std::time::Duration;

    const DEADLINE: Duration = Duration::from_secs(5);

    /// Reports the thread that releases it, after an optional driver stall.
    struct Capture {
        id: u32,
        stall: Option<Receiver<()>>,
        released: Sender<(u32, ThreadId)>,
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            if let Some(stall) = &self.stall {
                let _ = stall.recv();
            }
            let _ = self.released.send((self.id, current().id()));
        }
    }

    fn releaser() -> Releaser<Capture> {
        Releaser::new(Logger::new(|_| Ok(())))
    }

    #[test]
    fn a_capture_is_released_off_thread_without_another_frame() {
        let (released, seen) = channel();
        let mut releaser = releaser();
        releaser.release(Capture {
            id: 1,
            stall: None,
            released,
        });
        let (id, thread) = seen.recv_timeout(DEADLINE).unwrap();
        assert_eq!(id, 1);
        assert_ne!(thread, current().id());
    }

    #[test]
    fn a_stalled_release_neither_blocks_the_next_frame_nor_accumulates_captures() {
        let (released, seen) = channel();
        let (resume, stall) = channel();
        let mut releaser = releaser();
        releaser.release(Capture {
            id: 0,
            stall: Some(stall),
            released: released.clone(),
        });
        // The helper is stalled on the first capture. The queue holds a fixed
        // number and the caller releases every other one before returning.
        let later = 8;
        for id in 1..=later {
            releaser.release(Capture {
                id,
                stall: None,
                released: released.clone(),
            });
        }
        let inline: Vec<_> = seen.try_iter().collect();
        assert!(inline.len() >= later as usize - WAITING - 1);
        assert!(inline.iter().all(|(_, thread)| *thread == current().id()));
        resume.send(()).unwrap();
        releaser.settle();
        let rest: Vec<_> = seen.try_iter().collect();
        assert_eq!(inline.len() + rest.len(), later as usize + 1);
        assert!(rest.iter().all(|(_, thread)| *thread != current().id()));
    }

    #[test]
    fn settling_waits_for_the_release_and_allows_later_frames() {
        let (released, seen) = channel();
        let mut releaser = releaser();
        for id in 0..3 {
            releaser.release(Capture {
                id,
                stall: None,
                released: released.clone(),
            });
            releaser.settle();
            assert_eq!(seen.try_recv().unwrap().0, id);
        }
        releaser.release(Capture {
            id: 3,
            stall: None,
            released,
        });
        drop(releaser);
        assert_eq!(seen.try_recv().unwrap().0, 3);
    }
}
