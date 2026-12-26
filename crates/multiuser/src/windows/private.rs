//! The owner is resolved once from trusted local configuration. There is no
//! account selector in the controller protocol or in a launch request.
use super::*;
use crate::private::{Channel, PrivatePads};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Security::{GetLengthSid, IsValidSid, LookupAccountNameW, SidTypeUser};
const INTERFACE: GUID = GUID::from_u128(0x4ae35f36_6e0c_4af4_b229_72ee332fcf48);

struct File(OwnedHandle);
impl File {
    fn exchange(&self, function: u32, request: &[u8], reply: &mut [u8]) -> Result<(), Fault> {
        let mut returned = 0;
        // Same synchronous METHOD_BUFFERED and FILE_WRITE_ACCESS as
        // private-xinput/private_pad.h. All three calls require this writer.
        let code = (0x22 << 16) | (2 << 14) | (function << 2);
        let ok = unsafe {
            DeviceIoControl(
                self.0.as_raw_handle(),
                code,
                if request.is_empty() {
                    null()
                } else {
                    request.as_ptr().cast()
                },
                request.len() as u32,
                if reply.is_empty() {
                    null_mut()
                } else {
                    reply.as_mut_ptr().cast()
                },
                reply.len() as u32,
                &mut returned,
                null_mut(),
            )
        };
        if ok == 0 || returned as usize != reply.len() {
            let error = if ok == 0 {
                unsafe { GetLastError() }
            } else {
                ERROR_BAD_LENGTH
            };
            let message = match function {
                0x880 if error == ERROR_INVALID_PARAMETER => {
                    "The driver did not accept the account record"
                }
                0x880 if error == ERROR_ACCESS_DENIED => {
                    "The driver requires an elevated stream host to bind a controller"
                }
                0x880 if error == ERROR_ALREADY_EXISTS => {
                    "This player account already owns a private controller"
                }
                0x880 => "The private driver could not reserve this player account",
                0x881 => "The private driver rejected the gamepad state",
                _ => "The private driver could not read controller feedback",
            };
            return Err(message.into());
        }
        Ok(())
    }
}
impl Channel for File {
    fn publish(&self, bytes: &[u8; 12]) -> Result<(), Fault> {
        self.exchange(0x881, bytes, &mut [])
    }
    fn motors(&self) -> Result<[u16; 2], Fault> {
        let mut bytes = [0; 4];
        self.exchange(0x882, &[], &mut bytes)?;
        Ok([
            u16::from_le_bytes([bytes[0], bytes[1]]),
            u16::from_le_bytes([bytes[2], bytes[3]]),
        ])
    }
}

pub(crate) fn account(name: &str) -> Result<[u8; 72], &'static str> {
    if name.is_empty() || name.trim() != name || name.contains(['\\', '/', '@', '\0']) {
        return Err("Expected one local Windows account name");
    }
    let computer =
        std::env::var("COMPUTERNAME").map_err(|_| "The local computer name is unavailable")?;
    let local: Vec<_> = format!(r"{computer}\{name}")
        .encode_utf16()
        .chain([0])
        .collect();
    let mut sid = [0u32; 17];
    let mut domain = [0u16; 256];
    let (mut len, mut count, mut kind) = (68, 256, 0);
    // Both lengths describe the actual buffers. Windows returns a binary SID.
    let ok = unsafe {
        LookupAccountNameW(
            null(),
            local.as_ptr(),
            sid.as_mut_ptr().cast(),
            &mut len,
            domain.as_mut_ptr(),
            &mut count,
            &mut kind,
        )
    };
    if ok == 0 || kind != SidTypeUser || unsafe { IsValidSid(sid.as_mut_ptr().cast()) } == 0 {
        return Err("The selected local Windows player account is unavailable");
    }
    // LookupAccountName can leave the buffer capacity in its size output.
    // Serialize only the verified SID length required by the driver ABI.
    let len = unsafe { GetLengthSid(sid.as_mut_ptr().cast()) };
    if !(8..=68).contains(&len) {
        return Err("Windows returned an invalid player identity");
    }
    let mut bytes = [0; 72];
    for (chunk, value) in bytes
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(std::iter::once(len).chain(sid))
    {
        chunk.copy_from_slice(&value.to_le_bytes());
    }
    Ok(bytes)
}

pub fn private_readiness() -> &'static str {
    if open().is_ok() {
        "Tsuki Private Gamepad is available for compatible XInput packages"
    } else {
        "Tsuki Private Gamepad is unavailable. Private controllers will stay disconnected"
    }
}

fn open() -> Result<File, Fault> {
    let driver = Driver::open_interface(
        &INTERFACE,
        SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION | SECURITY_CONTEXT_TRACKING,
    )?;
    // SAFETY: take sole ownership of this valid synchronous file. The old
    // wrapper has no destructor after the transfer.
    let handle = std::mem::ManuallyDrop::new(driver.file);
    Ok(File(unsafe { OwnedHandle::from_raw_handle(handle.0) }))
}

pub fn private_pads(name: &str) -> Result<PrivatePads, &'static str> {
    let user = account(name)?;
    Ok(pads_for(move || Ok(user)))
}

pub(crate) fn pads_for(
    identity: impl Fn() -> Result<[u8; 72], Fault> + Send + Sync + 'static,
) -> PrivatePads {
    PrivatePads::new(move || {
        let user = identity()?;
        let file = open()?;
        file.exchange(0x880, &user, &mut [])?;
        Ok(Box::new(file))
    })
}
