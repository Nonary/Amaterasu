//! Windows desktop capture through the SDK capture provider contract.
#![allow(unsafe_code)]

#[path = "windows/desktop.rs"]
pub(crate) mod desktop;
#[path = "windows/desktop_duplication.rs"]
mod desktop_duplication;
#[path = "windows/gdi.rs"]
mod gdi;
#[path = "windows/graphics_capture.rs"]
mod graphics_capture;
#[cfg(test)]
#[path = "windows/tests.rs"]
mod tests;
#[cfg(test)]
pub(crate) use tests::STALL_NEXT;

#[path = "windows/remote_check.rs"]
mod remote_check;
pub use desktop_duplication::WindowsHdr;
pub use remote_check::{check_remote_hdr, check_remote_seat};
pub(crate) use remote_check::{prepare_remote_output, verify_remote_output};
use std::{cell::OnceCell, fmt, sync::OnceLock};
use vibeshine_sdk::{
    encoder::{
        ColorInfo, ColorRange, ColorSpace, EncoderFrame, FrameKind, NativeFormat, PixelFormat,
    },
    lifecycle::{CleanupResult, ProviderContext, ResourceReuse},
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    stream::{CaptureProvider, ProviderResult},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, LUID},
        Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory2},
        System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        UI::HiDpi::{
            DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE,
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_PER_MONITOR_AWARE,
            GetAwarenessFromDpiAwarenessContext, GetThreadDpiAwarenessContext,
            SetThreadDpiAwarenessContext,
        },
    },
    core::HRESULT,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureRoute {
    WindowsGraphicsCapture,
    WindowsGraphicsCaptureCpu,
    WindowsGraphicsCaptureHdr,
    DesktopDuplication,
    DesktopDuplicationCpu,
    DesktopDuplicationHdr,
    Gdi,
}

impl CaptureRoute {
    pub(crate) fn candidates(prefer_ddx: bool, hdr: bool) -> Vec<Self> {
        use CaptureRoute::*;
        let mut routes = Vec::with_capacity(7);
        if hdr {
            routes.extend(if prefer_ddx {
                [DesktopDuplicationHdr, WindowsGraphicsCaptureHdr]
            } else {
                [WindowsGraphicsCaptureHdr, DesktopDuplicationHdr]
            });
        }
        routes.extend(if prefer_ddx {
            [
                DesktopDuplication,
                WindowsGraphicsCapture,
                DesktopDuplicationCpu,
                WindowsGraphicsCaptureCpu,
                Gdi,
            ]
        } else {
            [
                WindowsGraphicsCapture,
                DesktopDuplication,
                WindowsGraphicsCaptureCpu,
                DesktopDuplicationCpu,
                Gdi,
            ]
        });
        routes
    }

