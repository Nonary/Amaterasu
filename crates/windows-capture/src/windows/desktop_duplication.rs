//! GPU-copied Desktop Duplication frames on the monitored output's DXGI adapter.
#[path = "desktop_duplication/hdr.rs"]
mod hdr;

pub use hdr::WindowsHdr;
pub(super) use hdr::{HdrMonitor, probe_hdr};

use super::{
    CaptureError, CaptureFormat, CaptureResult, Picture, PresentationClock, SDR_COLOR,
    gdi::wide_name,
};
use std::{
    mem::size_of,
    num::NonZeroUsize,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    time::{Duration, Instant},
};
use vibeshine_sdk::{
    encoder::{
        ColorInfo, CpuFrame, CpuPlane, EncoderFrame, FrameKind, NativeFormat, NativeFrame,
        NativeResource, NativeSync, PixelFormat,
    },
    lifecycle::{CleanupFailure, CleanupResult},
    logging::{FailureAction, Logger, Warning},
};
use windows::{
    Win32::{
        Foundation::{E_NOINTERFACE, E_NOTIMPL, HMODULE, S_FALSE, S_OK},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::{
                D3D11_ASYNC_GETDATA_DONOTFLUSH, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ,
                D3D11_MAPPED_SUBRESOURCE, D3D11_QUERY_DESC, D3D11_QUERY_EVENT,
                D3D11_RESOURCE_MISC_SHARED, D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_SDK_VERSION,
                D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11CreateDevice,
                ID3D11Device, ID3D11DeviceContext, ID3D11Query, ID3D11Texture2D,
            },
            Dxgi::{
                Common::{
                    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
                    DXGI_MODE_ROTATION_IDENTITY, DXGI_SAMPLE_DESC,
                },
                CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_NOT_FOUND,
                DXGI_ERROR_UNSUPPORTED, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
                DXGI_SHARED_RESOURCE_READ, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1,
                IDXGIOutput5, IDXGIOutputDuplication, IDXGIResource1,
            },
        },
    },
    core::{BOOL, Interface, PCWSTR},
};

const COPY_GRACE: Duration = Duration::from_millis(120);
const REQUEST_WAIT: Duration = Duration::from_millis(2);
const POLL_DELAY: Duration = Duration::from_micros(200);

pub(super) struct DesktopDuplication {
    session: Option<Session>,
    logger: Logger,
}

struct Session {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    query: ID3D11Query,
    layout: D3D11_TEXTURE2D_DESC,
    native: bool,
    hdr: Option<HdrMonitor>,
    pending: Option<Copy>,
    idle: IdleDesktop,
    had_picture: bool,
    pointer_separate: bool,
    logger: Logger,
}

struct Copy {
    source: Acquired,
    target: Destination,
    timestamp_ns: u64,
    deadline: Instant,
    degradation: Option<(&'static str, &'static str)>,
}

#[derive(Clone)]
pub(super) struct Destination {
    texture: ID3D11Texture2D,
    shared: Option<std::sync::Arc<OwnedHandle>>,
}

impl DesktopDuplication {
    pub(super) fn open(
        name: &str,
        pinned_adapter: Option<&str>,
        native: bool,
        logger: Logger,
    ) -> CaptureResult<(Self, CaptureFormat)> {
        Self::open_mode(name, pinned_adapter, native, false, logger)
    }

    pub(super) fn open_hdr(
        name: &str,
        pinned_adapter: Option<&str>,
        logger: Logger,
    ) -> CaptureResult<(Self, CaptureFormat)> {
        Self::open_mode(name, pinned_adapter, true, true, logger)
    }

