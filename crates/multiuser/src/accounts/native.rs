//! Native local account lifecycle. Only the distribution's protected plugin
//! store holds the binding. No password enters a command, log or environment.
#![allow(unsafe_code)]
use super::*;
use crate::{
    PrivatePads, ProviderContext, StreamHooks, StreamInfo,
    windows::{account, pads_for},
};
use std::{
    collections::BTreeMap,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr::{null, null_mut},
    sync::{Arc, Mutex, OnceLock, Weak},
};
use vibeshine_sdk::{
    application::windows::{ClientDesktop, ClientDesktopFactory},
    logging::Logger,
    settings::Reader,
    state::{ProtectedStateStore, StateError},
};
use windows_sys::{
    Win32::{
        NetworkManagement::NetManagement::{
            NERR_GroupExists, NERR_UserExists, NetUserAdd, NetUserDel, UF_DONT_EXPIRE_PASSWD,
            UF_NORMAL_ACCOUNT, UF_SCRIPT, USER_INFO_1, USER_PRIV_USER,
        },
        Security::{
            DuplicateTokenEx, GetTokenInformation, SecurityImpersonation, TOKEN_ADJUST_DEFAULT,
            TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY,
            TokenElevationType, TokenElevationTypeDefault, TokenPrimary,
        },
        System::{
            RemoteDesktop::ProcessIdToSessionId,
            SystemInformation::GetSystemDirectoryW,
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessWithLogonW,
                CreateProcessWithTokenW, GetCurrentProcess, GetProcessId, LOGON_WITH_PROFILE,
                OpenProcess, OpenProcessToken, PROCESS_INFORMATION,
                PROCESS_QUERY_LIMITED_INFORMATION, ResumeThread, STARTUPINFOW, TerminateProcess,
            },
        },
        UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
    },
    core::w,
};
use zeroize::Zeroizing;

type Store = Arc<dyn ProtectedStateStore>;
type Bytes = Zeroizing<Vec<u8>>;
type Failure = &'static str;
const NOT_READY: &str = "Windows could not prepare the managed standard player account";
const NO_WORKER: &str = "Windows could not start the verified standard player worker";
const NO_CONSOLE: &str = "The signed-in user of this Windows desktop could not be verified";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn password(data: &[u8]) -> Zeroizing<Vec<u16>> {
    Zeroizing::new(data.iter().map(|&b| u16::from(b)).chain([0]).collect())
}

fn issue() -> Result<Bytes, Failure> {
    let mut bytes = Zeroizing::new(vec![0; SECRET]);
    getrandom::fill(&mut bytes).map_err(|_| NOT_READY)?;
    const ALPHABET: &[u8; 64] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_";
    for b in bytes.iter_mut() {
        *b = ALPHABET[(*b & 63) as usize];
    }
    bytes[..4].copy_from_slice(b"7b!X");
    Ok(bytes)
}

/// The account that owns this host's desktop, never one named by a request.
fn console_user() -> Result<Sid, Failure> {
    let name = std::env::var("USERNAME").map_err(|_| NO_CONSOLE)?;
    let sid = account(&name).map_err(|_| NO_CONSOLE)?;
    // SAFETY: pseudo-handle for this process. An environment variable cannot
    // select another identity.
    if crate::profile_capability().is_none()
        || !crate::pacing::matches_player(unsafe { GetCurrentProcess() }, &sid)
    {
        return Err(NO_CONSOLE);
    }
    Ok(sid)
}

/// A primary copy of the desktop shell's token. The host runs elevated, so it
/// must not pass its own token to a game.
fn shell_token(user: &Sid) -> Result<OwnedHandle, Failure> {
    let mut pid = 0;
    // SAFETY: pins the shell process and rechecks its window before using the
    // token. Every handle is owned or null.
    unsafe {
        let window = GetShellWindow();
        if window.is_null() || GetWindowThreadProcessId(window, &mut pid) == 0 {
            return Err(NO_CONSOLE);
        }
        let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if raw.is_null() {
            return Err(NO_CONSOLE);
        }
        let shell = OwnedHandle::from_raw_handle(raw);
        let (mut current, mut token, mut copy) = (0, null_mut(), null_mut());
        if GetShellWindow() != window
            || GetWindowThreadProcessId(window, &mut current) == 0
            || current != pid
            || !crate::pacing::matches_player(shell.as_raw_handle(), user)
            || OpenProcessToken(
                shell.as_raw_handle(),
                TOKEN_QUERY | TOKEN_DUPLICATE,
                &mut token,
            ) == 0
        {
            return Err(NO_CONSOLE);
        }
        let token = OwnedHandle::from_raw_handle(token);
        if DuplicateTokenEx(
            token.as_raw_handle(),
            TOKEN_QUERY
                | TOKEN_DUPLICATE
                | TOKEN_ASSIGN_PRIMARY
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ADJUST_SESSIONID,
            null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut copy,
        ) == 0
        {
            return Err(NO_CONSOLE);
        }
        Ok(OwnedHandle::from_raw_handle(copy))
    }
}

