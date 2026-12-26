//! Session-local, per-process pacing mailbox shared by the host and the
//! opt-in ReShade add-on. Only fixed-size atomic counters cross this boundary.
#![allow(unsafe_code)]
use std::{
    os::windows::io::{FromRawHandle, OwnedHandle},
    ptr::null_mut,
    sync::atomic::{AtomicU64, Ordering},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, FILETIME, GetLastError, HANDLE, INVALID_HANDLE_VALUE},
    System::{
        Memory::{
            CreateFileMappingW, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
            OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
        },
        SystemInformation::GetTickCount64,
        Threading::GetProcessTimes,
    },
};

pub(super) fn creation(process: HANDLE) -> Option<u64> {
    let mut times = [FILETIME::default(); 4];
    let [born, exit, kernel, user] = &mut times;
    // SAFETY: caller holds the process handle and supplies four live FILETIMEs.
    (unsafe { GetProcessTimes(process, born, exit, kernel, user) } != 0)
        .then(|| (u64::from(born.dwHighDateTime) << 32) | u64::from(born.dwLowDateTime))
}

#[repr(C, align(8))]
pub(super) struct Page {
    pub frames: AtomicU64,
    command: AtomicU64,
}

impl Page {
    // Pack expiry and frame period into a single publication. An abandoned
    // host or a blocked sampler cannot leave a persistent limit in a game.
    pub fn publish(&self, fps: f64) {
        // SAFETY: monotonic system uptime has no pointer arguments.
        let now = unsafe { GetTickCount64() };
        let micros = (1_000_000. / fps).round() as u64;
        self.command
            .store(((now + 600) << 20) | micros, Ordering::Release);
    }

    pub fn clear(&self) {
        self.command.store(0, Ordering::Release);
    }

    #[allow(dead_code)] // Read by the separately built game add-on.
    pub fn period(&self) -> Option<std::time::Duration> {
        let command = self.command.load(Ordering::Acquire);
        let micros = command & 0xfffff;
        // SAFETY: as in publish. Bound every value read from another process.
        let remaining = (command >> 20).checked_sub(unsafe { GetTickCount64() })?;
        ((1..=600).contains(&remaining) && (1000..=100_000).contains(&micros))
            .then(|| std::time::Duration::from_micros(micros))
    }
}

// Profile mailboxes have their own namespace. A direct launch uses zero.
// A brokered game records the PID of the local pipe client. The host must
// still verify that client against its own live application job.
#[repr(C)]
struct ProfilePage {
    page: Page,
    launcher: std::sync::atomic::AtomicU32,
}

pub(super) struct Channel {
    profile: bool,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    _owner: OwnedHandle,
}
// SAFETY: the view is owned until Drop. All shared data uses aligned atomics.
unsafe impl Send for Channel {}

impl Channel {
    pub fn open(pid: u32, born: u64, create: bool) -> Option<Self> {
        Self::map(pid, born, create, false)
    }

    pub fn profile(pid: u32, born: u64, launcher: Option<u32>) -> Option<Self> {
        let channel = Self::map(pid, born, launcher.is_some(), true)?;
        if let Some(pid) = launcher {
            channel.launcher()?.store(pid, Ordering::Release);
        }
        Some(channel)
    }

    fn launcher(&self) -> Option<&std::sync::atomic::AtomicU32> {
        // SAFETY: only the larger, separately named mapping has this field.
        self.profile
            .then(|| unsafe { &(*self.view.Value.cast::<ProfilePage>()).launcher })
    }

    pub fn launcher_pid(&self) -> Option<u32> {
        Some(self.launcher()?.load(Ordering::Acquire))
    }

    fn map(pid: u32, born: u64, create: bool, profile: bool) -> Option<Self> {
        let (version, bytes) = if profile {
            ("profile.v1", size_of::<ProfilePage>())
        } else {
            ("v1", size_of::<Page>())
        };
        let name: Vec<u16> = format!("Local\\Amaterasu.Pacing.{version}.{pid}.{born}\0")
            .encode_utf16()
            .collect();
        // SAFETY: name is terminated and live for both calls. Only the game
        // creates a zeroed page. A pre-existing name is never adopted by it.
        let handle = unsafe {
            if create {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    null_mut(),
                    PAGE_READWRITE,
                    0,
                    bytes as u32,
                    name.as_ptr(),
                )
            } else {
                OpenFileMappingW(FILE_MAP_WRITE, 0, name.as_ptr())
            }
        };
        if handle.is_null() {
            return None;
        }
        // SAFETY: successful calls transfer one owned handle. Keep the handle to retain
        // the local name as well as the view for the entire registration.
        unsafe {
            let owner = OwnedHandle::from_raw_handle(handle);
            if create && GetLastError() == ERROR_ALREADY_EXISTS {
                return None;
            }
            let view = MapViewOfFile(handle, FILE_MAP_WRITE, 0, 0, bytes);
            if view.Value.is_null() {
                return None;
            }
            Some(Self {
                view,
                profile,
                _owner: owner,
            })
        }
    }

    pub fn page(&self) -> &Page {
        // SAFETY: MapViewOfFile guarantees aligned storage of at least Page
        // bytes. Both processes use only atomics valid for all bit patterns.
        unsafe { &*self.view.Value.cast::<Page>() }
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        // SAFETY: this object owns exactly one successful mapping.
        unsafe {
            UnmapViewOfFile(self.view);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_and_desktop_commands_never_share_a_page() {
        let pid = std::process::id();
        let remote = Channel::open(pid, 44, true).unwrap();
        let game = Channel::profile(pid, 44, Some(123)).unwrap();
        let link = Channel::profile(pid, 44, None).unwrap();
        assert_eq!(link.launcher_pid(), Some(123));
        assert!(Channel::profile(pid, 44, Some(0)).is_none());
        link.page().publish(50.);
        assert_eq!(
            game.page().period(),
            Some(std::time::Duration::from_millis(20))
        );
        assert_eq!(remote.page().period(), None);
        assert_eq!(remote.launcher_pid(), None);
        assert!(Channel::profile(pid, 45, None).is_none());
    }

    #[test]
    fn two_instances_expiry_and_shutdown() {
        let pid = std::process::id();
        let first = Channel::open(pid, 123, true).unwrap();
        let second = Channel::open(pid, 124, true).unwrap();
        assert!(Channel::open(pid, 123, true).is_none());
        let writer = Channel::open(pid, 123, false).unwrap();
        assert_eq!(first.page().period(), None);
        writer.page().publish(50.);
        assert_eq!(
            first.page().period(),
            Some(std::time::Duration::from_millis(20))
        );
        assert_eq!(second.page().period(), None);
        writer.page().clear();
        assert_eq!(first.page().period(), None);
        writer.page().publish(60.);
        drop(writer);
        std::thread::sleep(std::time::Duration::from_millis(670));
        assert_eq!(first.page().period(), None);
    }
}