    fn open_mode(
        name: &str,
        pinned_adapter: Option<&str>,
        native: bool,
        hdr: bool,
        logger: Logger,
    ) -> CaptureResult<(Self, CaptureFormat)> {
        let (adapter, output) = locate(name)?;
        // SAFETY: this interface is returned by DXGI, and Windows initializes these output arguments.
        let adapter_id = luid_string(&adapter)?;
        if pinned_adapter.is_some_and(|expected| expected != adapter_id) {
            return Err(CaptureError::new(
                "The pinned monitor now belongs to a different DXGI adapter",
            ));
        }
        let hdr = hdr
            .then(|| HdrMonitor::new(name, &adapter_id, &output))
            .transpose()?;
        let (mut device, mut context) = (None, None);
        unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map_err(|e| {
            CaptureError::windows(
                "The selected output's adapter could not create a D3D11 capture device",
                e,
            )
        })?;
        let device = device.ok_or(CaptureError::new("D3D11 did not return a capture device"))?;
        let context = context.ok_or(CaptureError::new("D3D11 did not return a capture context"))?;
        let (duplication, dxgi_format, pixel_format) = if hdr.is_some() {
            (
                duplicate_hdr(&output, &device)?,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                PixelFormat::Rgba16Float,
            )
        } else {
            (
                duplicate(&output, &device, &logger)?,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                PixelFormat::Bgra8,
            )
        };
        // SAFETY: the duplication interface is live and returns its mode descriptor by value.
        let description = unsafe { duplication.GetDesc() };
        if description.Rotation != DXGI_MODE_ROTATION_IDENTITY {
            return Err(CaptureError::new(
                "Desktop Duplication would require rotating the selected monitor's texture",
            ));
        }
        let mode = description.ModeDesc;
        if mode.Width == 0 || mode.Height == 0 || (hdr.is_none() && mode.Format != dxgi_format) {
            return Err(CaptureError::new(
                "Desktop Duplication did not provide the requested capture layout",
            ));
        }
        let layout = D3D11_TEXTURE2D_DESC {
            Width: mode.Width,
            Height: mode.Height,
            MipLevels: 1,
            ArraySize: 1,
            // DuplicateOutput1 may choose the acquired fullscreen surface's layout.
            // Validate the actual texture before copying or delivering the first frame.
            Format: dxgi_format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: if native {
                D3D11_USAGE_DEFAULT
            } else {
                D3D11_USAGE_STAGING
            },
            BindFlags: if native {
                D3D11_BIND_SHADER_RESOURCE.0 as u32
            } else {
                0
            },
            CPUAccessFlags: if native {
                0
            } else {
                D3D11_CPU_ACCESS_READ.0 as u32
            },
            MiscFlags: if native {
                (D3D11_RESOURCE_MISC_SHARED | D3D11_RESOURCE_MISC_SHARED_NTHANDLE).0 as u32
            } else {
                0
            },
        };
        let query = create_copy_query(&device)?;
        // Verify allocations and export support before advertising this route to the host.
        let _ = Destination::new(&device, &layout, native)?;
        let format = CaptureFormat {
            width: mode.Width,
            height: mode.Height,
            input: if native {
                FrameKind::Native(NativeFormat::D3d11Texture(pixel_format))
            } else {
                FrameKind::Cpu(PixelFormat::Bgra8)
            },
            adapter: native.then_some(adapter_id),
        };
        Ok((
            Self {
                session: Some(Session {
                    device,
                    context,
                    duplication,
                    query,
                    layout,
                    native,
                    hdr,
                    pending: None,
                    idle: IdleDesktop::default(),
                    had_picture: false,
                    pointer_separate: false,
                    logger: logger.clone(),
                }),
                logger,
            },
            format,
        ))
    }

    pub(super) fn capture(
        &mut self,
        clock: &PresentationClock,
        sequence: u64,
    ) -> CaptureResult<Option<Picture>> {
        self.session
            .as_mut()
            .ok_or(CaptureError::new(
                "The Desktop Duplication provider has retired",
            ))?
            .capture(clock, sequence)
    }