struct Player {
    /// With separate Windows sessions available, a console launch is an
    /// ordinary launch on the signed-in desktop. The paired private account
    /// then only signs in to isolated desktops.
    console: bool,
    id: String,
    label: String,
    store: Store,
    sid: Arc<OnceLock<Sid>>,
    pads: PrivatePads,
}

impl Player {
    fn new(id: &str, label: &str, store: Store) -> Self {
        let sid = Arc::new(OnceLock::new());
        let bound = sid.clone();
        let console = super::controller::enabled();
        let pads = if console {
            if crate::windows::native::enabled() {
                crate::windows::native::console_pads()
            } else {
                crate::windows::session_pads_for(move || bound.get().copied())
            }
        } else {
            pads_for(move || {
                bound
                    .get()
                    .copied()
                    .ok_or_else(|| "No verified player for this application".into())
            })
        };
        Self {
            console,
            id: id.into(),
            label: label.into(),
            store,
            sid,
            pads,
        }
    }
    fn load(&self, key: &str) -> Result<Option<Bytes>, Failure> {
        self.store
            .get_secret(key)
            .map(|v| v.map(Zeroizing::new))
            .map_err(|_| UNAVAILABLE)
    }
    fn provision(&self, logger: &Logger, key: &str) -> Result<Bytes, Failure> {
        let secret = issue()?;
        let mut pass = password(&secret);
        let mut note = wide("Amaterasu managed multiseat player");
        for attempt in 0..7 {
            let name = candidate(&self.label, &self.id, attempt);
            let mut username = wide(&name);
            let info = USER_INFO_1 {
                usri1_name: username.as_mut_ptr(),
                usri1_password: pass.as_mut_ptr(),
                usri1_priv: USER_PRIV_USER,
                usri1_comment: note.as_mut_ptr(),
                usri1_flags: UF_SCRIPT | UF_NORMAL_ACCOUNT | UF_DONT_EXPIRE_PASSWD,
                ..Default::default()
            };
            // SAFETY: all fields are initialized or explicitly null. NetUserAdd
            // is a local create-only operation. Never change an existing user.
            let status = unsafe { NetUserAdd(null(), 1, (&raw const info).cast(), null_mut()) };
            if status == NERR_UserExists || status == NERR_GroupExists {
                if let Some(v) = self.load(key)? {
                    return Ok(v);
                }
                continue;
            }
            if status != 0 {
                return Err(NOT_READY);
            }
            let sid = account(&name).inspect_err(|_| {
                let _ = logger.log_warning(
                    "Player account verification failed",
                    "The new local account did not resolve to a Windows SID",
                    "The account is not used. Review the unbound standard account before retrying",
                );
            })?;
            let mut bytes = Zeroizing::new(Vec::with_capacity(72 + SECRET + name.len()));
            bytes.extend_from_slice(&sid);
            bytes.extend_from_slice(&secret);
            bytes.extend_from_slice(name.as_bytes());
            // Cross-host compare/exchange elects a single binding even when
            // two endpoints see the same pairing for the first time.
            match self.store.compare_exchange_secret(key, None, Some(&bytes)) {
                Ok(()) => return Ok(bytes),
                Err(failure) => {
                    // A failed confirmation can still mean the write committed.
                    // Never remove a possibly published account on a read error.
                    let saved = self.load(key).inspect_err(|_| {
                        let _ = logger.log_warning(
                            "Player binding confirmation failed",
                            "Protected storage could not confirm whether the new account was saved",
                            "The account is preserved for recovery. The game will not start",
                        );
                    })?;
                    if saved.as_deref() == Some(&*bytes) {
                        return Ok(bytes);
                    }
                    // Only roll back our still-unpublished, never-started SID.
                    if account(&name) != Ok(sid)
                        || unsafe { NetUserDel(null(), username.as_ptr()) } != 0
                    {
                        let _ = logger.log_warning(
                            "Player account cleanup incomplete",
                            "Windows could not confirm removal of the unbound new account",
                            "The unused account may require administrator review",
                        );
                    }
                    return match (failure, saved) {
                        (StateError::Conflict, Some(v)) => Ok(v),
                        _ => Err(UNAVAILABLE),
                    };
                }
            }
        }
        Err("All generated player names are already in use")
    }
    fn resolve(&self, logger: &Logger) -> Result<Bytes, Failure> {
        if !valid_id(&self.id) || crate::profile_capability().is_none() {
            return Err(NOT_READY);
        }
        let key = format!("players/v1/{}", self.id);
        let binding = match self.load(&key)? {
            Some(bytes) => bytes,
            None if self.console || self.sid.get().is_none() => self.provision(logger, &key)?,
            None => return Err(BAD),
        };
        let user = verified(&binding, account)?;
        if !self.console {
            self.bind(user.sid)?;
        }
        Ok(binding)
    }
    fn bind(&self, sid: Sid) -> Result<(), Failure> {
        if *self.sid.get_or_init(|| sid) != sid {
            return Err(BAD);
        }
        Ok(())
    }
    /// Verify the account that runs this player's console games.
    fn identify(&self, logger: &Logger) -> Result<(), Failure> {
        if !self.console {
            return self.resolve(logger).map(drop);
        }
        self.bind(console_user()?)?;
        // Isolated desktops sign in with the paired account. Keep creating it
        // on the first launch, but a console game does not depend on it.
        if let Err(reason) = self.resolve(logger) {
            let _ = logger.log_warning(
                "Isolated desktop account unavailable",
                reason,
                "This game opens as the signed-in user. Isolated sessions need the account",
            );
        }
        Ok(())
    }
    fn worker(&self, logger: &Logger, id: &str) -> Result<OwnedHandle, Failure> {
        if id.len() != 32 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(NO_WORKER);
        }
        let path = std::env::current_exe()
            .map_err(|_| NO_WORKER)?
            .with_file_name("Amaterasu-Worker.ps1");
        if !path.is_file() {
            return Err("Install the matching Amaterasu desktop worker beside the Windows host");
        }
        let mut system = [0u16; 1024];
        // SAFETY: only the system PowerShell executable and the packaged
        // worker are selectable. The profile's environment is built by Windows.
        let n = unsafe { GetSystemDirectoryW(system.as_mut_ptr(), system.len() as u32) } as usize;
        if n == 0 || n >= system.len() {
            return Err(NO_WORKER);
        }
        let exe = format!(
            r"{}\WindowsPowerShell\v1.0\powershell.exe",
            String::from_utf16(&system[..n]).map_err(|_| NO_WORKER)?
        );
        let mut line: Vec<u16> =
            format!(r#""{exe}" -NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy RemoteSigned -File ""#)
                .encode_utf16()
                .collect();
        line.extend(path.as_os_str().encode_wide());
        line.extend(format!(r#"" -WorkerId {id}"#).encode_utf16().chain([0]));
        if line.len() > 1024 {
            return Err(NO_WORKER);
        }
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut child = PROCESS_INFORMATION::default();
        let (sid, ok) = if self.console {
            self.identify(logger)?;
            let sid = *self.sid.get().ok_or(NO_CONSOLE)?;
            let token = shell_token(&sid)?;
            // SAFETY: the signed-in user's own standard token and loaded
            // profile. Windows builds the environment from that token.
            let ok = unsafe {
                CreateProcessWithTokenW(
                    token.as_raw_handle(),
                    0,
                    wide(&exe).as_ptr(),
                    line.as_mut_ptr(),
                    CREATE_NO_WINDOW | CREATE_SUSPENDED,
                    null(),
                    system.as_ptr(),
                    &startup,
                    &mut child,
                )
            };
            (sid, ok)
        } else {
            let bytes = self.resolve(logger)?;
            let user = parse(&bytes)?;
            let username = wide(user.name);
            let secret = password(user.password);
            // SAFETY: local managed account, freshly validated SID. No command
            // is delivered before the host has bound the job and pipe peer.
            let ok = unsafe {
                CreateProcessWithLogonW(
                    username.as_ptr(),
                    w!("."),
                    secret.as_ptr(),
                    LOGON_WITH_PROFILE,
                    wide(&exe).as_ptr(),
                    line.as_mut_ptr(),
                    CREATE_NO_WINDOW | CREATE_SUSPENDED,
                    null(),
                    system.as_ptr(),
                    &startup,
                    &mut child,
                )
            };
            (user.sid, ok)
        };
        if ok == 0 {
            return Err(NO_WORKER);
        }
        let process = unsafe { OwnedHandle::from_raw_handle(child.hProcess) };
        let thread = unsafe { OwnedHandle::from_raw_handle(child.hThread) };
        if !standard_worker(&process, &sid)
            || unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX
        {
            if unsafe { TerminateProcess(process.as_raw_handle(), 1) } == 0 {
                let _ = logger.log_warning(
                    "Player worker cleanup incomplete",
                    "Windows could not close the suspended worker",
                    "No game command was sent",
                );
            }
            return Err(NO_WORKER);
        }
        Ok(process)
    }
}

fn standard_worker(process: &OwnedHandle, sid: &Sid) -> bool {
    let handle = process.as_raw_handle();
    let mut token = null_mut();
    let mut session = 0;
    let mut host_session = 0;
    // SAFETY: query only the new suspended process this plugin owns.
    unsafe {
        if ProcessIdToSessionId(GetProcessId(handle), &mut session) == 0
            || ProcessIdToSessionId(std::process::id(), &mut host_session) == 0
            || session == 0
            || session != host_session
            || crate::seat_capability().is_none()
            || !crate::pacing::matches_player(handle, sid)
            || OpenProcessToken(handle, TOKEN_QUERY, &mut token) == 0
        {
            return false;
        }
        let token = OwnedHandle::from_raw_handle(token);
        let mut elevation = 0i32;
        let mut len = 0;
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevationType,
            (&raw mut elevation).cast(),
            4,
            &mut len,
        ) != 0
            && len == 4
            && (elevation == TokenElevationTypeDefault
                || (super::controller::enabled()
                    && elevation == windows_sys::Win32::Security::TokenElevationTypeLimited))
    }
}

struct Prepare(Arc<Player>);
impl StreamHooks for Prepare {
    fn application(&self, info: &StreamInfo, ctx: &ProviderContext) {
        if ctx.cancellation().is_cancelled() {
            return;
        }
        let player = self.0.clone();
        // Keep the same controller reservation across pause and resume.
        ctx.defer_cleanup({
            let keep = player.clone();
            move || {
                drop(keep);
                Ok(())
            }
        });
        if info.controller {
            match player.identify(ctx.logger()) {
                Ok(()) => player.pads.preparation().application(info, ctx),
                Err(reason) => {
                    let _ = ctx.logger().log_warning(
                        "Player controller preparation unavailable",
                        reason,
                        "No pad is assigned until the account is verified",
                    );
                }
            }
        }
    }
}

/// One cache per configured host. A weak entry never keeps a retired
/// application, driver, password, or profile alive.
pub fn desktops(store: Store, reader: Reader) -> ClientDesktopFactory {
    let players = Mutex::new(BTreeMap::<String, Weak<Player>>::new());
    Arc::new(move |id, label| {
        let player = {
            let mut map = players.lock().unwrap_or_else(|e| e.into_inner());
            map.retain(|_, v| v.strong_count() > 0);
            map.get(id).and_then(Weak::upgrade).unwrap_or_else(|| {
                let player = Arc::new(Player::new(id, label, store.clone()));
                map.insert(id.into(), Arc::downgrade(&player));
                player
            })
        };
        let sid = player.sid.clone();
        ClientDesktop {
            preparation: Arc::new(Prepare(player.clone())),
            gamepads: Arc::new(player.pads.clone()),
            limiter: crate::registration::limiter_for(reader.clone(), move || {
                let account = sid.get().copied().ok_or(BAD)?;
                Ok(crate::pacing::Owner::Profile {
                    account,
                    secondary: false,
                })
            }),
            worker: Arc::new(move |logger, id| {
                player.worker(logger, id).map_err(|reason| {
                    let _ = logger.log_warning(
                        "Managed player launch unavailable",
                        reason,
                        "No command is sent to the desktop user or the host",
                    );
                    io::Error::other(reason)
                })
            }),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use vibeshine_sdk::state::StateResult;

    struct Unavailable(AtomicUsize);
    impl ProtectedStateStore for Unavailable {
        fn get_secret(&self, _: &str) -> StateResult<Option<Vec<u8>>> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Err(StateError::Unavailable)
        }
        fn compare_exchange_secret(
            &self,
            _: &str,
            _: Option<&[u8]>,
            _: Option<&[u8]>,
        ) -> StateResult<()> {
            panic!("cannot provision when the vault is unavailable")
        }
    }
    #[test]
    fn binding_is_lazy_and_invalid_worker_ids_cannot_provision() {
        let store = Arc::new(Unavailable(AtomicUsize::new(0)));
        let factory = desktops(
            store.clone(),
            Reader::new(|| panic!("no limiter requested")),
        );
        let d = factory("acafa1af-7822-8234-8045-95f93a900000", "../bad name");
        let logger = Logger::new(|_| Err(io::Error::other("sink unavailable")));
        assert!((d.worker)(&logger, "bogus").is_err());
        assert_eq!(store.0.load(Ordering::Relaxed), 0);
        let profile = Player::new("bad", "user", store.clone());
        assert_eq!(profile.load("players/v1/invalid").unwrap_err(), UNAVAILABLE);
        assert_eq!(store.0.load(Ordering::Relaxed), 1);
        assert!(profile.sid.get().is_none());
    }
}