    pub(crate) fn cpu(self) -> bool {
        matches!(
            self,
            Self::WindowsGraphicsCaptureCpu | Self::DesktopDuplicationCpu | Self::Gdi
        )
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::WindowsGraphicsCapture => "Windows Graphics Capture D3D11",
            Self::WindowsGraphicsCaptureCpu => "Windows Graphics Capture CPU readback",
            Self::WindowsGraphicsCaptureHdr => "Windows Graphics Capture FP16",
            Self::DesktopDuplicationHdr => "DXGI Desktop Duplication FP16",
            Self::DesktopDuplication => "DXGI Desktop Duplication",
            Self::DesktopDuplicationCpu => "DXGI Desktop Duplication (CPU)",
            Self::Gdi => "GDI",
        }
    }

    pub(crate) fn hdr(self) -> bool {
        matches!(
            self,
            Self::WindowsGraphicsCaptureHdr | Self::DesktopDuplicationHdr
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CaptureOutput {
    /// The exact Windows monitor device name, such as `\\.\DISPLAY1`.
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub adapter: Option<String>,
    devices: Vec<String>,
}

impl CaptureOutput {
    #[cfg(test)]
    pub(crate) fn fixture() -> Self {
        Self {
            name: r"\\.\DISPLAY42".into(),
            width: 1920,
            height: 1080,
            adapter: Some("dxgi:00000000:0000002a".into()),
            devices: vec!["fixture-monitor".into()],
        }
    }

    /// Use the monitor pinned for capture, even when the desktop has a
    /// negative origin. Only Remote Input has no monitor and uses primary.
    pub(crate) fn pointer_bounds(
        output: Option<&Self>,
        logger: &Logger,
    ) -> ProviderResult<[i32; 4]> {
        let _dpi = DpiScope::enter(logger)?;
        let monitor = gdi::select(output.map(|s| s.name.as_str()))?;
        if let Some(output) = output {
            gdi::verify_devices(&output.name, &output.devices)?;
        }
        let rect = monitor.rect;
        Ok([rect.left, rect.top, rect.right, rect.bottom])
    }

    /// Inspect the current HDR mode on the pinned monitor.
    pub fn hdr_state(&self) -> ProviderResult<Option<WindowsHdr>> {
        gdi::verify_devices(&self.name, &self.devices)?;
        Ok(desktop_duplication::probe_hdr(
            &self.name,
            self.adapter.as_deref(),
        )?)
    }

    /// Windows monitor interface path when exactly one target backs this output.
    pub fn monitor_interface(&self) -> Option<&str> {
        match self.devices.as_slice() {
            [device] => Some(device.as_str()),
            _ => None,
        }
    }

    /// Resolve this pinned monitor in the current DXGI inventory without opening capture.
    pub fn native_adapter(&self) -> ProviderResult<String> {
        gdi::verify_devices(&self.name, &self.devices)?;
        let adapter = desktop_duplication::adapter_identity(&self.name)?;
        if self
            .adapter
            .as_ref()
            .is_some_and(|pinned| *pinned != adapter)
        {
            return Err(CaptureError::new(
                "The pinned monitor now belongs to a different DXGI adapter",
            )
            .into());
        }
        Ok(adapter)
    }

    pub fn select(output_name: Option<&str>, logger: &Logger) -> ProviderResult<Self> {
        let selected = (|| {
            let _dpi = DpiScope::enter(logger)?;
            gdi::select(output_name.filter(|name| !name.is_empty()))
        })();
        selected
            .map(|monitor| {
                let mut output = monitor.output();
                match desktop_duplication::adapter_identity(&output.name) {
                    Ok(identity) => output.adapter = Some(identity),
                    Err(error) => {
                        let _ = logger.record_warning(
                            Warning::new(
                                "Could not establish the monitor's DXGI adapter",
                                &error.to_string(),
                                "The host still has the pinned monitor identity and can assess CPU capture.",
                            )
                            .for_operation("capture.output", FailureAction::Degrade),
                        );
                    }
                }
                output
            })
            .map_err(|error| {
                let _ = logger.record_warning(
                    Warning::new(
                        "Could not select a Windows desktop output",
                        &error.to_string(),
                        "The host cannot pin a monitor for this capture request.",
                    )
                    .for_operation("capture.output", FailureAction::FailOperation),
                );
                error.into()
            })
    }
}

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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CaptureFormat {
    pub width: u32,
    pub height: u32,
    pub input: FrameKind,
    /// The DXGI adapter identity of a native texture; CPU frames have no affinity.
    pub adapter: Option<String>,
}

#[derive(Debug)]
pub struct CaptureError {
    reason: &'static str,
    status: Option<HRESULT>,
}

impl CaptureError {
    fn new(reason: &'static str) -> Self {
        Self {
            reason,
            status: None,
        }
    }

    fn windows(reason: &'static str, status: windows::core::Error) -> Self {
        Self {
            reason,
            status: Some(status.code()),
        }
    }
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason)?;
        if let Some(status) = self.status {
            write!(f, " (0x{:08X})", status.0 as u32)?;
        }
        Ok(())
    }
}