    pub(super) fn cleanup(&mut self) -> CleanupResult {
        let Some(mut session) = self.session.take() else {
            return Ok(());
        };
        if session.pending.is_none() {
            return Ok(());
        }
        let copy_completed = session.wait_for_copy(Instant::now() + COPY_GRACE);
        // SAFETY: an error from this device's removal check confirms that Windows retired
        // its command queue, so the former GPU reader can no longer touch the acquisition.
        let device_removed = unsafe { session.device.GetDeviceRemovedReason() }.is_err();
        match (copy_completed, device_removed) {
            (Ok(true), _) | (_, true) => {
                if let Some(copy) = session.pending.take() {
                    copy.source
                        .release()
                        .map_err(|error| CleanupFailure::new(error.to_string()))?;
                }
            }
            (_, false) => {
                // Windows did not prove that the GPU stopped reading this frame. Keep the exact
                // context, acquired DXGI frame, texture and completion query pinned. A conflicting
                // duplication acquisition remains subject to DXGI's own availability check.
                let _ = self.logger.record_warning(Warning::new(
                    "Could not confirm the outstanding Desktop Duplication copy retired",
                        "The active device did not confirm completion before the cleanup deadline",
                    "Provider retirement continues while the in-flight desktop frame remains retained.",
                ).for_operation("capture.cleanup", FailureAction::Degrade));
                std::mem::forget(session);
            }
        }
        Ok(())
    }
}

impl Drop for DesktopDuplication {
    fn drop(&mut self) {
        if let Err(error) = self.cleanup() {
            error.warn(
                &self.logger,
                "Could not retire the Desktop Duplication frame",
                "Provider retirement continues and its duplication object is closed.",
            );
        }
    }
}

impl Session {
    fn capture(
        &mut self,
        clock: &PresentationClock,
        sequence: u64,
    ) -> CaptureResult<Option<Picture>> {
        if self.pending.is_none() {
            if let Some(hdr) = &mut self.hdr {
                hdr.current()?;
            }
            self.pending = self.acquire(clock)?;
        }
        let Some(copy) = self.pending.as_ref() else {
            return self
                .idle
                .refresh(&self.device, &self.context, &self.layout, clock, sequence);
        };
        if !self.wait_for_copy((Instant::now() + REQUEST_WAIT).min(copy.deadline))? {
            if Instant::now() >= copy.deadline {
                return Err(CaptureError::new(
                    "D3D11 did not confirm completion of the acquired desktop copy",
                ));
            }
            return Ok(None);
        }
        let copy = self
            .pending
            .take()
            .expect("the completed copy is retained by the session");
        copy.source.release()?;
        let frame = if self.native {
            let (pixel, color) = match &mut self.hdr {
                Some(hdr) => (PixelFormat::Rgba16Float, hdr.current()?.color()),
                None => (PixelFormat::Bgra8, SDR_COLOR),
            };
            self.idle.remember(&copy.target, pixel, color);
            copy.target.native_frame(
                &self.device,
                &self.layout,
                pixel,
                color,
                sequence,
                copy.timestamp_ns,
            )?
        } else {
            self.idle
                .remember(&copy.target, PixelFormat::Bgra8, SDR_COLOR);
            copy.target
                .cpu_frame(&self.context, &self.layout, sequence, copy.timestamp_ns)?
        };
        self.had_picture = true;
        Ok(Some(Picture {
            replay: false,
            frame,
            degraded: copy
                .degradation
                .map(|(reason, effect)| (reason.into(), effect.into())),
        }))
    }

