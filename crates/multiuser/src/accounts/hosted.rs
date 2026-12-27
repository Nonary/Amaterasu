//! Run a managed desktop's games as the console user. The paired service account
//! signs in to the desktop and keeps its shell, so nobody enters a password. A
//! one-shot SYSTEM task gives the console user a separate passwordless logon
//! there, and starts the streaming worker with it. Every game the worker opens
//! inherits that identity and profile. It carries the managed desktop's
//! logon SID, which the console's programs lack, for controller access rules.
//!
//! Windows ties the shell to the account that signed in, so programs opened
//! from the taskbar or Start menu run as the service account.
#![allow(unsafe_code)]
use super::Sid;
use crate::windows::{account, sid_text};
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{
            GetLastError, HANDLE, HANDLE_FLAG_INHERIT, LUID, LocalFree, SetHandleInformation,
            WAIT_TIMEOUT,
        },
        Security::{Authentication::Identity::*, Authorization::*, *},
        System::{
            Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
            Memory::{FILE_MAP_READ, OpenFileMappingW},
            RemoteDesktop::{
                ProcessIdToSessionId, WTS_CURRENT_SERVER_HANDLE, WTSDomainName, WTSFreeMemory,
                WTSGetActiveConsoleSessionId, WTSQuerySessionInformationW, WTSQueryUserToken,
                WTSUserName,
            },
            StationsAndDesktops::*,
            Threading::*,
        },
    },
    core::{PCWSTR, w},
};

pub(crate) const STEAM_IPC: &str = "steam_master_ipc_name_override";
const COMMAND: &str = "managed-logon";
const LOST: &str = "The desktop logon could not be verified";
const SIGN_IN: Duration = Duration::from_secs(35);

/// Exit codes of the helper. ManagedSeatController.cs logs the number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
enum Stage {
    Request = 40,
    Desktops,
    Privileges,
    Desktop,
    SignIn,
    Logon,
    Token,
    Access,
    Worker,
}

/// Everything here comes from the elevated controller. No client, command or
/// path is accepted: only this executable and its sibling host can start.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Request {
    seat: u32,
    pipe: String,
    parent: u32,
    vhf: bool,
}
impl Request {
    fn parse(fields: &[String]) -> Option<Self> {
        let [seat, pipe, parent, pads] = fields else {
            return None;
        };
        let tag = pipe.strip_prefix("AmaterasuSeat-")?;
        if tag.len() != 32 || !tag.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        Some(Self {
            seat: seat
                .parse()
                .ok()
                .filter(|id| !matches!(*id, 0 | u32::MAX))?,
            pipe: pipe.clone(),
            parent: parent.parse().ok().filter(|id| *id != 0)?,
            vhf: match pads.as_str() {
                "vhf" => true,
                "private" => false,
                _ => return None,
            },
        })
    }
    fn arguments(&self, role: &str) -> String {
        let pads = if self.vhf { "vhf" } else { "private" };
        format!(
            "{COMMAND} {role} {} {} {} {pads}",
            self.seat, self.pipe, self.parent
        )
    }
    /// The console user, once both desktops and the controller check out.
    fn player(&self) -> Result<(Sid, String), Stage> {
        // SAFETY: the console ID query takes no pointers.
        let console = unsafe { WTSGetActiveConsoleSessionId() };
        let (player, name) = signed_in_user(console).ok_or(Stage::Desktops)?;
        let (seat, _) = signed_in_user(self.seat).ok_or(Stage::Desktops)?;
        let mut session = 0;
        // SAFETY: pins the controller process for both identity checks.
        let owned = unsafe {
            let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, self.parent);
            let parent = owned(raw).ok_or(Stage::Desktops)?;
            ProcessIdToSessionId(self.parent, &mut session) != 0
                && session == console
                && crate::pacing::matches_player(parent.as_raw_handle(), &player)
        };
        if !owned || console == self.seat || player == seat || !crate::pacing::connected(self.seat)
        {
            return Err(Stage::Desktops);
        }
        Ok((player, name))
    }
}

