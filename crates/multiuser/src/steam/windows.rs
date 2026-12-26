//! Windows Steam bootstrap. No credential, profile file or registry writes.
#![allow(unsafe_code)]
use super::{Client, Instance, offline_start, unavailable};
use std::{
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr::null_mut,
    sync::Mutex,
};
use vibeshine_sdk::logging::Logger;
use windows_sys::{
    Win32::{
        Foundation::{FILETIME, HANDLE, LocalFree, WAIT_ABANDONED, WAIT_OBJECT_0},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1,
            },
            PSID, SECURITY_ATTRIBUTES,
        },
        System::{
            Registry::{HKEY_USERS, RRF_RT_REG_SZ, RegGetValueW},
            RemoteDesktop::{WTS_PROCESS_INFOW, WTSEnumerateProcessesW, WTSFreeMemory},
            Threading::{
                CreateMutexExW, GetProcessId, GetProcessTimes, MUTEX_MODIFY_STATE, OpenProcess,
                PROCESS_QUERY_LIMITED_INFORMATION, ReleaseMutex, SYNCHRONIZATION_SYNCHRONIZE,
                WaitForSingleObject,
            },
        },
    },
    core::w,
};

// Keep only the identity of an offline start, never a name or an open client.
// Other hosts discover active clients from Windows, even after host exit.
static OFFLINE: Mutex<Option<Instance>> = Mutex::new(None);

type Start<'a> = Box<dyn FnOnce(&str, bool) -> io::Result<()> + 'a>;

pub fn launch(logger: &Logger, shell_pid: u32, start: Start<'_>) -> io::Result<()> {
    let _gate = Gate::acquire(logger, r"Global\Vibeshine.Multiuser.Steam.v1")?;
    let list = Processes::snapshot(logger)?;
    let seat = list
        .entries()
        .iter()
        .find(|p| p.ProcessId == shell_pid)
        .ok_or_else(|| unavailable(logger, "The interactive Windows shell left this desktop"))?;
    let key = profile_key(seat.pUserSid).ok_or_else(|| {
        unavailable(
            logger,
            "Windows could not identify this desktop's Steam profile",
        )
    })?;
    let executable = value(&key, w!("SteamExe"))
        .or_else(|| value(&key, w!("SteamPath")).map(|root| format!(r"{root}\steam.exe")))
        .filter(|exe| {
            let path = Path::new(exe);
            matches!(path.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)))
                && path.is_absolute()
                && path.file_name().is_some_and(|n| n.eq_ignore_ascii_case("steam.exe"))
                && !exe.contains(['"', '\0'])
        })
        .ok_or_else(|| unavailable(logger, "Steam has no registered local executable in this Windows profile"))?;
    let login = value(&key, w!("AutoLoginUser"));
    let clients = list
        .entries()
        .iter()
        .filter(|p| !p.pProcessName.is_null() && is_steam(p.pProcessName))
        .map(|p| {
            let peer = profile_key(p.pUserSid);
            Client {
                local: p.SessionId == seat.SessionId && peer.as_ref() == Some(&key),
                instance: inspect(p.ProcessId),
                login: peer.and_then(|k| value(&k, w!("AutoLoginUser"))),
            }
        })
        .collect::<Vec<_>>();
    let previous = *OFFLINE.lock().unwrap_or_else(|e| e.into_inner());
    let offline = offline_start(logger, login.as_deref(), &clients, previous)?;
    // The scheduler acknowledges a handoff, never a Steam identity. Only
    // remember an unambiguous fresh client observed on the same desktop.
    start(&executable, offline)?;
    if offline && !clients.iter().any(|client| client.local) {
        let observed = Processes::snapshot(logger).ok().and_then(|after| {
            let mut local = after.entries().iter().filter(|p| {
                p.SessionId == seat.SessionId
                    && !p.pProcessName.is_null()
                    && is_steam(p.pProcessName)
                    && profile_key(p.pUserSid).as_ref() == Some(&key)
            });
            let first = local.next()?;
            if local.next().is_some() {
                return None;
            }
            inspect(first.ProcessId)
        });
        if observed.is_none() {
            let _ = logger.log_warning(
                "Steam launch identity unavailable",
                "No single local Steam bootstrap was observed after handoff",
                "The handoff continues without remembering an offline exception",
            );
        }
        *OFFLINE.lock().unwrap_or_else(|e| e.into_inner()) = observed;
    }
    Ok(())
}

fn instance(handle: HANDLE) -> Option<Instance> {
    let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: all outputs are live for the query on this owned process.
    if unsafe { GetProcessTimes(handle, &mut start, &mut end, &mut kernel, &mut user) } == 0 {
        return None;
    }
    Some(Instance {
        pid: unsafe { GetProcessId(handle) },
        created: (u64::from(start.dwHighDateTime) << 32) | u64::from(start.dwLowDateTime),
    })
}

fn inspect(pid: u32) -> Option<Instance> {
    // Query only. No remote client process is stopped, changed or retained.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return None;
    }
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    instance(process.as_raw_handle())
}