    fn acquire(&mut self, clock: &PresentationClock) -> CaptureResult<Option<Copy>> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        // SAFETY: both output pointers remain writable for the bounded, nonblocking acquisition.
        match unsafe {
            self.duplication
                .AcquireNextFrame(0, &mut info, &mut resource)
        } {
            Ok(()) => (),
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
            Err(e) => {
                return Err(CaptureError::windows(
                    "DXGI could not acquire a desktop presentation",
                    e,
                ));
            }
        }
        let mut source = Acquired {
            duplication: self.duplication.clone(),
            logger: self.logger.clone(),
            active: true,
            texture: None,
        };
        if info.LastMouseUpdateTime != 0 {
            self.pointer_separate = info.PointerPosition.Visible.as_bool();
        }
        if self.had_picture && info.LastPresentTime == 0 {
            source.release()?;
            return Ok(None);
        }
        let texture: ID3D11Texture2D = resource
            .ok_or(CaptureError::new(
                "DXGI did not return the acquired desktop resource",
            ))?
            .cast()
            .map_err(|e| {
                CaptureError::windows("The acquired desktop resource is not a D3D11 texture", e)
            })?;
        let mut description = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: this texture belongs to the currently acquired duplication frame.
        unsafe { texture.GetDesc(&mut description) };
        if description.Width != self.layout.Width
            || description.Height != self.layout.Height
            || description.Format != self.layout.Format
            || description.MipLevels != 1
            || description.ArraySize != 1
            || description.SampleDesc != self.layout.SampleDesc
        {
            return Err(CaptureError::new(
                "The acquired desktop texture differs from the pinned capture layout",
            ));
        }
        let timestamp_ns = if info.LastPresentTime == 0 {
            clock.now()?
        } else {
            clock.nanos(info.LastPresentTime)?
        };
        let degradation = match (
            info.ProtectedContentMaskedOut.as_bool(),
            self.pointer_separate,
        ) {
            (true, true) => Some((
                "Windows masked protected content and reported a separate hardware pointer",
                "Protected regions are masked and the separate mouse pointer is omitted from this frame.",
            )),
            (true, false) => Some((
                "Windows masked protected content in the captured desktop",
                "Protected regions remain masked in this frame.",
            )),
            (false, true) => Some((
                "DXGI supplied the hardware pointer separately from the desktop image",
                "This capture route sends the desktop frame without the separate mouse pointer.",
            )),
            (false, false) => None,
        };
        let target = Destination::new(&self.device, &self.layout, self.native)?;
        // SAFETY: source and target layouts match this thread's immediate context. Keep the
        // duplication lease and both textures until the query confirms the GPU read ended.
        unsafe {
            self.context.CopyResource(&target.texture, &texture);
            self.context.End(&self.query);
            self.context.Flush();
        }
        source.texture = Some(texture);
        Ok(Some(Copy {
            source,
            target,
            timestamp_ns,
            deadline: Instant::now() + COPY_GRACE,
            degradation,
        }))
    }

    fn wait_for_copy(&self, deadline: Instant) -> CaptureResult<bool> {
        loop {
            if copy_finished(&self.context, &self.query)? {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            std::thread::sleep(POLL_DELAY);
        }
    }
}

pub(super) fn create_copy_query(device: &ID3D11Device) -> CaptureResult<ID3D11Query> {
    let mut query = None;
    let desc = D3D11_QUERY_DESC {
        Query: D3D11_QUERY_EVENT,
        MiscFlags: 0,
    };
    // SAFETY: the event descriptor and writable query output are valid for this call.
    unsafe { device.CreateQuery(&desc, Some(&mut query)) }.map_err(|e| {
        CaptureError::windows(
            "D3D11 could not create the capture copy completion query",
            e,
        )
    })?;
    query.ok_or(CaptureError::new(
        "D3D11 did not return a capture copy completion query",
    ))
}

pub(super) fn copy_finished(
    context: &ID3D11DeviceContext,
    query: &ID3D11Query,
) -> CaptureResult<bool> {
    let mut completed = BOOL(0);
    // SAFETY: GetData borrows the active event query and writes a Win32 BOOL. The raw
    // HRESULT is needed to distinguish S_FALSE (incomplete) from S_OK.
    let status = unsafe {
        (context.vtable().GetData)(
            context.as_raw(),
            query.as_raw(),
            std::ptr::from_mut(&mut completed).cast(),
            size_of::<BOOL>() as u32,
            D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32,
        )
    };
    match status {
        S_OK => Ok(completed.as_bool()),
        S_FALSE => Ok(false),
        status => Err(CaptureError::windows(
            "D3D11 could not read the desktop copy completion query",
            status.into(),
        )),
    }
}

