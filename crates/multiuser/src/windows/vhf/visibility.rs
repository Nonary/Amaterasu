//! Windows can retain a controller in a process that saw its arrival before
//! PnP finished applying the session property. Have each already-live VHF
//! worker compare its own XInput slots on either side of a neutral arrival.
//! Only the acknowledgement crosses desktops. No input data is shared.
use super::*;
use std::cell::Cell;
use windows_sys::Win32::{
    System::Threading::{
        CreateMutexW, EVENT_MODIFY_STATE, OpenEventW, ReleaseMutex, ResetEvent,
        SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForSingleObject,
    },
    UI::Input::XboxController::{XINPUT_CAPABILITIES, XInputGetCapabilities},
};

fn visible() -> Option<u8> {
    let mut mask = 0;
    for slot in 0..4 {
        let mut caps = XINPUT_CAPABILITIES::default();
        // SAFETY: XInput writes one stack-local capabilities record.
        match unsafe { XInputGetCapabilities(slot, 0, &mut caps) } {
            ERROR_SUCCESS => mask |= 1 << slot,
            ERROR_DEVICE_NOT_CONNECTED => (),
            _ => return None,
        }
    }
    Some(mask)
}

struct Lock(Handle);
impl Lock {
    fn acquire() -> Result<Self, Fault> {
        let key = wide("Global\\Vibeshine.Multiuser.Vhf.Start");
        // SAFETY: one named mutex serializes neutral arrivals across hosts.
        // Only the attachment helper ever waits or releases it.
        unsafe {
            let mutex = CreateMutexW(null(), 0, key.as_ptr());
            if !mutex.is_null() {
                let handle = Handle(mutex);
                if matches!(
                    WaitForSingleObject(mutex, 2000),
                    WAIT_OBJECT_0 | WAIT_ABANDONED
                ) {
                    return Ok(Self(handle));
                }
            }
        }
        Err("The VHF controller startup lock is unavailable".into())
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // SAFETY: the acquiring thread owns the mutex and this unique guard.
        unsafe {
            ReleaseMutex(self.0.0);
        }
    }
}

pub(super) struct Observer {
    before: Handle,
    after: Handle,
    ok: Handle,
    baseline: Cell<Option<u8>>,
}

impl Observer {
    fn events(id: u8, create: bool) -> Result<Self, Fault> {
        let event = |role: &str| -> Result<Handle, Fault> {
            let key = wide(&format!("Global\\Vibeshine.Multiuser.Vhf.{id}.{role}"));
            // SAFETY: only fixed, terminated event names derived from a
            // driver ID. All handles are non-inheritable and privately owned.
            unsafe {
                let h = if create {
                    SetLastError(0);
                    let handle = CreateEventW(null(), 0, 0, key.as_ptr());
                    if !handle.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
                        CloseHandle(handle);
                        return Err("Another VHF observer still owns this driver ID".into());
                    }
                    handle
                } else {
                    OpenEventW(
                        EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE,
                        0,
                        key.as_ptr(),
                    )
                };
                if h.is_null() {
                    return Err("Windows could not open the VHF visibility check".into());
                }
                Ok(Handle(h))
            }
        };
        Ok(Self {
            before: event("before")?,
            after: event("after")?,
            ok: event("ok")?,
            baseline: Cell::new(None),
        })
    }

    fn ask(&self, event: &Handle) -> Result<(), Fault> {
        // SAFETY: an arrival holds the startup lock across both requests.
        // Discard any stale acknowledgement and bound the helper's wait.
        if unsafe {
            ResetEvent(self.ok.0) != 0
                && SetEvent(event.0) != 0
                && WaitForSingleObject(self.ok.0, 350) == WAIT_OBJECT_0
        } {
            Ok(())
        } else {
            Err("Another desktop could not confirm an unchanged XInput controller list".into())
        }
    }

    pub(super) fn respond(&self) {
        self.respond_with(visible);
    }

    fn respond_with(&self, slots: impl Fn() -> Option<u8>) {
        // SAFETY: these live auto-reset events belong to this helper.
        // A missed reply leaves the arriving controller neutral.
        unsafe {
            if WaitForSingleObject(self.before.0, 0) == WAIT_OBJECT_0 {
                self.baseline.set(slots());
                if self.baseline.get().is_some() {
                    SetEvent(self.ok.0);
                }
            }
            if WaitForSingleObject(self.after.0, 0) == WAIT_OBJECT_0
                && let Some(before) = self.baseline.take()
                && slots() == Some(before)
            {
                SetEvent(self.ok.0);
            }
        }
    }
}

pub(super) struct Arrival {
    others: Vec<Observer>,
    expected: u8,
    _lock: Lock,
}

impl Arrival {
    pub(super) fn start(root: u32, id: u8, session: u32) -> Result<(Self, Observer), Fault> {
        let lock = Lock::acquire()?;
        let observer = Observer::events(id, true)?;
        let mut others = Vec::new();
        let mut owned = 0;
        for node in children(root)? {
            let instance = name(node)?;
            if !instance.starts_with(XBOX) {
                continue;
            }
            let Some((_, suffix)) = instance.rsplit_once("&VIBESHINEGAMEPAD") else {
                continue;
            };
            let peer = suffix
                .parse::<u8>()
                .map_err(|_| "The VHF peer has an invalid ID")?;
            let owner = property(node, &DEVPKEY_Device_SessionId)?
                .ok_or("Another VHF controller has no confirmed session assignment")?;
            if owner == session {
                owned += 1;
            } else {
                let other = Observer::events(peer, false)?;
                other.ask(&other.before)?;
                others.push(other);
            }
        }
        let before = visible().ok_or("Windows could not verify the initial XInput slots")?;
        let expected = crate::vhf::expected_slots(before, owned)?;
        Ok((
            Self {
                others,
                expected,
                _lock: lock,
            },
            observer,
        ))
    }

    pub(super) fn confirm(&self) -> Result<(), Fault> {
        if visible() != Some(self.expected) {
            return Err(
                "Windows placed the new controller outside the expected XInput slot".into(),
            );
        }
        for other in &self.others {
            other.ask(&other.after)?;
        }
        Ok(())
    }
}

#[test]
fn peer_acknowledges_only_one_unchanged_observation() {
    // An unused ID outside the v2 driver range. Exercise the real kernel
    // events with injected visibility masks, without touching a controller.
    let host = Observer::events(255, true).unwrap();
    let guest = Observer::events(255, false).unwrap();
    let ask = |request: &Handle, slots| {
        // SAFETY: both test endpoints live until all waits complete.
        unsafe {
            assert_ne!(SetEvent(request.0), 0);
            host.respond_with(|| slots);
            WaitForSingleObject(guest.ok.0, 0) == WAIT_OBJECT_0
        }
    };
    assert!(!ask(&guest.after, Some(1)));
    assert!(ask(&guest.before, Some(1)));
    assert!(!ask(&guest.after, Some(3)));
    assert!(!ask(&guest.after, Some(1)));
    assert!(!ask(&guest.before, None));
    assert!(ask(&guest.before, Some(1)));
    assert!(ask(&guest.after, Some(1)));
    assert!(!ask(&guest.after, Some(1)));
}
