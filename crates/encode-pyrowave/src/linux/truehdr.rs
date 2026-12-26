//! Vulkan buffers exported to the shared CUDA-resident NVIDIA TrueHDR effect.
mod cuda;

use cuda::{Cuda, Mapping, Timeline};
use std::os::fd::OwnedFd;
use std::path::Path;
pub(super) use vibeshine_encode_truehdr::linux::OpenFailure;
use vibeshine_encode_truehdr::linux::{GpuBuffer, GpuProcessor, ProcessingFailure};
use vibeshine_sdk::{encoder::RtxHdrSettings, lifecycle::CleanupFailure, logging::Logger};

pub(super) use vibeshine_encode_truehdr::linux::runtime_root;

struct Interop {
    processor: GpuProcessor,
    mappings: [Mapping; 2],
    timeline: Option<Timeline>,
}

pub(super) struct TrueHdr {
    cuda: Option<Cuda>,
    interop: Option<Interop>,
    frame: (u32, u32),
    logger: Logger,
}

#[cfg(test)]
thread_local! {
    pub(super) static FORCE_STAGING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static STARTUP_FAILURE: std::cell::Cell<Option<OpenFailure>> = const { std::cell::Cell::new(None) };
}

impl TrueHdr {
    pub(super) fn open(
        path: &Path,
        uuid: [u8; 16],
        frame: (u32, u32),
        buffers: [(OwnedFd, u64); 2],
        timeline: Option<OwnedFd>,
        settings: RtxHdrSettings,
        logger: &Logger,
    ) -> Result<Self, OpenFailure> {
        #[cfg(test)]
        if let Some(failure) = STARTUP_FAILURE.take() {
            return Err(failure);
        }

        let cuda = Cuda::open(uuid, logger).map_err(OpenFailure::Retired)?;
        let interop = (|| -> Result<Interop, OpenFailure> {
            let current = cuda.current().map_err(OpenFailure::Retired)?;
            let size = u64::from(frame.0) * u64::from(frame.1) * 4;
            let [(input, input_size), (output, output_size)] = buffers;
            if input_size < size || output_size < size {
                return Err(OpenFailure::Retired(
                    "The Vulkan RTX HDR staging buffers are smaller than the frame",
                ));
            }
            let input = current
                .import_buffer(input, input_size, size)
                .map_err(OpenFailure::Retired)?;
            let output = current
                .import_buffer(output, output_size, size)
                .map_err(OpenFailure::Retired)?;
            // External GPU synchronization is optional on a given driver pair.
            let timeline = timeline.and_then(|fd| current.import_timeline(fd).ok());
            let shared = Some([input.address, output.address]);
            #[cfg(test)]
            let shared = shared.filter(|_| !FORCE_STAGING.take());
            // SAFETY: these are two distinct packed Vulkan allocations mapped on
            // the selected context. Interop retires the effect before unmapping.
            let processor = match unsafe {
                GpuProcessor::open_with_packed_buffers(path, frame, settings, logger, shared)
            } {
                Ok(processor) => processor,
                Err(OpenFailure::Unsettled(reason)) => {
                    // Setup may still hold the shared descriptors. Retain the
                    // mappings along with the processor and primary context.
                    std::mem::forget([input, output]);
                    return Err(OpenFailure::Unsettled(reason));
                }
                Err(error @ OpenFailure::Retired(_)) => return Err(error),
            };
            Ok(Interop {
                processor,
                mappings: [input, output],
                timeline,
            })
        })();

        match interop {
            Ok(interop) => Ok(Self {
                cuda: Some(cuda),
                interop: Some(interop),
                frame,
                logger: logger.clone(),
            }),
            Err(OpenFailure::Unsettled(reason)) => {
                // Keep the selected primary CUDA context and driver mapped
                // while setup work may still be using the retained effect.
                std::mem::forget(cuda);
                Err(OpenFailure::Unsettled(reason))
            }
            Err(error @ OpenFailure::Retired(_)) => Err(error),
        }
    }

