//! The Sunshine interface is restricted to SYSTEM and its own service SID.
//! One local administrator connection owns one driver file and at most one
//! temporary display. Never accept a path, handle or arbitrary driver command.
use super::{
    CREATE_OWNED, Driver, FEED, Failure, GET_VERSION, NAMESPACE, QUERY_LEASE, QUERY_STATE, REMOVE,
    TIMEOUT_MS, read32, read64,
};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING,
            GetLastError, INVALID_HANDLE_VALUE, LocalFree,
        },
        Security::{
            Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
        },
        System::{Pipes::*, Services::*},
    },
    core::w,
};

const NAME: *const u16 = w!("AmaterasuDisplay");
const PIPE: &str = r"\\.\pipe\AmaterasuDisplay.v1";
// Only a local Remote Interactive Logon token can request changes to
// its own RDS monitor. It cannot create server instances or use the
// administrator's console protocol.
const REMOTE_PIPE: &str = r"\\.\pipe\AmaterasuDisplay.Remote.v1";
const REMOTE_ACCESS: u32 = 0x0010_0083; // synchronize, read attributes and read/write data
const REQUEST: usize = 4 + 128;
const REPLY: usize = 4 + 1696;

fn server_pid() -> io::Result<u32> {
    // SAFETY: Local SCM, constant service name and sized status output.
    unsafe {
        let manager = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
        if manager.is_null() {
            return Err(io::Error::last_os_error());
        }
        let service = OpenServiceW(manager, NAME, SERVICE_QUERY_STATUS);
        CloseServiceHandle(manager);
        if service.is_null() {
            return Err(io::ErrorKind::NotFound.into());
        }
        let mut status = SERVICE_STATUS_PROCESS::default();
        let mut needed = 0;
        let ok = QueryServiceStatusEx(
            service,
            SC_STATUS_PROCESS_INFO,
            (&raw mut status).cast(),
            size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        );
        CloseServiceHandle(service);
        if ok == 0 || status.dwCurrentState != SERVICE_RUNNING || status.dwProcessId == 0 {
            return Err(io::ErrorKind::NotConnected.into());
        }
        Ok(status.dwProcessId)
    }
}

pub(super) fn connect(remote: bool) -> io::Result<File> {
    let expected = server_pid()?;
    for _ in 0..10 {
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION);
        if remote {
            options.access_mode(REMOTE_ACCESS);
        }
        let pipe = match options.open(if remote { REMOTE_PIPE } else { PIPE }) {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                thread::sleep(Duration::from_millis(20));
                continue;
            }
            result => result?,
        };
        let mut pid = 0;
        // SAFETY: The live pipe owns this handle; pid is a writable DWORD.
        if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } != 0
            && pid == expected
            && server_pid()? == pid
        {
            return Ok(pipe);
        }
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Err(io::ErrorKind::TimedOut.into())
}

pub(super) fn call(
    mut pipe: &File,
    op: u32,
    input: &[u8],
    output: &mut [u8],
) -> Result<u32, Failure> {
    let mut request = [0; REQUEST];
    request[..4].copy_from_slice(&op.to_le_bytes());
    request[4..]
        .get_mut(..input.len())
        .ok_or(Failure::Protocol)?
        .copy_from_slice(input);
    let mut reply = [0; REPLY];
    pipe.write_all(&request)
        .and_then(|()| pipe.read_exact(&mut reply))
        .map_err(|_| Failure::DriverAccess)?;
    let count = read32(&reply, 0);
    if count == u32::MAX {
        return Err(Failure::DriverAccess);
    }
    if count as usize != output.len() {
        return Err(Failure::Protocol);
    }
    output.copy_from_slice(&reply[4..4 + output.len()]);
    Ok(count)
}

#[derive(Default)]
struct Connection {
    owned: Option<(u64, u64)>,
}

impl Connection {
    fn sizes(&self, op: u32, body: &[u8; 128]) -> Option<(usize, usize)> {
        if op == GET_VERSION {
            return Some((0, 24));
        }
        if op == QUERY_STATE {
            return Some((0, 1696));
        }
        if !body.starts_with(&NAMESPACE) {
            return None;
        }
        let id = read64(body, 16);
        let display = read64(body, 24);
        match op {
            QUERY_LEASE => Some((32, 48)),
            CREATE_OWNED if self.owned.is_none() && read32(body, 52) == TIMEOUT_MS => {
                Some((128, 56))
            }
            FEED if self.owned.is_some_and(|pair| pair.0 == id)
                && read32(body, 24) == TIMEOUT_MS =>
            {
                Some((32, 0))
            }
            REMOVE if self.owned == Some((id, display)) => Some((32, 0)),
            _ => None,
        }
    }