impl std::error::Error for CaptureError {}

type CaptureResult<T> = Result<T, CaptureError>;

struct DpiScope {
    previous: Option<DPI_AWARENESS_CONTEXT>,
    logger: Logger,
}

impl DpiScope {
    fn enter(logger: &Logger) -> CaptureResult<Self> {
        let mut scope = Self {
            previous: None,
            logger: logger.clone(),
        };
        // SAFETY: thread DPI awareness is local to the calling thread. The context is restored
        // before this scope exits, and all physical geometry calls stay on the same thread.
        unsafe {
            let current = GetThreadDpiAwarenessContext();
            if GetAwarenessFromDpiAwarenessContext(current) != DPI_AWARENESS_PER_MONITOR_AWARE {
                let mut previous =
                    SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                if previous.is_invalid() {
                    previous =
                        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE);
                }
                if previous.is_invalid() {
                    return Err(CaptureError::windows(
                        "Windows could not establish per-monitor DPI awareness to verify physical capture coordinates",
                        windows::core::Error::from_thread(),
                    ));
                }
                scope.previous = Some(previous);
            }
        }
        Ok(scope)
    }
}

impl Drop for DpiScope {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            // SAFETY: the previous context came from this thread's successful context change.
            if unsafe { SetThreadDpiAwarenessContext(previous) }.is_invalid() {
                let _ = self.logger.record_warning(
                    Warning::new(
                        "Could not restore the capture thread's DPI awareness",
                        "Windows did not accept the previous thread DPI context",
                        "Capture teardown continues after the attempted thread-local restore.",
                    )
                    .for_operation("capture.cleanup", FailureAction::Degrade),
                );
            }
        }
    }
}

struct PresentationClock(u64);

/// Microseconds in the same monotonic QPC epoch as the capture timestamps.
pub fn monotonic_us() -> ProviderResult<u64> {
    Ok(PresentationClock::open()?.now()? / 1_000)
}

impl PresentationClock {
    fn open() -> CaptureResult<Self> {
        static FREQUENCY: OnceLock<u64> = OnceLock::new();
        if let Some(&frequency) = FREQUENCY.get() {
            return Ok(Self(frequency));
        }
        let mut frequency = 0;
        // SAFETY: Windows writes to a live, properly aligned i64.
        unsafe { QueryPerformanceFrequency(&mut frequency) }.map_err(|e| {
            CaptureError::windows("Windows could not read the capture clock frequency", e)
        })?;
        if frequency <= 0 {
            return Err(CaptureError::new(
                "Windows returned an invalid capture clock frequency",
            ));
        }
        Ok(Self(*FREQUENCY.get_or_init(|| frequency as u64)))
    }

    fn now(&self) -> CaptureResult<u64> {
        let mut ticks = 0;
        // SAFETY: Windows writes to a live, properly aligned i64.
        unsafe { QueryPerformanceCounter(&mut ticks) }
            .map_err(|e| CaptureError::windows("Windows could not read the capture clock", e))?;
        self.nanos(ticks)
    }

    fn nanos(&self, ticks: i64) -> CaptureResult<u64> {
        let ticks = u64::try_from(ticks)
            .map_err(|_| CaptureError::new("Windows returned a negative capture timestamp"))?;
        u64::try_from(u128::from(ticks) * 1_000_000_000 / u128::from(self.0))
            .map_err(|_| CaptureError::new("The Windows capture timestamp cannot be represented"))
    }
}

const SDR_COLOR: ColorInfo = ColorInfo {
    space: ColorSpace::Srgb,
    range: ColorRange::Full,
    hdr: None,
};

struct Picture {
    replay: bool,
    frame: EncoderFrame,
    degraded: Option<(&'static str, &'static str)>,
}

enum Backend {
    DesktopDuplication(desktop_duplication::DesktopDuplication),
    GraphicsCapture(graphics_capture::GraphicsCapture),
    Gdi(gdi::GdiCapture),
    #[cfg(test)]
    Fixture(tests::BackendFixture),
}

