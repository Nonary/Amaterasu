//! Windows desktop capture through the SDK capture provider contract.
pub use crate::wire::CaptureFormat;
use crate::wire::{Degradation, Picture, SDR_COLOR};
#[cfg(test)]
use vibeshine_sdk::encoder::FrameKind;

#[path = "windows/desktop.rs"]
pub mod desktop;
#[path = "windows/desktop_duplication.rs"]
mod desktop_duplication;
#[path = "windows/gdi.rs"]
mod gdi;
#[path = "windows/graphics_capture.rs"]
mod graphics_capture;
#[cfg(test)]
#[path = "windows/tests.rs"]
mod tests;
#[cfg(any(test, feature = "test-devices"))]
pub static STALL_NEXT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(any(test, feature = "test-devices"))]
fn simulate_stall(backend: &Backend) -> bool {
    #[cfg(test)]
    if matches!(backend, Backend::Fixture(_)) {
        return false;
    }
    #[cfg(not(test))]
    let _ = backend;
    thread_local! { static STALLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    STALLED.with(|stalled| {
        if STALL_NEXT.swap(false, std::sync::atomic::Ordering::SeqCst) {
            stalled.set(true);
        }
        stalled.get()
    })
}

mod bridge;
pub use bridge::{MODULE, provider_api};
pub use desktop_duplication::WindowsHdr;

use std::{fmt, sync::OnceLock};
use vibeshine_sdk::{
    encoder::EncoderFrame,
    lifecycle::{CleanupResult, ProviderContext, ResourceReuse},
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    stream::{CaptureProvider, ProviderResult},
};
use windows::{
    Win32::{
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

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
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
    pub fn candidates(prefer_ddx: bool, hdr: bool) -> Vec<Self> {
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

    pub fn cpu(self) -> bool {
        matches!(
            self,
            Self::WindowsGraphicsCaptureCpu | Self::DesktopDuplicationCpu | Self::Gdi
        )
    }

    pub fn name(self) -> &'static str {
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

    pub fn hdr(self) -> bool {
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
    #[cfg(any(test, feature = "test-devices"))]
    pub fn fixture() -> Self {
        Self {
            name: r"\\.\DISPLAY42".into(),
            width: 1920,
            height: 1080,
            adapter: Some("dxgi:00000000:0000002a".into()),
            devices: vec!["fixture-monitor".into()],
        }
    }

    /// Read a single-monitor desktop for RDP ownership checks in the host.
    pub fn sole_monitor(logger: &Logger) -> ProviderResult<Self> {
        let _dpi = DpiScope::enter(logger)?;
        Ok(gdi::sole_monitor()?.output())
    }

    pub fn devices(&self) -> &[String] {
        &self.devices
    }

    /// Use the monitor pinned for capture, even when the desktop has a
    /// negative origin. Only Remote Input has no monitor and uses primary.
    pub fn pointer_bounds(output: Option<&Self>, logger: &Logger) -> ProviderResult<[i32; 4]> {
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

enum Backend {
    Updated(Box<bridge::Session>),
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
    last_degradation: Option<Degradation>,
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
        let selection = bridge::Session::open(route, &monitor, pinned, size, logger);
        let (backend, format) = match selection {
            Ok(Some((updated, format))) => (Backend::Updated(Box::new(updated)), format),
            _ => {
                if let Err(reason) = selection {
                    let _ = logger.record_warning(
                        Warning::new(
                            "Could not open the selected Windows capture module",
                            &reason.to_string(),
                            "The bundled capture provider will try the same route and monitor.",
                        )
                        .for_operation("capture.open", FailureAction::UseFallback),
                    );
                }
                Backend::builtin(route, monitor, pinned, size, logger)?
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
    pub fn track_replays(&mut self, replay: std::sync::Arc<std::sync::atomic::AtomicBool>) {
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
                if let Some((reason, effect)) = &picture.degraded {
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
        #[cfg(any(test, feature = "test-devices"))]
        if simulate_stall(&self.backend) {
            return Ok(decision.fulfill(None));
        }
        let result = self.backend.pull(&self.clock, self.sequence);
        self.settle(result, decision)
    }

    fn cleanup(&mut self) -> CleanupResult {
        self.backend.cleanup()
    }
}

impl Backend {
    fn builtin(
        route: CaptureRoute,
        monitor: gdi::Monitor,
        pinned: Option<&CaptureOutput>,
        size: Option<(u32, u32)>,
        logger: &Logger,
    ) -> CaptureResult<(Self, CaptureFormat)> {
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

        Ok((backend, format))
    }
    fn pull(&mut self, clock: &PresentationClock, sequence: u64) -> CaptureResult<Option<Picture>> {
        match self {
            Backend::Updated(session) => session.pull(clock, sequence),
            Backend::DesktopDuplication(capture) => capture.capture(clock, sequence),
            Backend::GraphicsCapture(capture) => capture.capture(clock, sequence),
            Backend::Gdi(capture) => capture.capture(clock, sequence).map(Some),
            #[cfg(test)]
            Backend::Fixture(capture) => capture.capture(),
        }
    }
    fn cleanup(&mut self) -> CleanupResult {
        match self {
            Backend::Updated(session) => session.cleanup(),
            Backend::DesktopDuplication(capture) => capture.cleanup(),
            Backend::GraphicsCapture(capture) => capture.cleanup(),
            Backend::Gdi(capture) => capture.cleanup(),
            #[cfg(test)]
            Backend::Fixture(capture) => capture.cleanup(),
        }
    }
}