struct Acquired {
    duplication: IDXGIOutputDuplication,
    logger: Logger,
    active: bool,
    // Keep the acquired COM resource as well as the duplication lease.
    texture: Option<ID3D11Texture2D>,
}

impl Acquired {
    fn release(mut self) -> CaptureResult<()> {
        self.release_once()
    }

    fn release_once(&mut self) -> CaptureResult<()> {
        if !std::mem::take(&mut self.active) {
            return Ok(());
        }
        // SAFETY: this guard owns one completed acquisition and releases it at most once.
        match unsafe { self.duplication.ReleaseFrame() } {
            Ok(()) => Ok(()),
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => Err(CaptureError::windows(
                "DXGI lost access to the desktop before releasing the captured frame",
                e,
            )),
            Err(e) => Err(CaptureError::windows(
                "DXGI could not release its desktop frame",
                e,
            )),
        }
    }
}

impl Drop for Acquired {
    fn drop(&mut self) {
        if let Err(error) = self.release_once() {
            let _ = self.logger.record_warning(Warning::new(
                "Could not release the acquired Desktop Duplication frame",
                &error.to_string(),
                "The original capture operation result is preserved and capture retirement can continue.",
            ).for_operation("capture.cleanup", FailureAction::Degrade));
        }
    }
}

impl Destination {
    pub(super) fn new(
        device: &ID3D11Device,
        layout: &D3D11_TEXTURE2D_DESC,
        native: bool,
    ) -> CaptureResult<Self> {
        let mut texture = None;
        // SAFETY: a one-subresource descriptor and writable COM output live through allocation.
        unsafe { device.CreateTexture2D(layout, None, Some(&mut texture)) }.map_err(|e| {
            CaptureError::windows("D3D11 could not allocate the desktop snapshot", e)
        })?;
        let texture: ID3D11Texture2D = texture.ok_or(CaptureError::new(
            "D3D11 did not return the snapshot texture",
        ))?;
        let shared = if native {
            let resource: IDXGIResource1 = texture.cast().map_err(|e| {
                CaptureError::windows(
                    "D3D11 could not expose the desktop snapshot as a DXGI resource",
                    e,
                )
            })?;
            // SAFETY: this single export returns a new, caller-owned NT handle for this unique texture.
            let handle = unsafe {
                resource.CreateSharedHandle(None, DXGI_SHARED_RESOURCE_READ.0, PCWSTR::null())
            }
            .map_err(|e| {
                CaptureError::windows(
                    "DXGI could not export an NT handle for the desktop snapshot",
                    e,
                )
            })?;
            if handle.is_invalid() {
                return Err(CaptureError::new(
                    "DXGI returned an invalid desktop snapshot handle",
                ));
            }
            Some(std::sync::Arc::new(unsafe {
                OwnedHandle::from_raw_handle(handle.0)
            }))
        } else {
            None
        };
        Ok(Self { texture, shared })
    }

    pub(super) fn texture(&self) -> &ID3D11Texture2D {
        &self.texture
    }

    pub(super) fn native_frame(
        self,
        device: &ID3D11Device,
        layout: &D3D11_TEXTURE2D_DESC,
        pixel: PixelFormat,
        color: ColorInfo,
        sequence: u64,
        timestamp_ns: u64,
    ) -> CaptureResult<EncoderFrame> {
        let handle = self.shared.ok_or(CaptureError::new(
            "DXGI did not export a desktop snapshot handle",
        ))?;
        let id = NonZeroUsize::new(handle.as_raw_handle() as usize).ok_or(CaptureError::new(
            "DXGI returned an empty desktop snapshot handle",
        ))?;
        Ok(EncoderFrame::Native(NativeFrame {
            width: layout.Width,
            height: layout.Height,
            format: NativeFormat::D3d11Texture(pixel),
            color: Some(color),
            sequence,
            timestamp_ns,
            subresource_index: 0,
            // Query completion already established that this producer made its final write.
            resource: NativeResource::new(
                id,
                NativeSync::Ready,
                (handle, self.texture, device.clone()),
            ),
        }))
    }