    fn serve(mut self, mut pipe: File, remote_only: bool) -> io::Result<()> {
        let mut session = 0;
        // SAFETY: Windows supplies the session of the connected local peer.
        if unsafe { GetNamedPipeClientSessionId(pipe.as_raw_handle(), &mut session) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if let Some(seat) = super::seat::classify(session).map_err(io::Error::other)? {
            return serve_remote(pipe, seat);
        }
        if remote_only {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        // No recursive fallback. Closing this connection drops the sole
        // driver handle for this session, even after a lost create response.
        let driver = Driver::connect(true, false, None).map_err(io::Error::other)?;
        let mut request = [0; REQUEST];
        while !STOP.load(Ordering::Acquire) {
            pipe.read_exact(&mut request)?;
            let op = read32(&request, 0);
            let body: &[u8; 128] = request[4..].try_into().unwrap();
            if super::seat::classify(session)
                .map_err(io::Error::other)?
                .is_some()
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let (input, output) = self.sizes(op, body).ok_or(io::ErrorKind::InvalidInput)?;
            let mut reply = [0; REPLY];
            let count = driver
                .call(op, &body[..input], &mut reply[4..4 + output])
                .unwrap_or(u32::MAX);
            if op == CREATE_OWNED && count == 56 {
                self.owned = Some((read64(body, 16), read64(body, 24)));
            }
            reply[..4].copy_from_slice(&count.to_le_bytes());
            pipe.write_all(&reply)?;
        }
        Ok(())
    }
}

use super::super::super::remote::{Settings, Transaction};
use super::{Control, SET_HDR, SET_MODE};
use std::{collections::BTreeSet, sync::Mutex};
use vibeshine_sdk::logging::Logger;

// Private service operations outside the driver IOCTL namespace.
pub(super) const REMOTE_VERSION: u32 = 0x52534401;
pub(super) const BEGIN: u32 = 0x52534402;
pub(super) const RESTORE: u32 = 0x52534403;

// A recycled WTS ID with a different device must not inherit an old claim.
type Key = (u32, String, [u8; 16]);
static ACTIVE: Mutex<BTreeSet<Key>> = Mutex::new(BTreeSet::new());

struct Reservation<'a> {
    key: Option<Key>,
    change: Transaction<'a, Driver>,
}

impl Reservation<'_> {
    fn finish(&mut self) -> Result<(), Failure> {
        self.change.restore()?;
        if let Some(key) = self.key.take() {
            ACTIVE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
        }
        Ok(())
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if self.key.is_some() && self.finish().is_err() {
            let _=Logger::stderr("amaterasu-display").log_warning(
                "Remote display restoration was not confirmed",
                "The connection ended and the original monitor or settings could not be verified",
                "The service leaves this device reserved until service restart and other sessions remain available");
        }
    }
}

fn requested(op: u32, body: &[u8; 128], mut value: Settings) -> Result<Settings, Failure> {
    if !body.starts_with(&NAMESPACE) {
        return Err(Failure::Protocol);
    }
    match op {
        SET_HDR if read32(body, 24) <= 1 && body[32..].iter().all(|b| *b == 0) => {
            value.hdr = read32(body, 24) == 1;
            value.white = read32(body, 28);
        }
        SET_MODE if body[40..].iter().all(|b| *b == 0) => {
            value.mode.width = read32(body, 24);
            value.mode.height = read32(body, 28);
            value.mode.refresh_millihz = read32(body, 32);
            let flags = read32(body, 36);
            value.scale = (flags >> 8) & 511;
            value.turns = (flags >> 17) & 3;
            if value.layout() != flags {
                return Err(Failure::Protocol);
            }
        }
        _ => return Err(Failure::Protocol),
    }
    value.valid().then_some(value).ok_or(Failure::Mode)
}