/// Steam's own setting for the client a game connects to. Steam names that
/// client's objects inside one Windows session, so a game on this desktop
/// cannot find the console's client without it. Both run as the same user.
/// Without a client there, Steam keeps its default and may start here.
fn console_steam() -> Option<(&'static str, String)> {
    // SAFETY: the console ID query takes no pointers.
    let name = steam_client(unsafe { WTSGetActiveConsoleSessionId() });
    let section = wide(&format!("{name}_SharedMemFile"));
    // SAFETY: opens an existing section by terminated name. It is never mapped.
    owned(unsafe { OpenFileMappingW(FILE_MAP_READ, 0, section.as_ptr()) })?;
    Some((STEAM_IPC, name))
}
fn steam_client(session: u32) -> String {
    format!(r"Session\{session}\Steam3Master")
}

/// Copy a Windows environment block and add one setting the user has not made.
///
/// # Safety
/// `env` must be a readable double-NUL-terminated block.
unsafe fn extended(env: *const u16, extra: Option<(&str, String)>) -> Vec<u16> {
    let mut block = Vec::new();
    let mut present = false;
    let mut cursor = env;
    // SAFETY: the caller guarantees termination of each entry and the block.
    unsafe {
        while *cursor != 0 {
            let len = (0..).take_while(|i| *cursor.add(*i) != 0).count();
            let entry = std::slice::from_raw_parts(cursor, len);
            if let Some((name, _)) = &extra {
                present |= String::from_utf16_lossy(entry)
                    .split_once('=')
                    .is_some_and(|(key, _)| key.eq_ignore_ascii_case(name));
            }
            block.extend_from_slice(entry);
            block.push(0);
            cursor = cursor.add(len + 1);
        }
    }
    if let Some((name, value)) = extra.filter(|_| !present) {
        block.extend(wide(&format!("{name}={value}")));
    }
    block.push(0);
    block
}

fn signed_in_user(session: u32) -> Option<(Sid, String)> {
    let read = |kind| {
        let (mut raw, mut size) = (null_mut(), 0);
        // SAFETY: WTS returns one terminated string, copied before release.
        unsafe {
            if WTSQuerySessionInformationW(
                WTS_CURRENT_SERVER_HANDLE,
                session,
                kind,
                &mut raw,
                &mut size,
            ) == 0
                || raw.is_null()
            {
                return None;
            }
            let chars = std::slice::from_raw_parts(raw, size as usize / 2);
            let end = chars.iter().position(|c| *c == 0).unwrap_or(chars.len());
            let text = String::from_utf16(&chars[..end]).ok();
            WTSFreeMemory(raw.cast());
            text.filter(|t| !t.is_empty())
        }
    };
    let (name, domain) = (read(WTSUserName)?, read(WTSDomainName)?);
    let machine = std::env::var("COMPUTERNAME").ok()?;
    if !domain.eq_ignore_ascii_case(&machine) {
        return None;
    }
    Some((account(&name).ok()?, name))
}

/// Entry point for the task and for its child on the managed desktop, both
/// running the plugin's amaterasu-seat.exe.
pub fn helper(args: &[String]) -> Option<i32> {
    let [command, role, fields @ ..] = args else {
        return None;
    };
    if command != COMMAND {
        return None;
    }
    let result = (|| {
        let request = Request::parse(fields).ok_or(Stage::Request)?;
        for name in [SE_ASSIGNPRIMARYTOKEN, SE_INCREASE_QUOTA, SE_TCB] {
            enable(name).ok_or(Stage::Privileges)?;
        }
        match role.as_str() {
            "task" => enter(&request),
            "seat" => host(&request),
            _ => Err(Stage::Request),
        }
    })();
    Some(result.map_or_else(|stage| stage as i32, |()| 0))
}