    #[cfg(test)]
    pub(super) fn uses_packed_buffers(&self) -> bool {
        self.interop
            .as_ref()
            .is_some_and(|interop| interop.processor.uses_packed_buffers())
    }

    pub(super) fn uses_timeline(&self) -> bool {
        self.interop
            .as_ref()
            .is_some_and(|interop| interop.timeline.is_some())
    }

    pub(super) fn settle(&self) -> bool {
        let Some(cuda) = &self.cuda else { return false };
        let Ok(_context) = cuda.current() else {
            return false;
        };
        // SAFETY: this is the effect's owning CUDA context.
        self.interop
            .as_ref()
            .is_some_and(|interop| unsafe { interop.processor.is_idle() })
    }

    pub(super) fn run(
        &mut self,
        settings: RtxHdrSettings,
        ready: Option<u64>,
    ) -> Result<(), ProcessingFailure> {
        let cuda = self.cuda.as_ref().expect("live TrueHDR CUDA context");
        let interop = self.interop.as_mut().expect("live TrueHDR resources");
        let current = cuda.current().map_err(|cause| ProcessingFailure {
            cause,
            retired: true,
        })?;
        let width = self.frame.0 as usize * 4;
        let height = self.frame.1 as usize;
        let [input, output] = &interop.mappings;
        let timeline = ready.map(|ready| {
            (
                interop.timeline.as_ref().expect("imported Vulkan timeline"),
                ready,
            )
        });
        // Only elide the copies. Even a direct view must not touch Vulkan's
        // input before ready, or release PQ before peak correction completes.
        let shared = interop.processor.uses_packed_buffers();
        let produce = |target: GpuBuffer, stream| {
            if let Some((timeline, ready)) = timeline {
                timeline.wait(stream, ready)?;
            }
            if shared {
                return Ok(());
            }
            current.copy_gpu(
                stream,
                (input.address, width),
                (target.pointer, target.pitch),
                width,
                height,
            )
        };
        let consume = |source: GpuBuffer, stream| {
            if !shared {
                current.copy_gpu(
                    stream,
                    (source.pointer, source.pitch),
                    (output.address, width),
                    width,
                    height,
                )?;
            }
            if let Some((timeline, ready)) = timeline {
                timeline.signal(stream, ready + 1)?;
            }
            Ok(())
        };
        if ready.is_some() {
            // SAFETY: downstream PyroWave waits for ready+1 on the same timeline.
            unsafe {
                interop
                    .processor
                    .enqueue_with_release(settings, produce, consume)
            }
        } else {
            // SAFETY: Vulkan transferred both buffers through a signaled fence.
            unsafe {
                interop
                    .processor
                    .process_with_output(settings, produce, consume)
            }
            .map(|_| ())
        }
    }
}

impl Drop for TrueHdr {
    fn drop(&mut self) {
        let Some(cuda) = self.cuda.take() else { return };
        let Some(interop) = self.interop.take() else {
            return;
        };
        let retired = match cuda.current() {
            Ok(_context) if unsafe { interop.processor.is_idle() } => {
                // SAFETY: work retired and CUDA's owning context is current.
                if let Err(reason) = unsafe { interop.processor.retire() } {
                    cleanup_warn(&self.logger, reason);
                }
                drop(interop.mappings);
                drop(interop.timeline);
                true
            }
            _ => {
                cleanup_warn(
                    &self.logger,
                    "The NVIDIA RTX HDR resources could not be verified idle",
                );
                std::mem::forget(interop);
                false
            }
        };
        if !retired {
            std::mem::forget(cuda);
        }
    }
}

fn cleanup_warn(logger: &Logger, reason: &str) {
    CleanupFailure::new(reason).warn(
        logger,
        "Could not release the NVIDIA TrueHDR effect",
        "The host continues teardown. Any unretired CUDA work retains its own allocations.",
    );
}