fn serve_remote(mut pipe: File, seat: u32) -> io::Result<()> {
    let driver = Driver::connect(true, false, Some(seat)).map_err(io::Error::other)?;
    let mut reservation: Option<Reservation<'_>> = None;
    let mut request = [0; REQUEST];
    let mut greeted = false;
    while !STOP.load(Ordering::Acquire) {
        pipe.read_exact(&mut request)?;
        if super::seat::classify(seat).map_err(io::Error::other)? != Some(seat) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let op = read32(&request, 0);
        let body: &[u8; 128] = request[4..].try_into().unwrap();
        let mut reply = [0; REPLY];
        let result = (|| -> Result<u32, Failure> {
            if !greeted {
                if op != REMOTE_VERSION {
                    return Err(Failure::Protocol);
                }
                greeted = true;
                return driver.call(GET_VERSION, &[], &mut reply[4..28]);
            }
            match op {
                QUERY_STATE => {
                    if let Some(held) = &reservation {
                        held.change.current()?;
                    }
                    return driver.call(QUERY_STATE, &[], &mut reply[4..]);
                }
                BEGIN if reservation.is_none() && body.starts_with(&NAMESPACE) => {
                    let panel = driver.read()?.panel;
                    if read64(body, 16) != panel.id
                        || body[24..40] != panel.container
                        || read32(body, 40) != panel.serial
                        || read32(body, 44) != panel.connector
                    {
                        return Err(Failure::Source);
                    }
                    let key = (seat, driver.instance()?, panel.container);
                    let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
                    if !active.insert(key.clone()) {
                        return Err(Failure::Busy);
                    }
                    drop(active);
                    match Transaction::begin(&driver, panel) {
                        Ok(change) => {
                            reservation = Some(Reservation {
                                key: Some(key),
                                change,
                            })
                        }
                        Err(error) => {
                            ACTIVE
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&key);
                            return Err(error);
                        }
                    }
                }
                SET_MODE | SET_HDR => {
                    let change = &mut reservation.as_mut().ok_or(Failure::Lease)?.change;
                    let current = change.current()?;
                    if read64(body, 16) != current.panel.id {
                        return Err(Failure::Lease);
                    }
                    change.apply(requested(op, body, current.settings)?)?;
                }
                RESTORE => {
                    reservation.as_mut().ok_or(Failure::Lease)?.finish()?;
                    reservation = None;
                }
                _ => return Err(Failure::Protocol),
            }
            Ok(0)
        })();
        let count = result.unwrap_or(u32::MAX);
        reply[..4].copy_from_slice(&count.to_le_bytes());
        pipe.write_all(&reply)?;
    }
    Ok(())
}

#[test]
fn remote_connection_cannot_forward_console_commands_or_invalid_settings() {
    let value = Settings {
        mode: crate::Mode {
            width: 1280,
            height: 720,
            refresh_millihz: 60000,
        },
        scale: 100,
        turns: 0,
        hdr: false,
        white: 80,
    };
    let mut body = super::message::<128>();
    for op in [CREATE_OWNED, REMOVE, FEED, QUERY_LEASE, 0] {
        assert!(requested(op, &body, value).is_err());
    }
    body[24..28].copy_from_slice(&1u32.to_le_bytes());
    body[28..32].copy_from_slice(&203u32.to_le_bytes());
    assert!(requested(SET_HDR, &body, value).unwrap().hdr);
    body[32] = 1;
    assert!(requested(SET_HDR, &body, value).is_err());
    assert!(requested(SET_MODE, &body, value).is_err());
}

static STOP: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn control(code: u32) {
    if code == SERVICE_CONTROL_STOP {
        STOP.store(true, Ordering::Release);
    }
}

fn listener(first: bool, remote: bool) -> io::Result<File> {
    // SAFETY: Windows allocates this descriptor. CreateNamedPipe copies it;
    // LocalFree releases it before returning the independently owned pipe.
    unsafe {
        let mut descriptor = null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            if remote {
                w!("D:P(A;;GA;;;SY)(A;;0x00100083;;;S-1-5-14)")
            } else {
                w!("D:P(A;;GA;;;SY)(A;;GRGW;;;BA)")
            },
            1,
            &mut descriptor,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let name: Vec<_> = (if remote { REMOTE_PIPE } else { PIPE })
            .encode_utf16()
            .chain([0])
            .collect();
        let handle = CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX
                | if first {
                    FILE_FLAG_FIRST_PIPE_INSTANCE
                } else {
                    0
                },
            PIPE_REJECT_REMOTE_CLIENTS | PIPE_NOWAIT,
            16,
            REPLY as u32,
            REQUEST as u32,
            200,
            &security,
        );
        let result = if handle == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(File::from_raw_handle(handle))
        };
        LocalFree(descriptor);
        result
    }
}