    pub(super) fn cpu_frame(
        self,
        context: &ID3D11DeviceContext,
        layout: &D3D11_TEXTURE2D_DESC,
        sequence: u64,
        timestamp_ns: u64,
    ) -> CaptureResult<EncoderFrame> {
        let (width, height) = (layout.Width, layout.Height);
        let mut bytes = Vec::new();
        let stride = width as usize * 4;
        let len = stride
            .checked_mul(height as usize)
            .ok_or(CaptureError::new("The DXGI CPU frame is too large"))?;
        bytes.try_reserve_exact(len).map_err(|_| {
            CaptureError::new("Could not allocate the CPU frame for Desktop Duplication")
        })?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: the query completed on this thread and the staging texture has CPU read access.
        unsafe {
            context.Map(
                &self.texture,
                0,
                D3D11_MAP_READ,
                D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                Some(&mut mapped),
            )
        }
        .map_err(|e| {
            CaptureError::windows(
                "D3D11 could not map the completed desktop staging texture",
                e,
            )
        })?;
        let pitch = mapped.RowPitch as usize;
        let layout_valid = !mapped.pData.is_null()
            && pitch >= stride
            && pitch
                .checked_mul(height as usize)
                .is_some_and(|size| size <= isize::MAX as usize);
        // SAFETY: the mapped texture remains live through Unmap. The row pitch and extent were checked.
        unsafe {
            if layout_valid {
                for row in 0..height as usize {
                    let row = mapped.pData.cast::<u8>().add(row * pitch);
                    bytes.extend_from_slice(std::slice::from_raw_parts(row, stride));
                }
            }
            context.Unmap(&self.texture, 0);
        }
        if !layout_valid {
            return Err(CaptureError::new(
                "D3D11 mapped an invalid desktop staging layout",
            ));
        }
        Ok(EncoderFrame::Cpu(CpuFrame {
            width,
            height,
            format: PixelFormat::Bgra8,
            color: Some(SDR_COLOR),
            sequence,
            timestamp_ns,
            bytes,
            planes: vec![CpuPlane { offset: 0, stride }],
        }))
    }
}

pub(super) fn adapter_identity(name: &str) -> CaptureResult<String> {
    let (adapter, _) = locate(name)?;
    luid_string(&adapter)
}

pub(super) fn luid_string(adapter: &IDXGIAdapter1) -> CaptureResult<String> {
    // SAFETY: the adapter belongs to the owned DXGI inventory.
    let luid = unsafe { adapter.GetDesc1() }
        .map_err(|e| {
            CaptureError::windows("DXGI could not establish the capture adapter identity", e)
        })?
        .AdapterLuid;
    Ok(format!(
        "dxgi:{:08x}:{:08x}",
        luid.HighPart as u32, luid.LowPart
    ))
}

pub(super) fn locate(name: &str) -> CaptureResult<(IDXGIAdapter1, IDXGIOutput)> {
    // SAFETY: DXGI creates an owned factory and enumerates interfaces scoped to this thread.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(|e| {
            CaptureError::windows("Windows could not initialize the DXGI capture inventory", e)
        })?;
        let mut selected = None;
        for index in 0.. {
            let adapter = match factory.EnumAdapters1(index) {
                Ok(adapter) => adapter,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(e) => {
                    return Err(CaptureError::windows(
                        "DXGI could not enumerate capture adapters",
                        e,
                    ));
                }
            };
            for index in 0.. {
                let output = match adapter.EnumOutputs(index) {
                    Ok(output) => output,
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(e) => {
                        return Err(CaptureError::windows(
                            "DXGI could not enumerate adapter outputs",
                            e,
                        ));
                    }
                };
                let description = output.GetDesc().map_err(|e| {
                    CaptureError::windows("DXGI could not read an output identity", e)
                })?;
                if description.AttachedToDesktop.as_bool()
                    && name.eq_ignore_ascii_case(&wide_name(&description.DeviceName))
                {
                    if selected.replace((adapter.clone(), output)).is_some() {
                        return Err(CaptureError::new(
                            "More than one attached DXGI output has the pinned monitor name",
                        ));
                    }
                }
            }
        }
        selected.ok_or(CaptureError::new(
            "DXGI could not find the pinned monitor on an attached adapter output",
        ))
    }
}

