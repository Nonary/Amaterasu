//! SDR CPU fallback for the same enumerated monitor as Desktop Duplication.
use super::{
    CaptureError, CaptureFormat, CaptureOutput, CaptureResult, Picture, PresentationClock,
    SDR_COLOR,
};
use std::{
    ffi::c_void,
    mem::size_of,
    ptr::NonNull,
    time::{Duration, Instant},
};
use vibeshine_sdk::{
    encoder::{CpuFrame, CpuPlane, EncoderFrame, FrameKind, PixelFormat},
    lifecycle::CleanupResult,
    logging::{FailureAction, Logger, Warning},
};
use windows::Win32::{
    Foundation::{LPARAM, RECT},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLACKNESS, BitBlt, CAPTUREBLT, COLORONCOLOR,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DISPLAY_DEVICE_ACTIVE,
        DISPLAY_DEVICEW, DeleteDC, DeleteObject, EnumDisplayDevicesW, EnumDisplayMonitors,
        GdiFlush, GetDC, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFOEXW, PatBlt,
        ReleaseDC, SRCCOPY, SelectObject, SetStretchBltMode, StretchBlt,
    },
    UI::WindowsAndMessaging::{
        CURSOR_SHOWING, CURSORINFO, DI_NORMAL, DrawIconEx, EDD_GET_DEVICE_INTERFACE_NAME,
        GetCursorInfo, GetIconInfo, HICON, ICONINFO, MONITORINFOF_PRIMARY,
    },
};
use windows::core::{BOOL, PCWSTR};

pub(super) struct Monitor {
    pub(super) name: String,
    pub(super) rect: RECT,
    handle: HMONITOR,
}

impl Monitor {
    pub(super) fn output(&self) -> CaptureOutput {
        CaptureOutput {
            name: self.name.clone(),
            width: (self.rect.right - self.rect.left) as u32,
            height: (self.rect.bottom - self.rect.top) as u32,
            adapter: None,
            devices: active_devices(&self.name),
        }
    }
}

pub(super) fn verify_devices(name: &str, pinned: &[String]) -> CaptureResult<()> {
    if !pinned.is_empty() && active_devices(name) != pinned {
        return Err(CaptureError::new(
            "The active monitor devices behind the pinned Windows output changed or could not be verified",
        ));
    }
    Ok(())
}

fn active_devices(name: &str) -> Vec<String> {
    let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let mut devices = Vec::new();
    for index in 0.. {
        let mut info = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        // SAFETY: GDI receives a terminated adapter name and a descriptor of the advertised size.
        if !unsafe {
            EnumDisplayDevicesW(
                PCWSTR(name.as_ptr()),
                index,
                &mut info,
                EDD_GET_DEVICE_INTERFACE_NAME,
            )
        }
        .as_bool()
        {
            break;
        }
        if (info.StateFlags.0 & DISPLAY_DEVICE_ACTIVE.0) != 0 {
            let path = wide_name(&info.DeviceID);
            if path.starts_with(r"\\?\") {
                devices.push(path.to_ascii_lowercase());
            }
        }
    }
    devices.sort_unstable();
    devices.dedup();
    devices
}

struct MonitorSearch<'a> {
    name: Option<&'a str>,
    found: Option<Monitor>,
    unreadable: bool,
    count: usize,
}

fn monitor_info(handle: HMONITOR) -> CaptureResult<MONITORINFOEXW> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: cbSize selects the full MONITORINFOEXW allocation behind the MONITORINFO pointer.
    if !unsafe { GetMonitorInfoW(handle, &mut info.monitorInfo) }.as_bool() {
        return Err(CaptureError::new(
            "Windows could not read the selected monitor geometry",
        ));
    }
    Ok(info)
}

pub(super) fn wide_name(name: &[u16]) -> String {
    let end = name
        .iter()
        .position(|&code| code == 0)
        .unwrap_or(name.len());
    String::from_utf16_lossy(&name[..end])
}

