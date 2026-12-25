//! Use an existing provider or the SDK's ScreenCaptureKit implementation.
use std::time::Duration;
pub use vibeshine_display_engine::macos::{CaptureOutput, MacCapture, has_screen_capture_access};
use vibeshine_sdk::{
    encoder::{EncoderFrame, FrameKind},
    lifecycle::ProviderContext,
    logging::{FailureAction, Warning},
    stream::ProviderResult,
};

#[path = "desktop.rs"]
mod desktop;
pub(crate) use desktop::Acquisition;
pub use desktop::{CapturePluginsBuilder, DesktopCapture};

/// The display and encoder agreement for one stream. Replacements get the
/// same snapshot as the host and must preserve its dimensions and input type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CaptureRequest {
    pub output: CaptureOutput,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    input: FrameKind,
}

impl CaptureRequest {
    /// Use the native VideoToolbox input supplied by ScreenCaptureKit.
    pub fn new(output: CaptureOutput, width: u32, height: u32, fps: u32) -> Self {
        Self {
            output,
            width,
            height,
            fps,
            input: MacCapture::input(),
        }
    }

    /// Use a different negotiated format with `DesktopCapture::start_with_provider`.
    pub fn with_input(mut self, input: FrameKind) -> Self {
        self.input = input;
        self
    }

    pub fn input(&self) -> FrameKind {
        self.input
    }
}

impl CaptureRequest {
    // The built-in provider bounds enumeration and stream startup to three
    // seconds. Keep a finite deadline for custom factories as well.
    const STARTUP_TIMEOUT: Duration = Duration::from_secs(4);

    fn pinned_adapter(&self, _: &ProviderContext) -> ProviderResult<Option<String>> {
        // Core Video imports retained pixel buffers without a DXGI identity.
        Ok(None)
    }

    fn open_builtin(
        &self,
        context: &ProviderContext,
    ) -> ProviderResult<(MacCapture, Option<String>)> {
        if self.input() != MacCapture::input() {
            let _ = context.logger().record_warning(
                Warning::new(
                    "Cannot open macOS desktop capture",
                    "ScreenCaptureKit supplies native NV12 frames",
                    "Use the negotiated native input or supply a matching capture provider.",
                )
                .for_operation("capture.open", FailureAction::FailOperation),
            );
            return Err("Incompatible ScreenCaptureKit input".into());
        }
        let provider =
            MacCapture::open_pinned(&self.output, self.width, self.height, self.fps, context)?;
        Ok((provider, None))
    }
}

struct FrameCheck(CaptureRequest);

impl FrameCheck {
    fn new(request: &CaptureRequest, _: Option<&str>) -> Self {
        Self(*request)
    }

    fn validate(&self, frame: &EncoderFrame) -> Result<(), &'static str> {
        if frame.dimensions() != (self.0.width, self.0.height) || frame.kind() != self.0.input() {
            return Err("The macOS frame dimensions or format differ from the negotiated input");
        }
        frame
            .validate()
            .map_err(|_| "The macOS frame layout is invalid")
    }
}

#[cfg(test)]
#[path = "macos/tests.rs"]
mod tests;
