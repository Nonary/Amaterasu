//! Build the same backend as an independently signed Windows DLL.
#![cfg(all(windows, target_arch = "x86_64"))]
#![allow(unsafe_code)]

// SAFETY: The versioned symbol returns the immutable v1 API for the DLL lifetime.
#[unsafe(no_mangle)]
pub extern "C" fn amaterasu_windows_capture_v1() -> *const std::ffi::c_void {
    vibeshine_windows_capture::provider_api()
}