fn duplicate_hdr(
    output: &IDXGIOutput,
    device: &ID3D11Device,
) -> CaptureResult<IDXGIOutputDuplication> {
    let output: IDXGIOutput5 = output.cast().map_err(|error| {
        CaptureError::windows("DXGI does not expose HDR Desktop Duplication", error)
    })?;
    // SAFETY: the device was created on the adapter that owns this output. FP16
    // is the only acceptable format because this route must preserve HDR.
    unsafe { output.DuplicateOutput1(device, 0, &[DXGI_FORMAT_R16G16B16A16_FLOAT]) }.map_err(
        |error| CaptureError::windows("DXGI could not duplicate the HDR output in FP16", error),
    )
}

fn duplicate(
    output: &IDXGIOutput,
    device: &ID3D11Device,
    logger: &Logger,
) -> CaptureResult<IDXGIOutputDuplication> {
    let creation = output.cast::<IDXGIOutput5>().and_then(|v5| {
        // SAFETY: this device belongs to the adapter of the selected DXGI output.
        unsafe { v5.DuplicateOutput1(device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]) }
    });
    match creation {
        Ok(duplication) => return Ok(duplication),
        Err(e) if [E_NOINTERFACE, E_NOTIMPL, DXGI_ERROR_UNSUPPORTED].contains(&e.code()) => {
            let _ = logger.record_warning(Warning::new(
                "The preferred Desktop Duplication interface is unavailable",
                &CaptureError::windows("DXGI did not support DuplicateOutput1 on this output", e).to_string(),
                "Capture will try the original BGRA Desktop Duplication interface for the same monitor.",
            ).for_operation("capture.open", FailureAction::UseFallback));
        }
        Err(e) => {
            return Err(CaptureError::windows(
                "DXGI could not duplicate the selected output",
                e,
            ));
        }
    }
    let output: IDXGIOutput1 = output.cast().map_err(|e| {
        CaptureError::windows(
            "DXGI does not expose Desktop Duplication on the selected output",
            e,
        )
    })?;
    // SAFETY: this device belongs to the adapter of the selected DXGI output.
    unsafe { output.DuplicateOutput(device) }.map_err(|e| {
        CaptureError::windows(
            "DXGI could not open legacy Desktop Duplication on the selected output",
            e,
        )
    })
}

// Both Windows providers are change-driven. Keep only the last completed,
// immutable GPU copy for this open output. No extra pixel copy on active frames.
// Never refresh on capture errors, pending copies, or across a route reopen.
#[derive(Default)]
pub(super) struct IdleDesktop {
    last: Option<(Instant, Destination, PixelFormat, ColorInfo)>,
}

impl IdleDesktop {
    pub(super) fn remember(&mut self, target: &Destination, pixel: PixelFormat, color: ColorInfo) {
        self.last = Some((Instant::now(), target.clone(), pixel, color));
    }

    pub(super) fn refresh(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        layout: &D3D11_TEXTURE2D_DESC,
        clock: &PresentationClock,
        sequence: u64,
    ) -> CaptureResult<Option<Picture>> {
        let Some((sent, target, pixel, color)) = &mut self.last else {
            return Ok(None);
        };
        if sent.elapsed() < Duration::from_secs(1) {
            return Ok(None);
        }
        let timestamp = clock.now()?;
        let frame = if target.shared.is_some() {
            target
                .clone()
                .native_frame(device, layout, *pixel, *color, sequence, timestamp)?
        } else {
            target
                .clone()
                .cpu_frame(context, layout, sequence, timestamp)?
        };
        *sent = Instant::now();
        Ok(Some(Picture {
            replay: true,
            frame,
            degraded: None,
        }))
    }
}