const SE_ASSIGNPRIMARYTOKEN: PCWSTR = w!("SeAssignPrimaryTokenPrivilege");
const SE_INCREASE_QUOTA: PCWSTR = w!("SeIncreaseQuotaPrivilege");
const SE_TCB: PCWSTR = w!("SeTcbPrivilege");

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
fn owned(raw: HANDLE) -> Option<OwnedHandle> {
    // SAFETY: callers pass a handle Windows just returned to them alone.
    (!raw.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(raw) })
}
fn own_token(access: u32) -> Option<OwnedHandle> {
    let mut raw = null_mut();
    // SAFETY: opens only this process and returns a new handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut raw) } == 0 {
        return None;
    }
    owned(raw)
}
fn enable(name: PCWSTR) -> Option<()> {
    let token = own_token(TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY)?;
    let mut luid = LUID::default();
    // SAFETY: a static name and one fully initialized privilege. Adjust
    // succeeds without assigning, so the last error is the real answer.
    unsafe {
        if LookupPrivilegeValueW(null(), name, &mut luid) == 0 {
            return None;
        }
        let state = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        (AdjustTokenPrivileges(token.as_raw_handle(), 0, &state, 0, null_mut(), null_mut()) != 0
            && GetLastError() == 0)
            .then_some(())
    }
}
fn set<T>(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS, value: &T) -> Option<()> {
    // SAFETY: each caller pairs the class with its documented structure.
    (unsafe {
        SetTokenInformation(
            token.as_raw_handle(),
            class,
            (value as *const T).cast(),
            size_of::<T>() as u32,
        )
    } != 0)
        .then_some(())
}

struct Child {
    process: OwnedHandle,
    thread: OwnedHandle,
}
impl Child {
    /// Create suspended on the interactive desktop of the token's session.
    fn create(
        token: &OwnedHandle,
        exe: &str,
        line: &str,
        env: *const core::ffi::c_void,
        flags: u32,
        log: Option<&std::fs::File>,
    ) -> Option<Self> {
        let folder = wide(Path::new(exe).parent()?.to_str()?);
        let mut desktop = wide(r"winsta0\default");
        let mut startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: desktop.as_mut_ptr(),
            ..Default::default()
        };
        if let Some(log) = log {
            startup.dwFlags = STARTF_USESTDHANDLES;
            startup.hStdOutput = log.as_raw_handle();
            startup.hStdError = log.as_raw_handle();
        }
        let mut child = PROCESS_INFORMATION::default();
        // SAFETY: all strings are terminated and live for the call. The
        // environment is null or a Unicode block. This helper was started
        // without inherited handles, so only the log can be inherited.
        if unsafe {
            CreateProcessAsUserW(
                token.as_raw_handle(),
                wide(exe).as_ptr(),
                wide(line).as_mut_ptr(),
                null(),
                null(),
                log.is_some().into(),
                CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | flags,
                env,
                folder.as_ptr(),
                &startup,
                &mut child,
            )
        } == 0
        {
            return None;
        }
        Some(Self {
            process: owned(child.hProcess)?,
            thread: owned(child.hThread)?,
        })
    }
    fn resume(&self) -> bool {
        // SAFETY: resumes only the suspended main thread this helper created.
        unsafe { ResumeThread(self.thread.as_raw_handle()) != u32::MAX }
    }
    fn abandon(&self) {
        // SAFETY: ends only the process created above, before it is announced.
        unsafe { TerminateProcess(self.process.as_raw_handle(), 1) };
    }
}

