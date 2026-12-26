//! Console-owned controller and private seat channel. The account record is
//! never exposed to a network handler, the scheduler or the streaming worker.
#![allow(unsafe_code)]
use super::{broker, valid_id, verified};
use crate::windows::account;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    process::{Child, Command, Stdio},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use vibeshine_sdk::state::ProtectedStateStore;
use windows_sys::Win32::{
    Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
    System::{
        RemoteDesktop::ProcessIdToSessionId,
        Threading::{CREATE_NO_WINDOW, GetCurrentProcess, OpenProcessToken},
    },
};
use zeroize::Zeroizing;

fn unavailable() -> io::Error {
    io::Error::other("The isolated Windows desktop could not be verified")
}

pub fn enabled() -> bool {
    std::env::var_os("VIBESHINE_MULTIUSER_RDP").as_deref() == Some("1".as_ref())
        && crate::seat_capability() == Some("console")
        && std::env::current_exe().is_ok_and(|exe| {
            [
                "ManagedSeatController.ps1",
                "ManagedSeatController.cs",
                "ChildDesktop.cs",
            ]
            .iter()
            .all(|file| exe.with_file_name(file).is_file())
        })
}

pub struct Controller {
    child: Child,
    reader: std::sync::mpsc::Receiver<io::Result<Zeroizing<Vec<u8>>>>,
    session: u32,
    name: String,
    sid: super::Sid,
}

