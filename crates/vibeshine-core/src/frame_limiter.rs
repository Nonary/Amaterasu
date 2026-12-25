//! Built-in frame limiter adapters.
use vibeshine_sdk::frame_limiter::FrameRate;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::*;

#[cfg(any(all(windows, target_pointer_width = "64"), test))]
pub mod windows;

#[cfg(all(windows, target_pointer_width = "64"))]
pub(crate) use windows::{Backend, WindowsPolicy as Policy};

pub(crate) fn is_application_option(key: &str) -> bool {
    matches!(
        key,
        "frame_limiter_enable"
            | "frame_limiter_provider"
            | "frame_limiter_fps_limit"
            | "frame_limiter_disable_vsync"
            | "frame_limiter_auto_virtual_framegen"
    )
}

pub(crate) fn rate(fps: f64) -> Option<FrameRate> {
    if !(0.0..=1000.0).contains(&fps) {
        return None;
    }
    FrameRate::from_millihertz((fps * 1000.0).round() as u32)
}