/// Session 0: continue as SYSTEM on the managed desktop, whose window station
/// and logon screen are not reachable from here.
fn enter(request: &Request) -> Result<(), Stage> {
    request.player()?;
    let child = (|| {
        let own = own_token(TOKEN_ALL_ACCESS)?;
        let mut raw = null_mut();
        // SAFETY: duplicates only this process's own primary token.
        if unsafe {
            DuplicateTokenEx(
                own.as_raw_handle(),
                TOKEN_ALL_ACCESS,
                null(),
                SecurityImpersonation,
                TokenPrimary,
                &mut raw,
            )
        } == 0
        {
            return None;
        }
        let token = owned(raw)?;
        set(&token, TokenSessionId, &request.seat)?;
        let exe = std::env::current_exe().ok()?;
        let exe = exe.to_str()?;
        let line = format!(r#""{exe}" {}"#, request.arguments("seat"));
        Child::create(&token, exe, &line, null(), CREATE_NO_WINDOW, None)
    })()
    .ok_or(Stage::Desktop)?;
    let mut code = 0;
    // SAFETY: waits on and reads the owned child. Signing out of the managed
    // desktop also ends it.
    unsafe {
        if !child.resume() || WaitForSingleObject(child.process.as_raw_handle(), 50_000) != 0 {
            child.abandon();
            return Err(Stage::Desktop);
        }
        GetExitCodeProcess(child.process.as_raw_handle(), &mut code);
    }
    match code {
        0 => Ok(()),
        // Pass the child's own stage through unchanged.
        40..=48 => std::process::exit(code as i32),
        _ => Err(Stage::Desktop),
    }
}

/// Managed desktop: create the logon and start the worker.
fn host(request: &Request) -> Result<(), Stage> {
    let mut session = 0;
    // SAFETY: queries only this process.
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } == 0
        || session != request.seat
    {
        return Err(Stage::Desktop);
    }
    wait_for(SIGN_IN, Duration::from_secs(1), unlocked).ok_or(Stage::SignIn)?;
    // Sign-in took a while. Check both desktops again before the logon.
    let (player, name) = request.player()?;
    // Like "Run as different user", the new logon carries this desktop's own
    // logon SID. Windows uses it to admit programs to the session's objects.
    let logon = desktop_logon(session).ok_or(Stage::Access)?;
    let token = limited(player_logon(&player, logon)?, &player, session)?;
    if token_logon(&token) != Ok(logon) {
        return Err(Stage::Token);
    }
    let exe = std::env::current_exe()
        .and_then(|path| streaming_seat_helpers::worker_for_helper(&path))
        .map_err(|_| Stage::Worker)?;
    let exe = exe.to_str().ok_or(Stage::Worker)?;
    let command = if request.vhf {
        "managed-worker-vhf"
    } else {
        "managed-worker"
    };
    let line = format!(
        r#""{exe}" {command} {} {} "{name}" {}"#,
        request.pipe, request.seat, request.parent
    );
    start(&token, &player, logon, exe, &line, CREATE_NO_WINDOW).ok_or(Stage::Worker)?;
    Ok(())
}

/// Repeat until a result has held for the whole settling time.
fn wait_for<T>(
    limit: Duration,
    settle: Duration,
    mut check: impl FnMut() -> Option<T>,
) -> Option<T> {
    let start = Instant::now();
    let mut since = None;
    while start.elapsed() < limit {
        match check() {
            None => since = None,
            Some(value) if since.get_or_insert_with(Instant::now).elapsed() >= settle => {
                return Some(value);
            }
            Some(_) => (),
        }
        thread::sleep(Duration::from_millis(100));
    }
    None
}

/// Whether this desktop accepts input. The logon screen holds it for several
/// seconds of a first sign-in.
fn unlocked() -> Option<()> {
    // SAFETY: read-only query of the current input desktop's name.
    unsafe {
        let input = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if input.is_null() {
            return None;
        }
        let (mut name, mut size) = ([0u16; 32], 0);
        let named = GetUserObjectInformationW(
            input,
            UOI_NAME,
            name.as_mut_ptr().cast(),
            size_of_val(&name) as u32,
            &mut size,
        ) != 0;
        CloseDesktop(input);
        (named
            && String::from_utf16_lossy(&name)
                .trim_end_matches('\0')
                .eq_ignore_ascii_case("default"))
        .then_some(())
    }
}

/// The logon SID Winlogon created for the account signed in to this desktop.
fn desktop_logon(session: u32) -> Option<[u32; 2]> {
    let mut raw = null_mut();
    // SAFETY: returns a new token handle for this helper's own session.
    if unsafe { WTSQueryUserToken(session, &mut raw) } == 0 {
        return None;
    }
    token_logon(&owned(raw)?).ok()
}

