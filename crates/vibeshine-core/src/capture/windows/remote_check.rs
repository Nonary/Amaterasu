//! Operator-initiated test for a single, idle RDS desktop. Exercise the
//! normal lease, presentation and SDK capture paths. Never persist a frame.
use super::*;
use std::time::{Duration, Instant};
use vibeshine::stream_layers::{CaptureLayer, VideoLayer};
use vibeshine_display_engine::{Mode, windows::virtual_display as display};
use vibeshine_sdk::{
    encoder::{NativeFormat, PixelFormat},
    stream::VideoProvider,
};

struct Inspect;
impl VideoProvider<EncoderFrame> for Inspect {
    type Output = (FrameKind, (u32, u32));
    fn encode(
        &mut self,
        frame: EncoderFrame,
        decision: &mut Decision,
    ) -> ProviderResult<Option<Self::Output>> {
        frame.validate()?;
        Ok(decision.fulfill(Some((frame.kind(), frame.dimensions()))))
    }
}

fn probe(session: &display::Session, logger: &Logger) -> Result<&'static str, crate::Error> {
    let output = CaptureOutput::select(Some(session.device_name()), logger)?;
    if session.ownership() != display::Ownership::Remote
        || !session.hdr_enabled()
        || !output
            .monitor_interface()
            .is_some_and(|v| v.eq_ignore_ascii_case(session.monitor_interface()))
        || output.hdr_state()?.is_none()
        || session.used_refresh_fallback()
    {
        return Err("The requested remote display, refresh or active HDR was not confirmed".into());
    }
    let video = VideoLayer::start(|| Ok(Inspect))?;
    for route in CaptureRoute::candidates(false, true)
        .into_iter()
        .filter(|r| r.hdr())
    {
        let target = output.clone();
        let Ok(capture) = CaptureLayer::start_with_context_mapped_bounded(
            logger.clone(),
            Some(Duration::from_secs(2)),
            move |ctx| WindowsCapture::open_pinned(route, &target, &ctx),
            &video,
            std::convert::identity,
        ) else {
            continue;
        };
        let end = Instant::now() + Duration::from_secs(2);
        while session.is_live() && Instant::now() < end {
            match capture
                .request_frame()
                .and_then(|r| r.wait_timeout(end.saturating_duration_since(Instant::now())))
            {
                Ok(Some((
                    FrameKind::Native(NativeFormat::D3d11Texture(PixelFormat::Rgba16Float)),
                    size,
                ))) if size == (session.mode().width, session.mode().height)
                    && session.is_live()
                    && output.hdr_state()?.is_some() =>
                {
                    return Ok(route.name());
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                _ => break,
            }
        }
    }
    Err("Neither Windows HDR provider delivered a verified FP16 frame".into())
}

