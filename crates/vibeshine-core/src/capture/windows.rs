//! Session admission and route policy stay with the host. The capture backend
//! and the signed replacement adapter share one SDK provider implementation.
#![allow(unsafe_code)]
#[cfg(test)]
pub(crate) use vibeshine_windows_capture::STALL_NEXT;
pub(crate) use vibeshine_windows_capture::desktop;
pub use vibeshine_windows_capture::{
    CaptureError, CaptureFormat, CaptureOutput, CaptureRoute, WindowsCapture, WindowsHdr,
    monotonic_us,
};

#[path = "windows/remote_check.rs"]
mod remote_check;
pub use remote_check::{check_remote_hdr, check_remote_seat};
pub(crate) use remote_check::{prepare_remote_output, verify_remote_output};
use std::cell::OnceCell;
use vibeshine_sdk::{
    encoder::{EncoderFrame, FrameKind},
    logging::Logger,
    outcome::Decision,
    stream::ProviderResult,
};
use vibeshine_sdk::{
    encoder::{NativeFormat, PixelFormat},
    lifecycle::ProviderContext,
    logging::{FailureAction, Warning},
    stream::CaptureProvider,
};
use windows::Win32::{
    Foundation::{HANDLE, LUID},
    Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory2},
};

/// The host's pinned output and the input contract for this route attempt.
/// A fallback or reopen gets a new request for the same output. The host keeps
/// the display lease and never grants permission to switch monitors here.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CaptureRequest {
    pub output: CaptureOutput,
    pub route: CaptureRoute,
    /// Negotiated stream dimensions. CPU frames must match these exactly.
    /// Native textures may use the source size and be scaled by the encoder.
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl CaptureRequest {
    /// Replacements and decorators must preserve this layout. D3D11 textures
    /// must be importable on the pinned monitor's DXGI adapter.
    pub fn input(&self) -> FrameKind {
        if self.route.cpu() {
            FrameKind::Cpu(PixelFormat::Bgra8)
        } else {
            FrameKind::Native(NativeFormat::D3d11Texture(if self.route.hdr() {
                PixelFormat::Rgba16Float
            } else {
                PixelFormat::Bgra8
            }))
        }
    }
}

#[path = "desktop.rs"]
mod plugins;
pub(crate) use plugins::Acquisition;
pub use plugins::{CapturePluginsBuilder, DesktopCapture};

impl CaptureRequest {
    const STARTUP_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);

    fn pinned_adapter(&self, context: &ProviderContext) -> ProviderResult<Option<String>> {
        if self.route.cpu() {
            return Ok(None);
        }
        self.output.native_adapter().map(Some).inspect_err(|_| {
            let _ = context.logger().record_warning(
                Warning::new(
                    "Could not verify the Windows capture adapter",
                    "The pinned output has no matching DXGI adapter",
                    "The host cannot import native textures from this route.",
                )
                .for_operation("capture.open", FailureAction::FailOperation),
            );
        })
    }

    pub(crate) fn open_builtin(
        &self,
        context: &ProviderContext,
    ) -> ProviderResult<(WindowsCapture, Option<String>)> {
        let source = if self.route == CaptureRoute::Gdi {
            WindowsCapture::open_pinned_scaled(&self.output, self.width, self.height, context)?
        } else {
            WindowsCapture::open_pinned(self.route, &self.output, context)?
        };
        let format = source.format();
        self.check_format(context, source, format)
    }

    pub(crate) fn check_format<P: CaptureProvider<Frame = EncoderFrame> + 'static>(
        &self,
        context: &ProviderContext,
        mut source: P,
        format: CaptureFormat,
    ) -> ProviderResult<(P, Option<String>)> {
        if self.route.cpu() && (format.width, format.height) != (self.width, self.height) {
            let _ = context.logger().log_warning(
                self.route.name(),
                &FrameSizeMismatch.to_string(),
                "The host can use the same monitor through a capture route with scaling",
            );
            // Preserve typed rejection evidence even if bounded cleanup stalls.
            context.defer_cleanup(move || source.cleanup());
            return Err(FrameSizeMismatch.into());
        }
        Ok((source, format.adapter))
    }
}

// Only the adapter's measurement establishes this incompatibility. An
// arbitrary Unsupported from a provider cannot attest to frame dimensions.
#[derive(Debug)]
pub(crate) struct FrameSizeMismatch;

impl std::fmt::Display for FrameSizeMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The capture route presents a size different from the negotiated frame")
    }
}

impl std::error::Error for FrameSizeMismatch {}

/// Validate the final frame on the capture thread, before the encoder sees
/// a shared handle. A decorator may substitute a different resource on any
/// call, so the texture's actual GPU must be checked for each native frame.
pub(crate) struct FrameCheck {
    input: FrameKind,
    dimensions: (u32, u32),
    adapter: Option<LUID>,
    factory: OnceCell<windows::core::Result<IDXGIFactory2>>,
}

impl FrameCheck {
    pub(crate) fn new(request: &CaptureRequest, identity: Option<&str>) -> Self {
        // The host derives this canonical identity from DXGI at open, never
        // from the replacement's declared frame format.
        let adapter = identity.and_then(|id| {
            let (high, low) = id.strip_prefix("dxgi:")?.split_once(':')?;
            Some(LUID {
                HighPart: u32::from_str_radix(high, 16).ok()? as i32,
                LowPart: u32::from_str_radix(low, 16).ok()?,
            })
        });
        Self {
            input: request.input(),
            dimensions: (request.width, request.height),
            adapter,
            factory: OnceCell::new(),
        }
    }

    pub(crate) fn validate(&self, frame: &EncoderFrame) -> Result<(), &'static str> {
        if frame.kind() != self.input {
            return Err("The pixel format or storage differs from the selected capture route");
        }
        frame
            .validate()
            .map_err(|_| "The capture frame layout is invalid")?;
        let EncoderFrame::Native(texture) = frame else {
            return (frame.dimensions() == self.dimensions)
                .then_some(())
                .ok_or("The CPU frame does not match the negotiated dimensions");
        };
        let expected = self
            .adapter
            .ok_or("The native route has no verified adapter")?;
        let handle = HANDLE(texture.resource.handle().get() as *mut _);
        if handle.is_invalid() {
            return Err("The D3D11 texture has no valid shared handle");
        }
        // SAFETY: the capture worker owns the factory for this provider's lifetime.
        let factory = self
            .factory
            .get_or_init(|| unsafe { CreateDXGIFactory1() })
            .as_ref()
            .map_err(|_| "DXGI could not initialize texture verification")?;
        // SAFETY: the borrowed native frame retains its NT handle throughout
        // this query. DXGI rejects handles that do not name a shared resource.
        let actual = unsafe { factory.GetSharedResourceAdapterLuid(handle) }
            .map_err(|_| "DXGI could not identify the shared texture's adapter")?;
        if actual != expected {
            return Err("The shared texture belongs to a different DXGI adapter");
        }
        Ok(())
    }
}