fn token_logon(query: &OwnedHandle) -> Result<[u32; 2], &'static str> {
    let mut storage = [0u64; 16];
    let mut got = 0;
    // SAFETY: the group and S-1-5-5-X-Y SID must both fit in this aligned,
    // owned buffer.
    unsafe {
        if GetTokenInformation(
            query.as_raw_handle(),
            TokenLogonSid,
            storage.as_mut_ptr().cast(),
            size_of_val(&storage) as u32,
            &mut got,
        ) == 0
            || (got as usize) < size_of::<TOKEN_GROUPS>()
            || got as usize > size_of_val(&storage)
        {
            return Err(LOST);
        }
        let groups = &*storage.as_ptr().cast::<TOKEN_GROUPS>();
        let p = groups.Groups[0].Sid.cast::<u8>();
        let offset = (p as usize)
            .checked_sub(storage.as_ptr() as usize)
            .ok_or(LOST)?;
        if groups.GroupCount != 1
            || offset > got as usize - 20
            || groups.Groups[0].Attributes & 0xc0000000 != 0xc0000000
        {
            return Err(LOST);
        }
        let bytes = std::slice::from_raw_parts(p, 20);
        if bytes[..12] != [1, 3, 0, 0, 0, 0, 0, 5, 5, 0, 0, 0] {
            return Err(LOST);
        }
        Ok([
            u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
            u32::from_le_bytes(bytes[16..].try_into().unwrap()),
        ])
    }
}