fn is_steam(name: *const u16) -> bool {
    // WTS supplies NUL-terminated process names. Stop at the first mismatch.
    "steam.exe"
        .encode_utf16()
        .chain([0])
        .enumerate()
        .all(|(index, expected)| {
            let ch = unsafe { *name.add(index) };
            ch <= 127 && (ch as u8).eq_ignore_ascii_case(&(expected as u8))
        })
}

fn profile_key(sid: PSID) -> Option<Vec<u16>> {
    let mut text = null_mut();
    // SAFETY: sid lives in the WTS snapshot. ConvertSid returns a LocalAlloc string.
    if sid.is_null() || unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return None;
    }
    let mut len = 0;
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    let mut key = unsafe { std::slice::from_raw_parts(text, len) }.to_vec();
    unsafe { LocalFree(text.cast()) };
    key.extend(r"\Software\Valve\Steam".encode_utf16().chain([0]));
    Some(key)
}

fn value(key: &[u16], name: *const u16) -> Option<String> {
    let mut data = [0u16; 4096];
    let mut bytes = size_of_val(&data) as u32;
    // SAFETY: both input strings are terminated. RegGetValue bounds the output in bytes.
    if unsafe {
        RegGetValueW(
            HKEY_USERS,
            key.as_ptr(),
            name,
            RRF_RT_REG_SZ,
            null_mut(),
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    } != 0
    {
        return None;
    }
    let data = data.get(..bytes as usize / 2)?.strip_suffix(&[0])?;
    let text = String::from_utf16(data).ok()?;
    (!text.trim().is_empty() && !text.contains('\0')).then_some(text)
}

struct Processes(*mut WTS_PROCESS_INFOW, usize);
impl Processes {
    fn snapshot(logger: &Logger) -> io::Result<Self> {
        let mut list = null_mut();
        let mut count = 0;
        // SAFETY: version 1 produces this exact array type. The elevated
        // per-desktop host must be able to enumerate other sessions.
        if unsafe { WTSEnumerateProcessesW(null_mut(), 0, 1, &mut list, &mut count) } == 0
            || list.is_null()
        {
            return Err(unavailable(
                logger,
                "Windows could not enumerate Steam clients across desktops",
            ));
        }
        Ok(Self(list, count as usize))
    }
    fn entries(&self) -> &[WTS_PROCESS_INFOW] {
        unsafe { std::slice::from_raw_parts(self.0, self.1) }
    }
}
impl Drop for Processes {
    fn drop(&mut self) {
        unsafe { WTSFreeMemory(self.0.cast()) };
    }
}

struct Gate<'a>(OwnedHandle, &'a Logger);
impl<'a> Gate<'a> {
    fn acquire(logger: &'a Logger, name: &str) -> io::Result<Self> {
        let name = name.encode_utf16().chain([0]).collect::<Vec<_>>();
        let mut descriptor = null_mut();
        // Allow the creator, local administrators and SYSTEM to wait and release.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w!("D:P(A;;0x100001;;;OW)(A;;0x100001;;;BA)(A;;0x100001;;;SY)"),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        } == 0
        {
            return Err(unavailable(
                logger,
                "Windows could not scope the Steam launch lock",
            ));
        }
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let raw = unsafe {
            CreateMutexExW(
                &attrs,
                name.as_ptr(),
                0,
                SYNCHRONIZATION_SYNCHRONIZE | MUTEX_MODIFY_STATE,
            )
        };
        unsafe { LocalFree(descriptor) };
        if !raw.is_null() {
            let mutex = unsafe { OwnedHandle::from_raw_handle(raw) };
            // Abandonment transfers ownership. Always take a new live snapshot.
            if matches!(
                unsafe { WaitForSingleObject(raw, 1500) },
                WAIT_OBJECT_0 | WAIT_ABANDONED
            ) {
                return Ok(Self(mutex, logger));
            }
        }
        Err(unavailable(
            logger,
            "Windows could not serialize Steam startup across desktops",
        ))
    }
}
impl Drop for Gate<'_> {
    fn drop(&mut self) {
        if unsafe { ReleaseMutex(self.0.as_raw_handle()) } == 0 {
            let _ = self.1.log_warning(
                "Steam launch lock release failed",
                "Windows could not release the launch mutex",
                "The command result is unchanged. A later launch may need to retry",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    #[test]
    fn concurrent_launches_wait_for_the_steam_gate_to_be_released() {
        let logger = Logger::stderr("Steam startup test");
        let name = format!(r"Global\Vibeshine.Multiuser.Test.{}", std::process::id());
        let gate = Gate::acquire(&logger, &name).unwrap();
        let other = logger.clone();
        let (send, received) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            send.send(false).unwrap();
            let _guard = Gate::acquire(&other, &name).unwrap();
            send.send(true).unwrap();
        });
        assert!(!received.recv_timeout(Duration::from_secs(2)).unwrap());
        assert!(received.recv_timeout(Duration::from_millis(80)).is_err());
        drop(gate);
        assert!(received.recv_timeout(Duration::from_secs(2)).unwrap());
        worker.join().unwrap();
    }

    #[test]
    fn only_the_bootstrap_process_counts_as_a_steam_client() {
        assert!(is_steam(w!("Steam.exe")));
        assert!(!is_steam(w!("steamwebhelper.exe")));
        assert!(!is_steam(w!("steam.exe.bak")));
        assert!(!is_steam(w!("steam")));
    }
}
