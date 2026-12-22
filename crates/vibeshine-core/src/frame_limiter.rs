//! Built-in frame limiter adapters.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::*;

#[cfg(any(all(windows, target_pointer_width = "64"), test))]
pub mod windows;

#[cfg(all(windows, target_pointer_width = "64"))]
pub(crate) use windows::{Backend, WindowsPolicy as Policy, is_application_option, rate};