/// TOKEN_GROUPS with room for exactly the three entries below.
#[repr(C)]
struct LocalGroups {
    count: u32,
    groups: [SID_AND_ATTRIBUTES; 3],
}
/// S-1-5-5-X-Y
fn logon_sid([high, low]: [u32; 2]) -> [u8; 20] {
    let mut sid = [1u8, 3, 0, 0, 0, 0, 0, 5, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    sid[12..16].copy_from_slice(&high.to_le_bytes());
    sid[16..].copy_from_slice(&low.to_le_bytes());
    sid
}

/// A new batch logon of one local account. It has no password, so it carries
/// no network credentials and is confined to this computer.
fn player_logon(player: &Sid, logon: [u32; 2]) -> Result<OwnedHandle, Stage> {
    let (mut name, mut domain) = ([0u16; 257], [0u16; 257]);
    let (mut name_len, mut domain_len, mut kind) = (257, 257, 0);
    // SAFETY: the account buffer holds a validated SID after its length, and
    // both outputs are sized in characters.
    if unsafe {
        LookupAccountSidW(
            null(),
            player[4..].as_ptr().cast_mut().cast(),
            name.as_mut_ptr(),
            &mut name_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut kind,
        )
    } == 0
        || !std::env::var("COMPUTERNAME").is_ok_and(|local| {
            String::from_utf16_lossy(&domain[..domain_len as usize]).eq_ignore_ascii_case(&local)
        })
    {
        return Err(Stage::Logon);
    }
    // The strings follow the request in one buffer, as LSA requires.
    let head = size_of::<MSV1_0_S4U_LOGON>();
    let sizes = [name_len as usize * 2, domain_len as usize * 2];
    let total = head + sizes[0] + sizes[1];
    let mut buffer = vec![0u64; total.div_ceil(8)];
    let base = buffer.as_mut_ptr().cast::<u8>();
    let text = |b: &mut [u8]| LSA_STRING {
        Length: b.len() as u16,
        MaximumLength: b.len() as u16,
        Buffer: b.as_mut_ptr().cast(),
    };
    let mut origin = *b"Amaterasu";
    let mut package_name = *b"MICROSOFT_AUTHENTICATION_PACKAGE_V1_0";
    let origin = text(&mut origin);
    let package_name = text(&mut package_name);
    let source = TOKEN_SOURCE {
        SourceName: b"Amatrasu".map(|c| c as _),
        SourceIdentifier: LUID::default(),
    };
    // SAFETY: every pointer refers to a live local or to the request buffer,
    // which is aligned and holds both strings. LSA allocations are released.
    unsafe {
        let user = base.add(head);
        let machine = user.add(sizes[0]);
        std::ptr::copy_nonoverlapping(name.as_ptr().cast(), user, sizes[0]);
        std::ptr::copy_nonoverlapping(domain.as_ptr().cast(), machine, sizes[1]);
        let string = |p: *mut u8, n: usize| LSA_UNICODE_STRING {
            Length: n as u16,
            MaximumLength: n as u16,
            Buffer: p.cast(),
        };
        base.cast::<MSV1_0_S4U_LOGON>().write(MSV1_0_S4U_LOGON {
            MessageType: MsV1_0S4ULogon,
            Flags: 0,
            UserPrincipalName: string(user, sizes[0]),
            DomainName: string(machine, sizes[1]),
        });
        let (mut lsa, mut mode, mut package) = (null_mut(), 0, 0);
        if LsaRegisterLogonProcess(&origin, &mut lsa, &mut mode) != 0 {
            return Err(Stage::Privileges);
        }
        // The Windows shell and many services admit S-1-5-4 (INTERACTIVE), not
        // a batch logon. This logon does own an interactive desktop. With any
        // extra group LSA leaves the logon SID to the caller, as Winlogon does.
        // It is also a remote desktop. The display service admits only S-1-5-14
        // (REMOTE INTERACTIVE LOGON) to that desktop's own monitor.
        let mut interactive = [1u8, 1, 0, 0, 0, 0, 0, 5, 4, 0, 0, 0];
        let mut remote = [1u8, 1, 0, 0, 0, 0, 0, 5, 14, 0, 0, 0];
        let mut session = logon_sid(logon);
        let extra = LocalGroups {
            count: 3,
            groups: [
                SID_AND_ATTRIBUTES {
                    Sid: session.as_mut_ptr().cast(),
                    Attributes: 0xc000_0007, // logon ID, mandatory and enabled
                },
                SID_AND_ATTRIBUTES {
                    Sid: interactive.as_mut_ptr().cast(),
                    Attributes: 7, // mandatory, enabled by default, enabled
                },
                SID_AND_ATTRIBUTES {
                    Sid: remote.as_mut_ptr().cast(),
                    Attributes: 7,
                },
            ],
        };
        let (mut profile, mut profile_len) = (null_mut(), 0);
        let (mut id, mut raw, mut sub) = (LUID::default(), null_mut(), 0);
        let mut quotas = std::mem::zeroed();
        let status = match LsaLookupAuthenticationPackage(lsa, &package_name, &mut package) {
            0 => LsaLogonUser(
                lsa,
                &origin,
                SECURITY_LOGON_TYPE::Batch,
                package,
                base.cast(),
                total as u32,
                (&raw const extra).cast(),
                &source,
                &mut profile,
                &mut profile_len,
                &mut id,
                &mut raw,
                &mut quotas,
                &mut sub,
            ),
            failed => failed,
        };
        if !profile.is_null() {
            LsaFreeReturnBuffer(profile);
        }
        LsaDeregisterLogonProcess(lsa);
        if status != 0 {
            return Err(Stage::Logon);
        }
        owned(raw).ok_or(Stage::Logon)
    }
}

struct Descriptor(PSECURITY_DESCRIPTOR);
impl Descriptor {
    fn new(sddl: &str) -> Option<Self> {
        let mut raw = null_mut();
        // SAFETY: a terminated string. The LocalAlloc result is owned here.
        (unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(sddl).as_ptr(),
                SDDL_REVISION_1,
                &mut raw,
                null_mut(),
            )
        } != 0)
            .then_some(Self(raw))
    }
    fn dacl(&self) -> Option<*mut ACL> {
        let (mut present, mut defaulted, mut acl) = (0, 0, null_mut());
        // SAFETY: the result points into this live descriptor.
        (unsafe { GetSecurityDescriptorDacl(self.0, &mut present, &mut acl, &mut defaulted) } != 0
            && present != 0
            && !acl.is_null())
        .then_some(acl)
    }
}
impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by Windows for this value alone.
        unsafe { LocalFree(self.0) };
    }
}
fn access(player: &Sid) -> Option<Descriptor> {
    let sid = sid_text(player).ok()?;
    Descriptor::new(&format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{sid})"))
}

