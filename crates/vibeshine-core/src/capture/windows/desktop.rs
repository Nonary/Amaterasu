//! Read only this session's input desktop. Respect the existing token and
//! window station. A denial is a transition signal, never a grant.
use super::{CaptureError, CaptureResult, Logger};
use std::{
    cell::Cell,
    ptr::null_mut,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ACCESS_DENIED, GetLastError},
    Security::{IsWellKnownSid, WinLocalSystemSid},
    System::{StationsAndDesktops::*, Threading::GetCurrentThreadId},
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::{
            EVENT_SYSTEM_DESKTOPSWITCH, MSG, PM_NOREMOVE, PeekMessageW, SPI_GETSCREENSAVERRUNNING,
            SystemParametersInfoW, WINEVENT_OUTOFCONTEXT,
        },
    },
};

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Observation {
    pub switched: bool,
    pub secure: Option<bool>,
    pub saver: Option<bool>,
}

struct Input(HDESK);

impl Drop for Input {
    fn drop(&mut self) {
        // SAFETY: only handles returned by OpenInputDesktop are owned here.
        unsafe { CloseDesktop(self.0) };
    }
}

impl Input {
    fn open() -> Result<Self, u32> {
        // SAFETY: no inheritance, no change of active desktop or privileges.
        let handle = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS | DESKTOP_SWITCHDESKTOP) };
        if handle.is_null() {
            Err(unsafe { GetLastError() })
        } else {
            Ok(Self(handle))
        }
    }

    fn name(&self) -> Option<String> {
        let mut name = [0u16; 256];
        let mut used = 0;
        // SAFETY: the handle stays open and the byte count covers the buffer.
        if unsafe {
            GetUserObjectInformationW(
                self.0,
                UOI_NAME,
                name.as_mut_ptr().cast(),
                size_of_val(&name) as u32,
                &mut used,
            )
        } == 0
        {
            return None;
        }
        String::from_utf16(&name[..name.iter().position(|c| *c == 0)?]).ok()
    }

    fn secure(&self) -> Option<bool> {
        let name = self.name();
        if name
            .as_ref()
            .is_some_and(|n| n.eq_ignore_ascii_case("Winlogon") || n.eq_ignore_ascii_case("SAD"))
        {
            return Some(true);
        }
        let mut sid = [0u32; 32];
        let mut used = 0;
        // SAFETY: Windows supplies the SID in an aligned, caller-owned buffer.
        if unsafe {
            GetUserObjectInformationW(
                self.0,
                UOI_USER_SID,
                sid.as_mut_ptr().cast(),
                size_of_val(&sid) as u32,
                &mut used,
            ) != 0
                && used > 0
                && IsWellKnownSid(sid.as_mut_ptr().cast(), WinLocalSystemSid) != 0
        } {
            return Some(true);
        }
        name.map(|_| false)
    }
}

pub(crate) fn observe() -> Observation {
    let secure = match Input::open() {
        Ok(input) => input.secure(),
        Err(ERROR_ACCESS_DENIED) => Some(true),
        Err(_) => None,
    };
    let mut running = 0i32;
    // SAFETY: SPI_GETSCREENSAVERRUNNING writes a BOOL, not the enabled setting.
    let saver = (unsafe {
        SystemParametersInfoW(SPI_GETSCREENSAVERRUNNING, 0, (&raw mut running).cast(), 0)
    } != 0)
        .then_some(running != 0);
    Observation {
        secure,
        saver,
        switched: false,
    }
}

/// Scoped to the duplication worker. The original handle is borrowed.
pub(super) struct Binding {
    original: HDESK,
    _input: Input,
    logger: Logger,
}

impl Binding {
    pub(super) fn follow_input(logger: &Logger) -> CaptureResult<Option<Self>> {
        let input = Input::open().map_err(|_| {
            CaptureError::new(
                "Windows did not grant the duplication worker access to the input desktop",
            )
        })?;
        // SAFETY: only the calling capture thread changes its association.
        // Keep both handles valid until its graphics resources have retired.
        unsafe {
            let thread = GetCurrentThreadId();
            let original = GetThreadDesktop(thread);
            if original.is_null() || SetThreadDesktop(input.0) == 0 {
                return Err(CaptureError::new(
                    "The duplication worker could not follow the input desktop",
                ));
            }
            if GetThreadDesktop(thread) == original {
                return Ok(None);
            }
            Ok(Some(Self {
                original,
                _input: input,
                logger: logger.clone(),
            }))
        }
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        // SAFETY: this non-Send guard stays on the owning worker. Switch
        // away before Input closes the owned handle.
        if unsafe { SetThreadDesktop(self.original) } == 0 {
            let _ = self.logger.log_warning(
                "Could not restore the capture thread desktop",
                "Windows kept the retiring worker attached to the input desktop",
                "The worker exits and the host continues independent cleanup",
            );
        }
    }
}

// Out-of-context notifications are delivered on the registering thread.
// Each stream has its own media thread, so a rapid switch and return cannot
// consume another output's grace period.
thread_local! {
    static SWITCHED: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "system" fn switched(
    _: HWINEVENTHOOK,
    _: u32,
    _: windows_sys::Win32::Foundation::HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    SWITCHED.set(true);
}

pub(crate) struct SwitchMonitor {
    hook: HWINEVENTHOOK,
    next: Instant,
    logger: Logger,
}

impl SwitchMonitor {
    pub(crate) fn start(logger: &Logger) -> Option<Self> {
        SWITCHED.set(false);
        // SAFETY: a static callback in this process, restricted to desktop
        // transitions. No window data or foreign process memory is accessed.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_DESKTOPSWITCH,
                EVENT_SYSTEM_DESKTOPSWITCH,
                null_mut(),
                Some(switched),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.is_null() {
            let _ = logger.log_warning(
                "Windows desktop switch notifications are unavailable",
                "Windows did not register the desktop change callback",
                "Capture continues with periodic input desktop and screen saver checks",
            );
            return None;
        }
        Some(Self {
            hook,
            next: Instant::now(),
            logger: logger.clone(),
        })
    }

    pub(crate) fn changed(&mut self, now: Instant) -> bool {
        if now < self.next {
            return false;
        }
        self.next = now + Duration::from_millis(50);
        // SAFETY: pump this thread's out-of-context callbacks without
        // removing posted messages owned by any other consumer.
        unsafe { PeekMessageW(&mut MSG::default(), null_mut(), 0, 0, PM_NOREMOVE) };
        SWITCHED.replace(false)
    }
}

impl Drop for SwitchMonitor {
    fn drop(&mut self) {
        // SAFETY: this non-Send handle remains on its registration thread.
        if unsafe { UnhookWinEvent(self.hook) } == 0 {
            let _ = self.logger.log_warning(
                "Windows could not remove a desktop switch callback",
                "The notification hook did not acknowledge retirement",
                "The media thread exits and stream cleanup continues",
            );
        }
    }
}