pub fn check_remote_hdr(width: u32, height: u32, refresh_millihz: u32) -> Result<(), crate::Error> {
    let baseline = display::remote_snapshot()?;
    let logger = Logger::stderr("remote-hdr-check");
    let mut session = baseline.prepare_hdr(
        Mode {
            width,
            height,
            refresh_millihz,
        },
        logger.clone(),
    )?;
    let result = probe(&session, &logger);
    session.retire();
    let end = Instant::now() + Duration::from_secs(4);
    while display::remote_snapshot().as_ref().ok() != Some(&baseline) {
        if Instant::now() >= end {
            eprintln!("The original remote display state could not be confirmed after cleanup.");
            result?;
            return Err("Remote display restoration was not confirmed".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    println!(
        "{} delivered {width}x{height} in HDR at the requested refresh. Original display settings verified.",
        result?
    );
    Ok(())
}

/// Query this process's own desktop. A disconnected interactive session also
/// differs from the console, so checking the console ID alone is insufficient.
fn active_rdp() -> bool {
    use windows_sys::Win32::System::RemoteDesktop::*;
    fn query(class: WTS_INFO_CLASS, len: usize) -> Option<u32> {
        let (mut data, mut bytes) = (std::ptr::null_mut(), 0);
        // SAFETY: both queries return a fixed-size scalar for our own session.
        // Copy exactly the documented size, then release the WTS allocation.
        unsafe {
            if WTSQuerySessionInformationW(
                WTS_CURRENT_SERVER_HANDLE,
                WTS_CURRENT_SESSION,
                class,
                &mut data,
                &mut bytes,
            ) == 0
                || data.is_null()
            {
                return None;
            }
            let result = match bytes as usize {
                2 if len == 2 => Some(u32::from(data.read_unaligned())),
                4 if len == 4 => Some(data.cast::<u32>().read_unaligned()),
                _ => None,
            };
            WTSFreeMemory(data.cast());
            result
        }
    }
    display::in_remote_session() == Ok(true)
        && query(WTSConnectState, 4) == Some(WTSActive as u32)
        && query(WTSClientProtocolType, 2) == Some(WTS_PROTOCOL_TYPE_RDP)
}

fn remote_output(size: (u32, u32), logger: &Logger) -> Result<CaptureOutput, crate::Error> {
    if !active_rdp() {
        return Err("An active non-console RDP desktop is required".into());
    }
    let _dpi = DpiScope::enter(logger)?;
    let monitor = gdi::sole_monitor()?.output();
    if (monitor.width, monitor.height) != size || monitor.devices.len() > 1 {
        return Err("The remote output does not match the requested single display".into());
    }
    Ok(monitor)
}

/// Test only the current session's ordinary SDR output. Never change its
/// topology, open a console source or publish frame data to the caller.
pub fn check_remote_seat(width: u32, height: u32) -> Result<(), crate::Error> {
    crate::drivers::wait_for_remote_audio()?;
    let (route, output) = prepare_remote_output(width, height)?;
    if !crate::drivers::remote_audio_ready() {
        return Err("No session-owned audio device is available".into());
    }
    if (output.width, output.height) != (width, height) {
        return Err("The desktop is not presenting the requested mode".into());
    }
    println!(
        "{route} delivered a validated {width}x{height} SDR frame on one active RDP monitor with session-owned audio."
    );
    Ok(())
}

pub(crate) fn verify_remote_output(
    output: &CaptureOutput,
    logger: &Logger,
) -> Result<(), crate::Error> {
    // GDI reports name, size and devices. A prepared HDR output also
    // pins a DXGI adapter, which must be checked against DXGI itself.
    let current = remote_output((output.width, output.height), logger)?;
    if current.name != output.name || current.devices != output.devices {
        return Err("The isolated display changed".into());
    }
    if output.adapter.is_some() {
        output.native_adapter()?;
    }
    Ok(())
}

pub(crate) fn prepare_remote_output(
    width: u32,
    height: u32,
) -> Result<(&'static str, CaptureOutput), crate::Error> {
    let size = (width, height);
    let logger = Logger::stderr("remote-seat-check");
    // An RDS IDD starts at its own default mode. The display engine
    // applies the negotiated size after PLAY, using this same monitor.
    let size = if display::remote_snapshot().is_ok() {
        let _dpi = DpiScope::enter(&logger)?;
        let current = gdi::sole_monitor()?.output();
        (current.width, current.height)
    } else {
        size
    };
    let output = remote_output(size, &logger)?;
    let video = VideoLayer::start(|| Ok(Inspect))?;
    // WTSActive can precede the interactive shell. Retry only on the same
    // monitor while the login desktop finishes transitioning.
    let deadline = Instant::now() + Duration::from_secs(18);
    while Instant::now() < deadline {
        for route in CaptureRoute::candidates(false, false) {
            if remote_output(size, &logger)? != output {
                return Err("The remote desktop changed before capture".into());
            }
            let target = output.clone();
            let Ok(capture) = CaptureLayer::start_with_context_mapped_bounded(
                logger.clone(),
                Some(Duration::from_secs(2)),
                move |ctx| WindowsCapture::open_pinned(route, &target, &ctx),
                &video,
                std::convert::identity,
            ) else {
                continue;
            };
            let end = Instant::now() + Duration::from_secs(2);
            while Instant::now() < end {
                match capture
                    .request_frame()
                    .and_then(|r| r.wait_timeout(end.saturating_duration_since(Instant::now())))
                {
                    Ok(Some((_, actual))) if actual == size => {
                        if remote_output(size, &logger)? != output {
                            return Err("Remote display ownership changed during capture".into());
                        }
                        return Ok((route.name(), output));
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                    _ => break,
                }
            }
            let _ = logger.log_warning(
                "Remote desktop frame check failed",
                route.name(),
                "Only other capture providers on this same monitor remain eligible",
            );
        }
        std::thread::sleep(Duration::from_millis(450));
    }
    Err("No capture route delivered a valid full-size remote desktop frame".into())
}