/// An S4U logon of an administrator is elevated. Give the game the standard
/// medium-integrity token the player's own desktop applications have.
fn limited(full: OwnedHandle, player: &Sid, seat: u32) -> Result<OwnedHandle, Stage> {
    (|| {
        let mut raw = null_mut();
        // SAFETY: filters the owned logon token into a new handle.
        if unsafe {
            CreateRestrictedToken(
                full.as_raw_handle(),
                LUA_TOKEN,
                0,
                null(),
                0,
                null(),
                0,
                null(),
                &mut raw,
            )
        } == 0
        {
            return None;
        }
        let token = owned(raw)?;
        // S-1-16-8192, the medium mandatory level.
        let mut medium = [1u8, 1, 0, 0, 0, 0, 0, 16, 0, 0x20, 0, 0];
        let mut label = TOKEN_MANDATORY_LABEL::default();
        label.Label.Sid = medium.as_mut_ptr().cast();
        label.Label.Attributes = 0x20; // SE_GROUP_INTEGRITY
        set(&token, TokenIntegrityLevel, &label)?;
        set(
            &token,
            TokenOwner,
            &TOKEN_OWNER {
                Owner: player[4..].as_ptr().cast_mut().cast(),
            },
        )?;
        let rules = access(player)?;
        set(
            &token,
            TokenDefaultDacl,
            &TOKEN_DEFAULT_DACL {
                DefaultDacl: rules.dacl()?,
            },
        )?;
        set(&token, TokenSessionId, &seat)?;
        Some(token)
    })()
    .ok_or(Stage::Token)
}

/// The worker has no console. Keep its warnings, and those of the previous
/// desktop, in the player's own profile. Impersonation makes Windows apply the
/// player's file access, so this helper never writes with its own rights.
fn worker_log(token: &OwnedHandle, env: *const core::ffi::c_void) -> Option<std::fs::File> {
    let mut cursor = env.cast::<u16>();
    // SAFETY: Windows supplied this double-NUL-terminated block.
    let folder = unsafe {
        loop {
            let len = (0..).find(|i| *cursor.add(*i) == 0)?;
            if len == 0 {
                return None;
            }
            let entry = String::from_utf16_lossy(std::slice::from_raw_parts(cursor, len));
            if let Some((name, value)) = entry.split_once('=')
                && name.eq_ignore_ascii_case("LOCALAPPDATA")
            {
                break Path::new(value).join("Amaterasu");
            }
            cursor = cursor.add(len + 1);
        }
    };
    // SAFETY: this thread returns to its own identity before continuing.
    if unsafe { ImpersonateLoggedOnUser(token.as_raw_handle()) } == 0 {
        return None;
    }
    let file = (|| {
        std::fs::create_dir_all(&folder)?;
        let path = folder.join("isolated-desktop.log");
        let _ = std::fs::rename(&path, folder.join("isolated-desktop.previous.log"));
        std::fs::File::create(path)
    })();
    // SAFETY: a helper that cannot drop the borrowed identity must not go on.
    if unsafe { RevertToSelf() } == 0 {
        std::process::exit(Stage::Worker as i32);
    }
    let file = file.ok()?;
    // SAFETY: marks only this owned handle for the one child created next.
    (unsafe {
        SetHandleInformation(
            file.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    } != 0)
        .then_some(file)
}

/// Start one program with the player's own environment. Its token admits the
/// player, so the console host can verify the logon later.
fn start(
    token: &OwnedHandle,
    player: &Sid,
    logon: [u32; 2],
    exe: &str,
    line: &str,
    flags: u32,
) -> Option<Child> {
    let mut env = null_mut();
    // SAFETY: Windows builds the player's own block, with nothing from this
    // process. It is released after the program copies it.
    let child = unsafe {
        if CreateEnvironmentBlock(&mut env, token.as_raw_handle(), 0) == 0 {
            return None;
        }
        let child = {
            let log = worker_log(token, env);
            let block = extended(env.cast(), console_steam());
            Child::create(token, exe, line, block.as_ptr().cast(), flags, log.as_ref())
        };
        DestroyEnvironmentBlock(env);
        child?
    };
    let ready = (|| {
        let mut raw = null_mut();
        let rules = access(player)?;
        // SAFETY: the suspended child is pinned and owned by this helper.
        unsafe {
            if OpenProcessToken(
                child.process.as_raw_handle(),
                TOKEN_QUERY | 0x40000, // WRITE_DAC
                &mut raw,
            ) == 0
            {
                return None;
            }
            let program = owned(raw)?;
            if SetKernelObjectSecurity(program.as_raw_handle(), DACL_SECURITY_INFORMATION, rules.0)
                == 0
                || token_logon(&program).ok()? != logon
            {
                return None;
            }
        }
        (crate::pacing::matches_player(child.process.as_raw_handle(), player) && child.resume())
            .then_some(())
    })();
    if ready.is_none() {
        child.abandon();
        return None;
    }
    Some(child)
}

/// Host side: identify the logon behind the worker the controller admitted.
/// It must be the player on that desktop and distinct from this process's own.
pub(super) fn worker_logon(pid: u32, seat: u32, player: &Sid) -> Result<String, &'static str> {
    let mut session = 0;
    let own = own_token(TOKEN_QUERY).ok_or(LOST)?;
    // SAFETY: pins the worker for each query. The token is only read.
    let token = unsafe {
        let process = owned(OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        ))
        .ok_or(LOST)?;
        let mut raw = null_mut();
        if ProcessIdToSessionId(pid, &mut session) == 0
            || session != seat
            || !crate::pacing::matches_player(process.as_raw_handle(), player)
            || OpenProcessToken(process.as_raw_handle(), TOKEN_QUERY, &mut raw) == 0
        {
            return Err(LOST);
        }
        let token = owned(raw).ok_or(LOST)?;
        if WaitForSingleObject(process.as_raw_handle(), 0) != WAIT_TIMEOUT {
            return Err(LOST);
        }
        token
    };
    let [high, low] = token_logon(&token)?;
    if [high, low] == token_logon(&own)? {
        return Err(LOST);
    }
    Ok(format!("S-1-5-5-{high}-{low}"))
}