fn accept(pipe: &File) -> io::Result<bool> {
    let handle = pipe.as_raw_handle();
    // SAFETY: The pipe uses synchronous, non-overlapped I/O. Only this
    // thread touches the handle until the connected stream is handed off.
    unsafe {
        if ConnectNamedPipe(handle, null_mut()) == 0 {
            match GetLastError() {
                ERROR_PIPE_CONNECTED => (),
                ERROR_PIPE_LISTENING => return Ok(false),
                ERROR_NO_DATA => {
                    DisconnectNamedPipe(handle);
                    return Ok(false);
                }
                _ => return Err(io::Error::last_os_error()),
            }
        }
        if SetNamedPipeHandleState(handle, &PIPE_WAIT, null(), null()) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(true)
}

fn serve(status: SERVICE_STATUS_HANDLE) -> io::Result<()> {
    let mut listeners = [
        (listener(true, false)?, false),
        (listener(true, true)?, true),
    ];
    report(status, SERVICE_RUNNING, 0);
    while !STOP.load(Ordering::Acquire) {
        let mut accepted = false;
        for (pipe, remote) in &mut listeners {
            if !accept(pipe)? {
                continue;
            }
            let remote = *remote;
            accepted = true;
            // Keep a listening instance alive between clients. At capacity,
            // drop only the new connection and wait for a slot.
            let next = match listener(false, remote) {
                Ok(next) => next,
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    // SAFETY: This connection has not been handed to a worker.
                    unsafe {
                        DisconnectNamedPipe(pipe.as_raw_handle());
                        if SetNamedPipeHandleState(
                            pipe.as_raw_handle(),
                            &PIPE_NOWAIT,
                            null(),
                            null(),
                        ) == 0
                        {
                            return Err(io::Error::last_os_error());
                        }
                    }
                    continue;
                }
                Err(e) => return Err(e),
            };
            let client = std::mem::replace(pipe, next);
            let _ = thread::Builder::new()
                .name("display-client".into())
                .spawn(move || {
                    let _ = Connection::default().serve(client, remote);
                });
        }
        if !accepted {
            thread::sleep(Duration::from_millis(20));
        }
    }
    Ok(())
}

fn report(handle: SERVICE_STATUS_HANDLE, state: u32, error: u32) {
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP
        } else {
            0
        },
        dwWin32ExitCode: error,
        ..Default::default()
    };
    // SAFETY: The service dispatcher owns this status handle until return.
    unsafe {
        SetServiceStatus(handle, &status);
    }
}

unsafe extern "system" fn service_main(_: u32, _: *mut *mut u16) {
    // SAFETY: The callback is static and runs only under the SCM dispatcher.
    let status = unsafe { RegisterServiceCtrlHandlerW(NAME, Some(control)) };
    if !status.is_null() {
        let error = serve(status)
            .err()
            .and_then(|e| e.raw_os_error())
            .unwrap_or(0);
        report(status, SERVICE_STOPPED, error as u32);
    }
}

pub fn run_display_service() -> io::Result<()> {
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: NAME.cast_mut(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    // SAFETY: The terminated table outlives the blocking dispatcher call.
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_only_accepts_its_own_temporary_lease() {
        let mut conn = Connection::default();
        let mut body = super::super::message::<128>();
        body[16..24].copy_from_slice(&123u64.to_le_bytes());
        body[24..32].copy_from_slice(&456u64.to_le_bytes());
        body[52..56].copy_from_slice(&TIMEOUT_MS.to_le_bytes());
        assert_eq!(conn.sizes(CREATE_OWNED, &body), Some((128, 56)));
        assert_eq!(conn.sizes(REMOVE, &body), None);
        assert_eq!(conn.sizes(0, &body), None);
        conn.owned = Some((123, 456));
        assert_eq!(conn.sizes(CREATE_OWNED, &body), None);
        assert_eq!(conn.sizes(REMOVE, &body), Some((32, 0)));
        body[24..32].copy_from_slice(&(TIMEOUT_MS as u64).to_le_bytes());
        assert_eq!(conn.sizes(REMOVE, &body), None);
        assert_eq!(conn.sizes(FEED, &body), Some((32, 0)));
        body[16] ^= 1;
        assert_eq!(conn.sizes(FEED, &body), None);
        assert_eq!(conn.sizes(QUERY_STATE, &body), Some((0, 1696)));
    }
}
