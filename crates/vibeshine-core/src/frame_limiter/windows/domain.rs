#![allow(unsafe_code)]
//! Cooperating Amaterasu processes share one RTSS and NVIDIA mutation domain.
use super::Error;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::{
    Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
};

pub(super) struct Domain(OwnedHandle);

impl Domain {
    pub(super) fn try_acquire() -> Result<Self, Error> {
        let name: Vec<_> = "Global\\Vibeshine.FrameLimiter"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        // SAFETY: the name is terminated, and null attributes select default permissions.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(Error::Unavailable(
                "The Windows frame limiter reservation is unavailable",
            ));
        }
        // SAFETY: CreateMutexW transferred this handle even if the mutex already existed.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        // SAFETY: the handle is live and a zero deadline does not block this attempt.
        match unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self(handle)),
            WAIT_TIMEOUT => Err(Error::Unavailable(
                "Another Amaterasu process owns the Windows frame limiter settings",
            )),
            _ => Err(Error::Unavailable(
                "The Windows frame limiter reservation could not be verified",
            )),
        }
    }
}

impl Drop for Domain {
    fn drop(&mut self) {
        // SAFETY: this guard is created, used and retired by the same native worker.
        unsafe { ReleaseMutex(self.0.as_raw_handle()) };
    }
}
