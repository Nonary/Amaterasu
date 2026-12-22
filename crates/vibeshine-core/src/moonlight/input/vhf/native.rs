//! The installed gamepad driver's device interface is the only native
//! endpoint. Keep its file handle on the SDK input worker for this stream.
#![allow(unsafe_code)]
use super::protocol::{Driver, Port};
use std::io;
use windows::{
    Win32::{
        Devices::DeviceAndDriverInstallation::{
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
            CM_Get_Device_Interface_ListW, CR_BUFFER_SMALL, CR_SUCCESS,
        },
        Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE},
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
            SECURITY_CONTEXT_TRACKING, SECURITY_IMPERSONATION, SECURITY_SQOS_PRESENT,
        },
        System::IO::DeviceIoControl,
    },
    core::{GUID, PCWSTR},
};

const INTERFACE: GUID = GUID::from_u128(0x27debbf5_1d1e_4e9c_906d_d104b1418b2b);
struct Device(HANDLE);

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: This is the unique file handle returned by CreateFileW.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

impl Port for Device {
    fn exchange(&self, function: u32, request: &[u8], reply: &mut [u8]) -> io::Result<usize> {
        // FILE_DEVICE_UNKNOWN, both read and write access, METHOD_BUFFERED.
        let code = (0x22 << 16) | (3 << 14) | (function << 2);
        let mut returned = 0;
        // SAFETY: The buffers and count live through the synchronous call.
        unsafe {
            DeviceIoControl(
                self.0,
                code,
                Some(request.as_ptr().cast()),
                request.len() as u32,
                (!reply.is_empty()).then_some(reply.as_mut_ptr().cast()),
                reply.len() as u32,
                Some(&mut returned),
                None,
            )
        }
        .map_err(|error| super::protocol::driver_error(error.code().0 & 0xffff))?;
        Ok(returned as usize)
    }
}

pub(super) fn connect() -> io::Result<Driver> {
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    let mut failure = io::ErrorKind::NotFound.into();
    for _ in 0..2 {
        let mut count = 0;
        // SAFETY: the size is in UTF-16 elements. A null device ID asks
        // Configuration Manager for present interfaces of this class only.
        let result = unsafe {
            CM_Get_Device_Interface_List_SizeW(&mut count, &INTERFACE, PCWSTR::null(), flags)
        };
        if result != CR_SUCCESS || count > 65536 {
            return Err(io::ErrorKind::Other.into());
        }
        if count < 2 {
            return Err(io::ErrorKind::NotFound.into());
        }
        let mut list = vec![0; count as usize];
        // SAFETY: the API receives the exact capacity via the mutable slice.
        let result =
            unsafe { CM_Get_Device_Interface_ListW(&INTERFACE, PCWSTR::null(), &mut list, flags) };
        if result == CR_BUFFER_SMALL {
            failure = io::ErrorKind::WouldBlock.into();
            continue;
        }
        if result != CR_SUCCESS {
            return Err(io::ErrorKind::Other.into());
        }
        for path in list.split_inclusive(|c| *c == 0) {
            if path.len() < 2 || path.last() != Some(&0) {
                break;
            }
            // Other sessions and read-only discovery need independent files.
            // The driver checks controller ownership against the creating file.
            // SAFETY: Use only a terminated interface from Configuration Manager.
            let handle = unsafe {
                CreateFileW(
                    PCWSTR(path.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL
                        | SECURITY_SQOS_PRESENT
                        | SECURITY_IMPERSONATION
                        | SECURITY_CONTEXT_TRACKING,
                    None,
                )
            };
            match handle
                .map_err(|error| super::protocol::driver_error(error.code().0 & 0xffff))
                .and_then(|handle| Driver::query(Box::new(Device(handle))))
            {
                Ok(driver) => return Ok(driver),
                Err(error) => failure = error,
            }
        }
        break;
    }
    Err(failure)
}
