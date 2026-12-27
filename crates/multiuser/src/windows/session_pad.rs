//! Private XInput for independently signed-in desktops. Local kernel names
//! belong to the current WTS namespace. The same account can be running
//! applications on the console and on another desktop at the same time.
pub(crate) mod native;
use super::{Fault, private::account};
use crate::{PrivatePads, private::Channel};
use std::{
    os::windows::io::{FromRawHandle, OwnedHandle},
    ptr::null_mut,
    sync::atomic::{AtomicU32, Ordering::SeqCst},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError, INVALID_HANDLE_VALUE, LocalFree},
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        SECURITY_ATTRIBUTES,
    },
    System::{Memory::*, RemoteDesktop::ProcessIdToSessionId, Threading::GetCurrentProcess},
};

const UNAVAILABLE: &str = "The session-local gamepad channel is unavailable";
const IDENTITY: &str = "The current Windows gamepad owner could not be verified";
const MAGIC: u32 = 0x50414d41;
const WORDS: usize = 8;

// Only trusted, locally resolved SIDs reach this helper. Render a bounded
// copy so an arbitrary client label can never enter the security descriptor.
pub(crate) fn sid_text(raw: &[u8; 72]) -> Result<String, Fault> {
    let len = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    let count = raw[5] as usize;
    if raw[4] != 1 || !(1..=15).contains(&count) || len != 8 + count * 4 {
        return Err(IDENTITY.into());
    }
    let mut authority = [0; 8];
    authority[2..].copy_from_slice(&raw[6..12]);
    let mut s = format!("S-1-{}", u64::from_be_bytes(authority));
    for part in raw[12..12 + count * 4].chunks_exact(4) {
        s.push_str(&format!(
            "-{}",
            u32::from_le_bytes(part.try_into().unwrap())
        ));
    }
    Ok(s)
}
struct Page {
    _handle: OwnedHandle,
    base: usize,
}
impl Page {
    fn create(name: &str, readers: &[String], feedback: bool) -> Result<Self, Fault> {
        let rights = if feedback { "0x6" } else { "0x4" };
        let mut acl = String::from("D:P(A;;GA;;;SY)");
        for sid in readers {
            acl.push_str(&format!("(A;;{rights};;;{sid})"));
        }
        if feedback {
            acl.push_str("S:(ML;;NW;;;ME)");
        }
        let acl: Vec<_> = acl.encode_utf16().chain([0]).collect();
        let name: Vec<_> = name.encode_utf16().chain([0]).collect();
        // SAFETY: both strings are terminated, the descriptor outlives
        // creation and each successful view has exactly one unmap owner.
        unsafe {
            let mut security = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                ..Default::default()
            };
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                acl.as_ptr(),
                SDDL_REVISION_1,
                &mut security.lpSecurityDescriptor,
                null_mut(),
            ) == 0
            {
                return Err(UNAVAILABLE.into());
            }
            let raw = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                &security,
                PAGE_READWRITE,
                0,
                (WORDS * 4) as u32,
                name.as_ptr(),
            );
            let error = GetLastError();
            LocalFree(security.lpSecurityDescriptor);
            if raw.is_null() {
                return Err(UNAVAILABLE.into());
            }
            let handle = OwnedHandle::from_raw_handle(raw);
            if error == ERROR_ALREADY_EXISTS {
                return Err("Another publisher still owns this Windows desktop's gamepad".into());
            }
            let view = MapViewOfFile(raw, FILE_MAP_WRITE | FILE_MAP_READ, 0, 0, WORDS * 4);
            if view.Value.is_null() {
                return Err(UNAVAILABLE.into());
            }
            Ok(Self {
                _handle: handle,
                base: view.Value as usize,
            })
        }
    }
    fn word(&self, i: usize) -> &AtomicU32 {
        assert!(i < WORDS);
        // SAFETY: Win32 zero-filled, page-aligned mapping. Every access
        // on both sides of this ABI is an aligned atomic DWORD.
        unsafe { &*(self.base as *const AtomicU32).add(i) }
    }
}
impl Drop for Page {
    fn drop(&mut self) {
        // SAFETY: no borrow can outlive the owning page.
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.base as _,
            });
        }
    }
}
struct Pad {
    input: Page,
    feedback: Page,
}
impl Pad {
    fn create(app: Option<[u8; 72]>) -> Result<Self, Fault> {
        let mut session = 0;
        let name = std::env::var("USERNAME").map_err(|_| IDENTITY)?;
        let user = account(&name)?;
        // SAFETY: inspect this process only. A name in an environment
        // variable cannot by itself select another Windows user's SID.
        unsafe {
            if ProcessIdToSessionId(std::process::id(), &mut session) == 0
                || matches!(session, 0 | u32::MAX)
                || !crate::pacing::matches_player(GetCurrentProcess(), &user)
            {
                return Err(IDENTITY.into());
            }
        }
        if crate::seat_capability().is_none() {
            return Err(IDENTITY.into());
        }
        let mut readers = vec![sid_text(&user)?];
        if let Some(app) = app
            && app != user
        {
            readers.push(sid_text(&app)?);
        }
        let pad = Self {
            input: Page::create(r"Local\Amaterasu.XInput.1.State", &readers, false)?,
            feedback: Page::create(r"Local\Amaterasu.XInput.1.Motors", &readers, true)?,
        };
        pad.input.word(1).store(session, SeqCst);
        pad.publish(&[0; 12])?;
        pad.input.word(0).store(MAGIC, SeqCst);
        Ok(pad)
    }
}
impl Channel for Pad {
    fn publish(&self, report: &[u8; 12]) -> Result<(), Fault> {
        // There is one producer per binding. An odd sequence is unstable.
        let _ = self.input.word(2).fetch_add(1, SeqCst);
        for (i, field) in report.chunks_exact(4).enumerate() {
            self.input
                .word(3 + i)
                .store(u32::from_le_bytes(field.try_into().unwrap()), SeqCst);
        }
        let _ = self.input.word(2).fetch_add(1, SeqCst);
        Ok(())
    }
    fn motors(&self) -> Result<[u16; 2], Fault> {
        let both = self.feedback.word(0).load(SeqCst);
        Ok([both as u16, (both >> 16) as u16])
    }
    fn reset(&self) -> Result<(), Fault> {
        self.feedback.word(0).store(0, SeqCst);
        self.publish(&[0; 12])
    }
}
impl Drop for Pad {
    fn drop(&mut self) {
        self.input.word(0).store(0, SeqCst);
        self.feedback.word(0).store(0, SeqCst);
    }
}
pub fn session_pads() -> PrivatePads {
    session_pads_for(|| None)
}
pub(crate) fn session_pads_for(
    app: impl Fn() -> Option<[u8; 72]> + Send + Sync + 'static,
) -> PrivatePads {
    PrivatePads::new(move || Ok(Box::new(Pad::create(app())?)))
}