unsafe extern "system" fn search_monitor(
    handle: HMONITOR,
    _: HDC,
    _: *mut RECT,
    data: LPARAM,
) -> BOOL {
    // SAFETY: EnumDisplayMonitors invokes this callback synchronously with our live search.
    let search = unsafe { &mut *(data.0 as *mut MonitorSearch<'_>) };
    search.count += 1;
    match monitor_info(handle) {
        Ok(info) => {
            let name = wide_name(&info.szDevice);
            let selected = search.name.map_or(
                info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                |wanted| wanted.eq_ignore_ascii_case(&name),
            );
            if selected {
                search.found = Some(Monitor {
                    name,
                    rect: info.monitorInfo.rcMonitor,
                    handle,
                });
            }
        }
        Err(_) => search.unreadable = true,
    }
    BOOL(1)
}

pub(super) fn select(name: Option<&str>) -> CaptureResult<Monitor> {
    select_checked(name, false)
}

pub(super) fn sole_monitor() -> CaptureResult<Monitor> {
    select_checked(None, true)
}

fn select_checked(name: Option<&str>, require_single: bool) -> CaptureResult<Monitor> {
    let mut search = MonitorSearch {
        name,
        found: None,
        unreadable: false,
        count: 0,
    };
    // SAFETY: the borrowed search lives through synchronous enumeration.
    if !unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(search_monitor),
            LPARAM(&mut search as *mut _ as isize),
        )
    }
    .as_bool()
    {
        return Err(CaptureError::new(
            "Windows could not enumerate the interactive desktop monitors",
        ));
    }
    if require_single && (search.unreadable || search.count != 1) {
        return Err(CaptureError::new(
            "Remote desktop requires exactly one readable monitor",
        ));
    }
    let Some(monitor) = search.found else {
        return Err(CaptureError::new(if search.unreadable {
            "Windows could not verify the selected monitor in the desktop inventory"
        } else {
            "The selected monitor is not attached to the interactive desktop"
        }));
    };
    let rect = monitor.rect;
    let valid_axis = |start: i32, end: i32| end.checked_sub(start).is_some_and(|size| size > 0);
    if !valid_axis(rect.left, rect.right) || !valid_axis(rect.top, rect.bottom) {
        return Err(CaptureError::new(
            "The selected monitor has invalid desktop geometry",
        ));
    }
    Ok(monitor)
}

pub(super) struct GdiCapture {
    monitor: Monitor,
    width: i32,
    height: i32,
    buffer: BitmapCapture,
    scaled: Option<ScaledTarget>,
    devices: Vec<String>,
    recheck_at: Instant,
}

struct ScaledTarget {
    buffer: BitmapCapture,
    size: (i32, i32),
    fit: (i32, i32, i32, i32),
}

fn fit_inside(source: (i32, i32), target: (i32, i32)) -> (i32, i32, i32, i32) {
    let (sw, sh) = (i64::from(source.0), i64::from(source.1));
    let (tw, th) = (i64::from(target.0), i64::from(target.1));
    let (width, height) = if sw * th > sh * tw {
        (tw, (tw * sh / sw).max(1))
    } else {
        ((th * sw / sh).max(1), th)
    };
    (
        ((tw - width) / 2) as i32,
        ((th - height) / 2) as i32,
        width as i32,
        height as i32,
    )
}

impl ScaledTarget {
    fn new(source: (i32, i32), size: (i32, i32), logger: Logger) -> CaptureResult<Self> {
        let buffer = BitmapCapture::new(size.0, size.1, logger)?;
        // SAFETY: the compatible memory DC is owned by the target bitmap.
        if unsafe { SetStretchBltMode(buffer.memory, COLORONCOLOR) } == 0 {
            return Err(CaptureError::new("GDI could not configure desktop scaling"));
        }
        Ok(Self {
            buffer,
            size,
            fit: fit_inside(source, size),
        })
    }

    fn draw(&self, source: HDC, source_size: (i32, i32)) -> CaptureResult<()> {
        let (x, y, width, height) = self.fit;
        // SAFETY: both bitmap DCs are valid, and source and destination fit their allocations.
        unsafe {
            if (width, height) != self.size
                && !PatBlt(
                    self.buffer.memory,
                    0,
                    0,
                    self.size.0,
                    self.size.1,
                    BLACKNESS,
                )
                .as_bool()
            {
                return Err(CaptureError::new(
                    "GDI could not clear the desktop scaling borders",
                ));
            }
            if !StretchBlt(
                self.buffer.memory,
                x,
                y,
                width,
                height,
                Some(source),
                0,
                0,
                source_size.0,
                source_size.1,
                SRCCOPY,
            )
            .as_bool()
            {
                return Err(CaptureError::new(
                    "GDI could not stretch the desktop into the requested frame",
                ));
            }
        }
        Ok(())
    }
}

impl GdiCapture {
    pub(super) fn open(
        monitor: Monitor,
        size: Option<(u32, u32)>,
        logger: Logger,
    ) -> CaptureResult<(Self, CaptureFormat)> {
        let output = monitor.output();
        let width = output.width as i32;
        let height = output.height as i32;
        let (frame_width, frame_height) = size.unwrap_or((output.width, output.height));
        if size.is_some()
            && (!(2..=8192).contains(&frame_width) || !(2..=8192).contains(&frame_height))
        {
            return Err(CaptureError::new(
                "The requested GDI frame dimensions must each be between 2 and 8192 pixels",
            ));
        }
        let buffer = BitmapCapture::new(width, height, logger.clone())?;
        let target = (frame_width as i32, frame_height as i32);
        let scaled = (target != (width, height))
            .then(|| ScaledTarget::new((width, height), target, logger))
            .transpose()?;
        Ok((
            Self {
                monitor,
                width,
                height,
                buffer,
                scaled,
                devices: output.devices,
                recheck_at: Instant::now() + Duration::from_millis(500),
            },
            CaptureFormat {
                width: frame_width,
                height: frame_height,
                input: FrameKind::Cpu(PixelFormat::Bgra8),
                adapter: None,
            },
        ))
    }