/// Thread-owned Windows capture. Open and poll through `CaptureLayer` so the
/// provider's resources and retirement stay on the capture thread.
pub struct WindowsCapture {
    backend: Backend,
    format: CaptureFormat,
    clock: PresentationClock,
    sequence: u64,
    logger: Logger,
    last_degradation: Option<(&'static str, &'static str)>,
    _dpi: DpiScope,
    replay: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    _desktop: Option<desktop::Binding>,
}

impl WindowsCapture {
    pub fn open(
        route: CaptureRoute,
        output_name: Option<&str>,
        ctx: &ProviderContext,
    ) -> ProviderResult<Self> {
        Self::open_route(
            route,
            output_name.filter(|name| !name.is_empty()),
            None,
            None,
            ctx,
        )
    }

    /// Reopen exactly the output selected for admission, including its known monitor interfaces.
    pub fn open_pinned(
        route: CaptureRoute,
        output: &CaptureOutput,
        ctx: &ProviderContext,
    ) -> ProviderResult<Self> {
        Self::open_route(route, Some(&output.name), Some(output), None, ctx)
    }

    /// Produce client-sized SDR CPU frames without changing the pinned monitor's mode.
    pub fn open_pinned_scaled(
        output: &CaptureOutput,
        width: u32,
        height: u32,
        ctx: &ProviderContext,
    ) -> ProviderResult<Self> {
        Self::open_route(
            CaptureRoute::Gdi,
            Some(&output.name),
            Some(output),
            Some((width, height)),
            ctx,
        )
    }

    fn open_route(
        route: CaptureRoute,
        output_name: Option<&str>,
        pinned: Option<&CaptureOutput>,
        size: Option<(u32, u32)>,
        ctx: &ProviderContext,
    ) -> ProviderResult<Self> {
        ctx.reserve(ResourceReuse::Independent)?;
        let opened = Self::open_native(route, output_name, pinned, size, ctx.logger());
        opened.map_err(|error| {
            let _ = ctx.logger().record_warning(
                Warning::new(
                    "Could not open Windows desktop capture",
                    &error.to_string(),
                    "The selected capture route cannot start. The host can assess another eligible route.",
                )
                .for_operation("capture.open", FailureAction::FailOperation),
            );
            error.into()
        })
    }

    fn open_native(
        route: CaptureRoute,
        output_name: Option<&str>,
        pinned: Option<&CaptureOutput>,
        size: Option<(u32, u32)>,
        logger: &Logger,
    ) -> CaptureResult<Self> {
        // Only the duplication worker may need to follow a different input
        // desktop. Bind before creating any graphics or WinRT objects.
        let desktop = if matches!(
            route,
            CaptureRoute::DesktopDuplication
                | CaptureRoute::DesktopDuplicationCpu
                | CaptureRoute::DesktopDuplicationHdr
        ) {
            desktop::Binding::follow_input(logger)?
        } else {
            None
        };
        let dpi = DpiScope::enter(logger)?;
        let clock = PresentationClock::open()?;
        let monitor = gdi::select(output_name)?;
        if let Some(output) = pinned {
            gdi::verify_devices(&monitor.name, &output.devices)?;
        }
        let (backend, format) = match route {
            CaptureRoute::WindowsGraphicsCapture
            | CaptureRoute::WindowsGraphicsCaptureCpu
            | CaptureRoute::WindowsGraphicsCaptureHdr => {
                let (capture, format) = graphics_capture::GraphicsCapture::open(
                    &monitor,
                    pinned,
                    route != CaptureRoute::WindowsGraphicsCaptureCpu,
                    route == CaptureRoute::WindowsGraphicsCaptureHdr,
                    logger.clone(),
                )?;
                (Backend::GraphicsCapture(capture), format)
            }
            CaptureRoute::DesktopDuplication | CaptureRoute::DesktopDuplicationCpu => {
                let native = route == CaptureRoute::DesktopDuplication;
                let (capture, format) = desktop_duplication::DesktopDuplication::open(
                    &monitor.name,
                    pinned.and_then(|output| output.adapter.as_deref()),
                    native,
                    logger.clone(),
                )?;
                (Backend::DesktopDuplication(capture), format)
            }
            CaptureRoute::DesktopDuplicationHdr => {
                let (capture, format) = desktop_duplication::DesktopDuplication::open_hdr(
                    &monitor.name,
                    pinned.and_then(|output| output.adapter.as_deref()),
                    logger.clone(),
                )?;
                (Backend::DesktopDuplication(capture), format)
            }
            CaptureRoute::Gdi => {
                let (capture, format) = gdi::GdiCapture::open(monitor, size, logger.clone())?;
                (Backend::Gdi(capture), format)
            }
        };
        Ok(Self {
            backend,
            format,
            clock,
            sequence: 0,
            logger: logger.clone(),
            last_degradation: None,
            _dpi: dpi,
            replay: None,
            _desktop: desktop,
        })
    }