impl Drop for Controller {
    fn drop(&mut self) {
        // Pipe EOF requests logoff of only the session this controller created.
        drop(self.child.stdin.take());
        let end = Instant::now() + Duration::from_secs(8);
        while Instant::now() < end {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
        let _ = vibeshine_sdk::logging::Logger::stderr("multiuser").log_warning(
            "Windows seat teardown timed out",
            "The controller did not acknowledge pipe closure",
            "The host releases its worker and leaves the session for operator review",
        );
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const MAX: usize = 1024 * 1024;
impl Controller {
    pub fn start(
        store: &Arc<dyn ProtectedStateStore>,
        id: &str,
        width: u32,
        height: u32,
    ) -> io::Result<Self> {
        if !enabled()
            || !valid_id(id)
            || !(640..=7680).contains(&width)
            || !(480..=4320).contains(&height)
        {
            return Err(unavailable());
        }
        let bytes = Zeroizing::new(
            store
                .get_secret(&format!("players/v1/{id}"))
                .ok()
                .flatten()
                .ok_or_else(unavailable)?,
        );
        let user = verified(&bytes, account).map_err(|_| unavailable())?;
        if broker::active(user.name) != Err(broker::Availability::SignedOut) {
            return Err(unavailable());
        }
        let machine = std::env::var("COMPUTERNAME").map_err(|_| unavailable())?;
        let mut frame = Zeroizing::new(Vec::with_capacity(514));
        frame.extend_from_slice(b"\0\0AMS1\x02");
        for field in [user.name.as_bytes(), machine.as_bytes(), user.password] {
            if field.is_empty() || field.len() > 128 {
                return Err(unavailable());
            }
            frame.extend_from_slice(&(field.len() as u16).to_le_bytes());
            frame.extend_from_slice(field);
        }
        frame.extend_from_slice(&(width as u16).to_le_bytes());
        frame.extend_from_slice(&(height as u16).to_le_bytes());
        frame.extend_from_slice(&user.sid);
        let size = (frame.len() - 2) as u16;
        frame[..2].copy_from_slice(&size.to_le_bytes());
        let exe = std::env::current_exe()?;
        let shell =
            std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or_else(unavailable)?)
                .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let mut child = Command::new(shell)
            .args(["-STA", "-NoProfile", "-NonInteractive", "-File"])
            .arg(exe.with_file_name("ManagedSeatController.ps1"))
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut output = child.stdout.take().ok_or_else(unavailable)?;
        let (tx, reader) = std::sync::mpsc::sync_channel(1);
        let mut controller = Self {
            child,
            reader,
            session: 0,
            name: user.name.into(),
            sid: user.sid,
        };
        drop(bytes);
        thread::Builder::new()
            .name("seat-pipe".into())
            .spawn(move || {
                let mut first = true;
                loop {
                    let result = (|| {
                        let size = if first {
                            first = false;
                            11
                        } else {
                            let mut len = [0; 4];
                            output.read_exact(&mut len)?;
                            u32::from_le_bytes(len) as usize
                        };
                        if !(1..=MAX).contains(&size) {
                            return Err(unavailable());
                        }
                        let mut buf = Zeroizing::new(vec![0; size]);
                        output.read_exact(&mut buf)?;
                        Ok(buf)
                    })();
                    let done = result.is_err();
                    if tx.send(result).is_err() || done {
                        break;
                    }
                }
            })?;
        controller
            .child
            .stdin
            .as_mut()
            .ok_or_else(unavailable)?
            .write_all(&frame)?;
        drop(frame);
        let reply = controller
            .reader
            .recv_timeout(Duration::from_secs(52))
            .map_err(|_| unavailable())??;
        if &reply[..6] != b"AMS2\x01\x01" || reply[10] != 0 {
            return Err(unavailable());
        }
        controller.session = u32::from_le_bytes(reply[6..10].try_into().unwrap());
        controller.check()?;
        Ok(controller)
    }
    fn check(&self) -> io::Result<()> {
        if crate::seat_capability() != Some("console")
            || account(&self.name) != Ok(self.sid)
            || broker::active(&self.name) != Ok(self.session)
        {
            return Err(unavailable());
        }
        Ok(())
    }
    pub fn exchange(&mut self, msg: &[u8], timeout: Duration) -> io::Result<Zeroizing<Vec<u8>>> {
        self.check()?;
        if !(1..=MAX).contains(&msg.len()) {
            return Err(unavailable());
        }
        let input = self.child.stdin.as_mut().ok_or_else(unavailable)?;
        input.write_all(&(msg.len() as u32).to_le_bytes())?;
        input.write_all(msg)?;
        let result = self
            .reader
            .recv_timeout(timeout)
            .map_err(|_| unavailable())??;
        self.check()?;
        Ok(result)
    }
}

// Verify the scheduler chose a limited token for this account in the
// expected active session before opening the controller's existing pipe.
pub fn worker_pipe(name: &str, seat: u32, user: &str, parent: u32) -> io::Result<File> {
    let tag = name
        .strip_prefix("AmaterasuSeat-")
        .ok_or_else(unavailable)?;
    if tag.len() != 32
        || !tag.bytes().all(|c| c.is_ascii_hexdigit())
        || !(user.starts_with(super::PREFIX) || user.starts_with(super::SHORT))
        || crate::seat_capability() != Some("isolated")
        || !crate::pacing::connected(seat)
    {
        return Err(unavailable());
    }
    let sid = account(user).map_err(|_| unavailable())?;
    let mut session = 0;
    let mut raw = std::ptr::null_mut();
    // SAFETY: query only this process and use initialized fixed-size outputs.
    unsafe {
        if ProcessIdToSessionId(std::process::id(), &mut session) == 0
            || session != seat
            || !crate::pacing::matches_player(GetCurrentProcess(), &sid)
            || OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) == 0
        {
            return Err(unavailable());
        }
        let token = OwnedHandle::from_raw_handle(raw);
        let mut elevated = TOKEN_ELEVATION::default();
        let mut len = 0;
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&raw mut elevated).cast(),
            4,
            &mut len,
        ) == 0
            || len != 4
            || elevated.TokenIsElevated != 0
        {
            return Err(unavailable());
        }
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(0x10000) // SECURITY_IDENTIFICATION
        .open(format!(r"\\.\pipe\{name}"))?;
    let mut pid = 0;
    // SAFETY: file remains open and pid is a writable DWORD.
    if unsafe {
        windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId(
            file.as_raw_handle(),
            &mut pid,
        )
    } == 0
        || pid != parent
    {
        return Err(unavailable());
    }
    Ok(file)
}