    pub(super) fn capture(
        &mut self,
        clock: &PresentationClock,
        sequence: u64,
    ) -> CaptureResult<Picture> {
        let info = monitor_info(self.monitor.handle)?;
        let rect = info.monitorInfo.rcMonitor;
        if self.monitor.rect != rect
            || !self
                .monitor
                .name
                .eq_ignore_ascii_case(&wide_name(&info.szDevice))
        {
            return Err(CaptureError::new(
                "The selected GDI monitor changed after capture was opened",
            ));
        }
        let now = Instant::now();
        if now >= self.recheck_at {
            verify_devices(&self.monitor.name, &self.devices)?;
            self.recheck_at = now + Duration::from_millis(500);
        }
        let timestamp_ns = clock.now()?;
        // SAFETY: these DCs and the selected bitmap are owned by this provider.
        unsafe {
            BitBlt(
                self.buffer.memory,
                0,
                0,
                self.width,
                self.height,
                Some(self.buffer.desktop),
                rect.left,
                rect.top,
                SRCCOPY | CAPTUREBLT,
            )
        }
        .map_err(|e| {
            CaptureError::windows("GDI could not copy pixels from the selected monitor", e)
        })?;
        let cursor_failure = draw_cursor(self.buffer.memory, rect).err();
        let (buffer, width, height, degraded) = if let Some(scaled) = &self.scaled {
            scaled.draw(self.buffer.memory, (self.width, self.height))?;
            let explanation = if cursor_failure.is_some() {
                (
                    "The desktop geometry differs from the requested frame and Windows could not composite the pointer",
                    "The host receives letterbox-scaled desktop pixels without the separate mouse pointer.",
                )
            } else {
                (
                    "The desktop geometry differs from the requested frame",
                    "The host receives scaled desktop pixels with the original aspect ratio and black borders where needed.",
                )
            };
            (
                &scaled.buffer,
                scaled.size.0,
                scaled.size.1,
                Some(explanation),
            )
        } else {
            let degraded = cursor_failure.map(|reason| {
                (
                    reason,
                    "The capture frame is sent without the separate mouse pointer.",
                )
            });
            (&self.buffer, self.width, self.height, degraded)
        };
        // SAFETY: finish pending GDI drawing before reading the selected DIB memory.
        if !unsafe { GdiFlush() }.as_bool() {
            return Err(CaptureError::new(
                "GDI could not confirm completion of the desktop copy",
            ));
        }
        let pixels = buffer
            .pixels
            .ok_or(CaptureError::new("The GDI bitmap is no longer owned"))?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(buffer.bytes)
            .map_err(|_| CaptureError::new("Could not allocate the CPU frame for GDI capture"))?;
        // SAFETY: the top-down DIB covers exactly `bytes` checked bytes, and the flush ended GDI writes.
        bytes.extend_from_slice(unsafe {
            std::slice::from_raw_parts(pixels.as_ptr().cast::<u8>(), buffer.bytes)
        });
        for pixel in bytes.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        Ok(Picture {
            replay: false,
            frame: EncoderFrame::Cpu(CpuFrame {
                width: width as u32,
                height: height as u32,
                format: PixelFormat::Bgra8,
                color: Some(SDR_COLOR),
                sequence,
                timestamp_ns,
                bytes,
                planes: vec![CpuPlane {
                    offset: 0,
                    stride: width as usize * 4,
                }],
            }),
            degraded: degraded.map(|(reason, effect)| (reason.into(), effect.into())),
        })
    }

