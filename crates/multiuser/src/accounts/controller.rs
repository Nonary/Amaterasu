//! Console-owned controller and private seat channel. The account record is
//! never exposed to a network handler, the scheduler or the streaming worker.
#![allow(unsafe_code)]
use super::{DesktopAccount, broker, selection, valid_id, verified};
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
        && super::helper_directory().is_ok_and(|directory| {
            [
                "ManagedSeatController.ps1",
                "ManagedSeatController.cs",
                "amaterasu-seat.exe",
                "ChildDesktop.cs",
            ]
            .iter()
            .all(|file| directory.join(file).is_file())
        })
}

pub struct Controller {
    gamepad: Option<crate::windows::native::Broker>,
    _physical: Option<crate::windows::ConsolePad>,
    child: Child,
    reader: std::sync::mpsc::Receiver<io::Result<Zeroizing<Vec<u8>>>>,
    session: u32,
    name: String,
    sid: super::Sid,
}

impl Drop for Controller {
    fn drop(&mut self) {
        drop(self.gamepad.take());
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
const REPLY: usize = 15;
impl Controller {
    pub fn start(
        store: &Arc<dyn ProtectedStateStore>,
        id: &str,
        width: u32,
        height: u32,
        preferences: &vibeshine_sdk::settings::Values,
    ) -> io::Result<Self> {
        Self::open(store, id, width, height, preferences).inspect_err(|_| {
            let _ = vibeshine_sdk::logging::Logger::stderr(crate::MODULE_ID).log_warning(
                "Isolated Windows sign-in unavailable",
                "The selected account, Windows sign-in or session ownership could not be verified",
                "No other profile is substituted. Check the device mapping and local sign-in setup",
            );
        })
    }

    fn open(
        store: &Arc<dyn ProtectedStateStore>,
        id: &str,
        width: u32,
        height: u32,
        preferences: &vibeshine_sdk::settings::Values,
    ) -> io::Result<Self> {
        if !enabled()
            || !valid_id(id)
            || !(640..=7680).contains(&width)
            || !(480..=4320).contains(&height)
        {
            return Err(unavailable());
        }
        let selected = selection(preferences).map_err(|_| unavailable())?;
        let console = std::env::var("USERNAME").map_err(|_| unavailable())?;
        let console_sid = account(&console).map_err(|_| unavailable())?;
        // SAFETY: pseudo-handle for this process. An environment variable cannot
        // grant access to another identity.
        if !crate::pacing::matches_player(unsafe { GetCurrentProcess() }, &console_sid) {
            return Err(unavailable());
        }
        // The console user cannot sign in twice, and has no password here. The
        // paired account owns the desktop shell. The worker and its games
        // run as the console user under a separate logon.
        let hosted = selected == DesktopAccount::Console;
        let bytes;
        let user = match selected {
            DesktopAccount::Paired | DesktopAccount::Console => {
                bytes = Zeroizing::new(
                    store
                        .get_secret(&format!("players/v1/{id}"))
                        .map_err(|_| unavailable())?
                        .ok_or_else(unavailable)?,
                );
                verified(&bytes, account).map_err(|_| unavailable())?
            }
            DesktopAccount::Named(name) => super::Record {
                name,
                sid: account(name).map_err(|_| unavailable())?,
                password: &[],
            },
        };
        if user.sid == console_sid {
            return Err(unavailable());
        }
        if broker::active(user.name) != Err(broker::Availability::SignedOut) {
            return Err(unavailable());
        }
        let machine = std::env::var("COMPUTERNAME").map_err(|_| unavailable())?;
        let mut frame = Zeroizing::new(Vec::with_capacity(514));
        frame.extend_from_slice(b"\0\0AMS1\x03");
        frame.push(if hosted {
            0
        } else if user.password.is_empty() {
            1
        } else {
            2
        });
        for field in [user.name.as_bytes(), machine.as_bytes(), user.password]
            .into_iter()
            .take(if user.password.is_empty() { 2 } else { 3 })
        {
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
        let directory = super::helper_directory()?;
        let shell =
            std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or_else(unavailable)?)
                .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let physical = if crate::windows::native::enabled() {
            crate::windows::ConsolePad::bind().unwrap_or_else(|_| {
                let _ = vibeshine_sdk::logging::Logger::stderr(crate::MODULE_ID).log_warning(
                    "Console gamepad assignment failed",
                    "Windows could not verify the selected physical controller",
                    "The desktop continues. The physical pad may also be visible there",
                );
                None
            })
        } else {
            None
        };
        let mut child = Command::new(shell)
            .args(["-STA", "-NoProfile", "-NonInteractive", "-File"])
            .arg(directory.join("ManagedSeatController.ps1"))
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut output = child.stdout.take().ok_or_else(unavailable)?;
        let (tx, reader) = std::sync::mpsc::sync_channel(1);
        let mut controller = Self {
            gamepad: None,
            _physical: physical,
            child,
            reader,
            session: 0,
            name: user.name.into(),
            sid: user.sid,
        };

        thread::Builder::new()
            .name("seat-pipe".into())
            .spawn(move || {
                let mut first = true;
                loop {
                    let result = (|| {
                        let size = if first {
                            first = false;
                            REPLY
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
        if &reply[..6] != b"AMS2\x02\x01" || reply[10] != 0 {
            return Err(unavailable());
        }
        controller.session = u32::from_le_bytes(reply[6..10].try_into().unwrap());
        controller.check()?;
        if crate::windows::native::enabled() {
            // Both desktops run the console user's games in hosted mode. Only
            // this desktop's logon may open its controller, not the account.
            let worker = u32::from_le_bytes(reply[11..].try_into().unwrap());
            let user = if hosted {
                super::hosted::worker_logon(worker, controller.session, &console_sid)
                    .map_err(Into::into)
            } else {
                crate::windows::sid_text(&controller.sid)
            };
            match user.and_then(|user| {
                crate::windows::native::Broker::start(
                    controller.child.id(),
                    controller.session,
                    user,
                )
            }) {
                Ok(broker) => controller.gamepad = Some(broker),
                Err(f) => {
                    let _ = vibeshine_sdk::logging::Logger::stderr(crate::MODULE_ID).log_warning(
                        "Native gamepad setup failed",
                        f.0,
                        "The isolated desktop continues without controller input",
                    );
                }
            }
        }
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
        || user.is_empty()
        || user.encode_utf16().count() > 20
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
