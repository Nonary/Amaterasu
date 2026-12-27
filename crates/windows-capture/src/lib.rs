//! Signed and bundled Windows capture providers. Keep the frame ABI testable
//! on every host, including builders with no Windows SDK or capture device.
#![allow(unsafe_code)]

#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "platform.rs"]
mod platform;
#[cfg(any(test, all(windows, target_arch = "x86_64")))]
mod wire;
#[cfg(all(windows, target_arch = "x86_64"))]
pub use platform::*;