    pub(super) fn cleanup(&mut self) -> CleanupResult {
        if let Some(scaled) = self.scaled.as_mut() {
            scaled.buffer.release();
        }
        self.buffer.release();
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn desktop_scaling_centers_both_pillarbox_and_letterbox() {
    assert_eq!(fit_inside((1920, 1080), (1280, 720)), (0, 0, 1280, 720));
    assert_eq!(fit_inside((1920, 1080), (720, 720)), (0, 157, 720, 405));
    assert_eq!(fit_inside((720, 720), (1280, 720)), (280, 0, 720, 720));
    assert_eq!(fit_inside((7680, 1), (2, 2)), (0, 0, 2, 1));
}

struct BitmapCapture {
    desktop: HDC,
    memory: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    pixels: Option<NonNull<c_void>>,
    bytes: usize,
    logger: Logger,
}

impl BitmapCapture {
    fn new(width: i32, height: i32, logger: Logger) -> CaptureResult<Self> {
        let bytes = (width as usize)
            .checked_mul(4)
            .and_then(|stride| stride.checked_mul(height as usize))
            .filter(|&bytes| bytes <= isize::MAX as usize && bytes <= u32::MAX as usize)
            .ok_or(CaptureError::new(
                "The selected monitor is too large for a GDI bitmap",
            ))?;
        let mut owned = Self {
            desktop: HDC::default(),
            memory: HDC::default(),
            bitmap: HBITMAP::default(),
            previous: HGDIOBJ::default(),
            pixels: None,
            bytes,
            logger,
        };
        // SAFETY: handle acquisition occurs on the provider thread. Partial allocations belong to `owned`.
        unsafe {
            owned.desktop = GetDC(None);
            if owned.desktop.is_invalid() {
                return Err(CaptureError::new(
                    "GDI could not get the interactive desktop device context",
                ));
            }
            owned.memory = CreateCompatibleDC(Some(owned.desktop));
            if owned.memory.is_invalid() {
                return Err(CaptureError::new(
                    "GDI could not create a memory device context",
                ));
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut pixels = std::ptr::null_mut();
            owned.bitmap = CreateDIBSection(
                Some(owned.memory),
                &info,
                DIB_RGB_COLORS,
                &mut pixels,
                None,
                0,
            )
            .map_err(|e| {
                CaptureError::windows("GDI could not allocate a top-down desktop bitmap", e)
            })?;
            owned.pixels = NonNull::new(pixels);
            if owned.pixels.is_none() {
                return Err(CaptureError::new(
                    "GDI did not map the desktop bitmap pixels",
                ));
            }
            let previous = SelectObject(owned.memory, owned.bitmap.into());
            if previous.is_invalid() {
                return Err(CaptureError::new("GDI could not select the desktop bitmap"));
            }
            owned.previous = previous;
        }
        Ok(owned)
    }

    fn release(&mut self) {
        let warn = |reason| {
            let _ = self.logger.record_warning(
                Warning::new(
                    "Could not retire a Windows GDI capture resource",
                    reason,
                    "Provider retirement continues with the remaining independent releases.",
                )
                .for_operation("capture.cleanup", FailureAction::Degrade),
            );
        };
        self.pixels = None;
        // SAFETY: release only this instance's objects, on their owning thread.
        unsafe {
            if !self.previous.is_invalid()
                && SelectObject(self.memory, std::mem::take(&mut self.previous)).is_invalid()
            {
                warn("GDI did not confirm deselecting the captured bitmap");
            }
            if !self.memory.is_invalid() && !DeleteDC(std::mem::take(&mut self.memory)).as_bool() {
                warn("GDI did not confirm deleting the memory device context");
            }
            if !self.bitmap.is_invalid()
                && !DeleteObject(std::mem::take(&mut self.bitmap).into()).as_bool()
            {
                warn("GDI did not confirm deleting the desktop bitmap");
            }
            if !self.desktop.is_invalid() && ReleaseDC(None, std::mem::take(&mut self.desktop)) != 1
            {
                warn("GDI did not confirm releasing the desktop device context");
            }
        }
    }
}

impl Drop for BitmapCapture {
    fn drop(&mut self) {
        self.release();
    }
}

fn draw_cursor(dc: HDC, rect: RECT) -> Result<(), &'static str> {
    let mut cursor = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: Windows writes cursor metadata to the initialized CURSORINFO and ICONINFO structures.
    unsafe { GetCursorInfo(&mut cursor) }.map_err(|_| "Windows could not read the cursor state")?;
    if cursor.flags != CURSOR_SHOWING {
        return Ok(());
    }
    let icon = HICON(cursor.hCursor.0);
    let mut info = ICONINFO::default();
    unsafe { GetIconInfo(icon, &mut info) }
        .map_err(|_| "Windows could not read the cursor hotspot")?;
    let x = cursor
        .ptScreenPos
        .x
        .saturating_sub(rect.left)
        .saturating_sub(info.xHotspot as i32);
    let y = cursor
        .ptScreenPos
        .y
        .saturating_sub(rect.top)
        .saturating_sub(info.yHotspot as i32);
    // SAFETY: GetIconInfo allocates independent bitmaps and DrawIconEx borrows the system cursor.
    unsafe {
        for bitmap in [info.hbmColor, info.hbmMask] {
            if !bitmap.is_invalid() {
                let _ = DeleteObject(bitmap.into());
            }
        }
        DrawIconEx(dc, x, y, icon, 0, 0, 0, None, DI_NORMAL)
    }
    .map_err(|_| "GDI could not draw the visible mouse pointer")
}