    /// The hook contract carries EncoderFrame, including idle refreshes with
    /// new timestamps. Preserve the provider's replay bit for the worker map.
    pub(crate) fn track_replays(&mut self, replay: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.replay = Some(replay);
    }

    pub fn format(&self) -> CaptureFormat {
        self.format.clone()
    }

    fn settle(
        &mut self,
        result: CaptureResult<Option<Picture>>,
        decision: &mut Decision,
    ) -> ProviderResult<Option<EncoderFrame>> {
        match result {
            Ok(Some(picture)) => {
                if let Some(replay) = &self.replay {
                    replay.store(picture.replay, std::sync::atomic::Ordering::Relaxed);
                }
                self.sequence = self.sequence.wrapping_add(1);
                if let Some((reason, effect)) = picture.degraded {
                    let warning =
                        Warning::new("Windows desktop capture has limited output", reason, effect)
                            .for_operation("capture.frame", FailureAction::Degrade);
                    *decision = if self.last_degradation == picture.degraded {
                        Decision::with_explanation(warning)
                    } else {
                        Decision::explained(&self.logger, warning)
                    };
                } else {
                    *decision = Decision::fulfilled();
                }
                self.last_degradation = picture.degraded;
                Ok(Some(picture.frame))
            }
            Ok(None) => Ok(decision.fulfill(None)),
            Err(error) => {
                *decision = Decision::explained(
                    &self.logger,
                    Warning::new(
                        "Could not acquire a Windows desktop frame",
                        &error.to_string(),
                        "No frame is sent for this request. The host can retry the source or assess another capture route.",
                    )
                    .for_operation("capture.frame", FailureAction::FailOperation),
                );
                Err(error.into())
            }
        }
    }
}

impl CaptureProvider for WindowsCapture {
    type Frame = EncoderFrame;

    fn capture(&mut self, decision: &mut Decision) -> ProviderResult<Option<EncoderFrame>> {
        #[cfg(test)]
        if tests::simulate_stall(&self.backend) {
            return Ok(decision.fulfill(None));
        }
        let result = match &mut self.backend {
            Backend::DesktopDuplication(capture) => capture.capture(&self.clock, self.sequence),
            Backend::GraphicsCapture(capture) => capture.capture(&self.clock, self.sequence),
            Backend::Gdi(capture) => capture.capture(&self.clock, self.sequence).map(Some),
            #[cfg(test)]
            Backend::Fixture(capture) => capture.capture(),
        };
        self.settle(result, decision)
    }

    fn cleanup(&mut self) -> CleanupResult {
        match &mut self.backend {
            Backend::DesktopDuplication(capture) => capture.cleanup(),
            Backend::GraphicsCapture(capture) => capture.cleanup(),
            Backend::Gdi(capture) => capture.cleanup(),
            #[cfg(test)]
            Backend::Fixture(capture) => capture.cleanup(),
        }
    }
}