#[test]
fn console_steam_client_is_added_once_and_keeps_the_players_own_setting() {
    let name = "steam_master_ipc_name_override";
    let extend = |entries: &[&str], extra| {
        let mut block: Vec<u16> = entries.iter().flat_map(|e| wide(e)).collect();
        block.push(0);
        // SAFETY: the block above ends with an empty entry.
        let result = unsafe { extended(block.as_ptr(), extra) };
        let text = String::from_utf16(&result).unwrap();
        text.strip_suffix("\0\0")
            .unwrap()
            .split('\0')
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(steam_client(1), r"Session\1\Steam3Master");
    let base = ["=C:=C:\\x", "USERPROFILE=C:\\u"];
    assert_eq!(extend(&base, None), base);
    assert_eq!(
        extend(&base, Some((name, steam_client(1)))),
        [
            base[0],
            base[1],
            r"steam_master_ipc_name_override=Session\1\Steam3Master"
        ]
    );
    let own = ["Steam_Master_IPC_Name_Override=mine"];
    assert_eq!(extend(&own, Some((name, steam_client(1)))), own);
}

#[test]
fn request_accepts_only_the_controller_fields() {
    let request = Request {
        seat: 7,
        pipe: format!("AmaterasuSeat-{}", "0a".repeat(16)),
        parent: 42,
        vhf: true,
    };
    let args =
        |r: &Request| -> Vec<String> { r.arguments("task").split(' ').map(Into::into).collect() };
    let good = args(&request);
    assert_eq!(Request::parse(&good[2..]), Some(request.clone()));
    for (index, bad) in [
        (2, "0"),
        (2, "x"),
        (3, "AmaterasuSeat-1"),
        (3, r"\\host\pipe\x"),
        (4, "0"),
        (5, "other"),
    ] {
        let mut fields = good.clone();
        fields[index] = bad.into();
        assert_eq!(Request::parse(&fields[2..]), None, "{bad}");
        assert_eq!(helper(&fields), Some(Stage::Request as i32));
    }
    assert_eq!(helper(&["serve".into(), "state.sqlite".into()]), None);
    assert_eq!(
        helper(&["managed-worker".into(), "a".into(), "1".into()]),
        None
    );
}

/// The console process has a logon of its own, so it can never stand in for a
/// managed worker, even for the same user.
#[test]
fn a_process_of_the_hosts_own_logon_is_not_a_managed_worker() {
    let player = account(&std::env::var("USERNAME").unwrap()).unwrap();
    let mut session = 0;
    // SAFETY: queries only this process.
    unsafe { ProcessIdToSessionId(std::process::id(), &mut session) };
    assert_eq!(
        worker_logon(std::process::id(), session, &player),
        Err(LOST)
    );
}
