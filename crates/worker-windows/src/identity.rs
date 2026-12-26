//! Only the user SID is durable. Isolated children get fresh AppContainer SIDs.
//! Resolve both profile functions before creating anything. Some compatibility
//! environments export CreateAppContainerProfile without its matching delete.
use super::{SystemLibrary, check, cleanup_warning, wide};
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{HANDLE, LocalFree},
        Security::{
            Authorization::ConvertSidToStringSidW,
            CreateRestrictedToken,
            Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom},
            DISABLE_MAX_PRIVILEGE, FreeSid, GetTokenInformation, IsValidSid, LUA_TOKEN, PSID,
            SID_AND_ATTRIBUTES, TOKEN_APPCONTAINER_INFORMATION, TOKEN_ASSIGN_PRIMARY,
            TOKEN_DUPLICATE, TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
            TOKEN_USER, TokenAppContainerSid, TokenCapabilities, TokenElevation,
            TokenIntegrityLevel, TokenIsAppContainer, TokenUser,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    },
    core::w,
};

fn sid_text(sid: PSID) -> io::Result<String> {
    if sid.is_null() || unsafe { IsValidSid(sid) } == 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut text = null_mut();
    // SAFETY: the SID belongs to the profile or token information buffer.
    // ConvertSidToStringSidW returns an allocated, null-terminated string.
    unsafe {
        check(ConvertSidToStringSidW(sid, &mut text))?;
        let mut len = 0;
        while *text.add(len) != 0 {
            len += 1;
        }
        let sid = String::from_utf16(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        sid.map_err(io::Error::other)
    }
}

struct Token(OwnedHandle);
impl Token {
    fn open(process: HANDLE) -> io::Result<Self> {
        Self::open_with(process, TOKEN_QUERY)
    }

    fn open_with(process: HANDLE, rights: u32) -> io::Result<Self> {
        let mut handle = null_mut();
        // SAFETY: OpenProcessToken creates a new handle owned by this value.
        unsafe {
            check(OpenProcessToken(process, rights, &mut handle))?;
            Ok(Self(OwnedHandle::from_raw_handle(handle)))
        }
    }

    // The header may contain a pointer to trailing SID data. Inspect it in
    // place, never copy a self-referential Win32 token buffer out of here.
    fn inspect<T: Default, R>(
        &self,
        class: TOKEN_INFORMATION_CLASS,
        read: impl FnOnce(&T) -> io::Result<R>,
    ) -> io::Result<R> {
        #[repr(C, align(8))]
        struct Data<T> {
            header: T,
            sid: [u8; 128],
        }
        let mut data = Data {
            header: T::default(),
            sid: [0; 128],
        };
        // Some token classes require the exact byte count, even if a larger
        // buffer is available. Query the class before filling it in place.
        let mut needed = 0;
        unsafe {
            GetTokenInformation(self.0.as_raw_handle(), class, null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            return Err(io::Error::last_os_error());
        }
        if needed as usize > size_of_val(&data) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = 0;
        // SAFETY: all call sites use the matching Win32 header (or its
        // leading DWORD), with aligned storage for a maximum-length SID.
        check(unsafe {
            GetTokenInformation(
                self.0.as_raw_handle(),
                class,
                (&raw mut data).cast(),
                needed,
                &mut bytes,
            )
        })
        .map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("token class {class} ({needed} bytes): {e}"),
            )
        })?;
        if (bytes as usize) < size_of::<T>() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        read(&data.header)
    }

    fn user(&self) -> io::Result<String> {
        self.inspect(TokenUser, |t: &TOKEN_USER| sid_text(t.User.Sid))
    }

    fn number(&self, class: TOKEN_INFORMATION_CLASS) -> io::Result<u32> {
        self.inspect(class, |value: &u32| Ok(*value))
    }
}

/// Identity used by the host to bind approvals to the local account.
pub fn account() -> io::Result<String> {
    Token::open(unsafe { GetCurrentProcess() })?.user()
}

/// Only the already elevated service process can host a native third-party
/// provider. Use the same check on the suspended child before executing it.
pub fn native_account() -> io::Result<String> {
    Ok(NativeIdentity::current()?.user)
}

#[derive(PartialEq, Eq)]
pub(super) struct NativeIdentity {
    user: String,
    integrity: String,
    session: u32,
}

impl NativeIdentity {
    pub(super) fn current() -> io::Result<Self> {
        Self::read(unsafe { GetCurrentProcess() })
    }

    fn read(process: HANDLE) -> io::Result<Self> {
        use windows_sys::Win32::Security::TokenSessionId;
        let token = Token::open_with(process, TOKEN_QUERY | TOKEN_DUPLICATE)?;
        let id = Self {
            user: token.user()?,
            integrity: token.inspect(TokenIntegrityLevel, |t: &TOKEN_MANDATORY_LABEL| {
                sid_text(t.Label.Sid)
            })?,
            session: token.number(TokenSessionId)?,
        };
        id.require_privileged(
            token.number(TokenIsAppContainer)?,
            token.number(TokenElevation)?,
            || token.administrator(),
        )?;
        Ok(id)
    }

    fn require_privileged(
        &self,
        container: u32,
        elevated: u32,
        administrator: impl FnOnce() -> io::Result<bool>,
    ) -> io::Result<()> {
        if container != 0
            || elevated != 1
            || !matches!(self.integrity.as_str(), "S-1-16-12288" | "S-1-16-16384")
            || (self.user != "S-1-5-18" && !administrator()?)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "native plugins require an elevated administrator or SYSTEM",
            ));
        }
        Ok(())
    }

    pub(super) fn verify(&self, process: HANDLE) -> io::Result<()> {
        if Self::read(process)? != *self {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "native worker token does not match the host",
            ));
        }
        Ok(())
    }
}

impl Token {
    fn administrator(&self) -> io::Result<bool> {
        use windows_sys::Win32::Security::{
            CheckTokenMembership, CreateWellKnownSid, DuplicateToken, SECURITY_MAX_SID_SIZE,
            SecurityIdentification, WinBuiltinAdministratorsSid,
        };
        let mut sid = [0u32; (SECURITY_MAX_SID_SIZE as usize).div_ceil(4)];
        let mut size = size_of_val(&sid) as u32;
        let mut query = null_mut();
        let mut member = 0;
        // SAFETY: CheckTokenMembership needs an impersonation token. An
        // identification-only copy checks enabled membership of the exact
        // process token. It is never assigned to a thread or child.
        unsafe {
            check(CreateWellKnownSid(
                WinBuiltinAdministratorsSid,
                null_mut(),
                sid.as_mut_ptr().cast(),
                &mut size,
            ))?;
            check(DuplicateToken(
                self.0.as_raw_handle(),
                SecurityIdentification,
                &mut query,
            ))?;
            let query = OwnedHandle::from_raw_handle(query);
            check(CheckTokenMembership(
                query.as_raw_handle(),
                sid.as_mut_ptr().cast(),
                &mut member,
            ))?;
        }
        Ok(member != 0)
    }
}

/// An AppContainer launched by an elevated host can retain the elevation
/// flag. Start from a limited version of the same user's primary token.
/// No credentials, alternate identity, or caller-supplied token are used.
pub(super) fn limited_user() -> io::Result<Option<OwnedHandle>> {
    let current = unsafe { GetCurrentProcess() };
    if Token::open(current)?.number(TokenElevation)? == 0 {
        return Ok(None);
    }
    let mut source = null_mut();
    let mut limited = null_mut();
    // SAFETY: OpenProcessToken gives us a primary token for this process.
    // CreateRestrictedToken duplicates it while stripping enabled privileges
    // and removing administrator rights. Both handles stay host-only.
    unsafe {
        check(OpenProcessToken(
            current,
            TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY,
            &mut source,
        ))?;
        let source = OwnedHandle::from_raw_handle(source);
        check(CreateRestrictedToken(
            source.as_raw_handle(),
            DISABLE_MAX_PRIVILEGE | LUA_TOKEN,
            0,
            null(),
            0,
            null(),
            0,
            null(),
            &mut limited,
        ))?;
        Ok(Some(OwnedHandle::from_raw_handle(limited)))
    }
}

pub(super) fn verify(process: HANDLE, user: &str, package: &str) -> io::Result<()> {
    let token = Token::open(process)?;
    let container = token.number(TokenIsAppContainer)?;
    let elevated = token.number(TokenElevation)?;
    let capabilities = token.number(TokenCapabilities)?;
    let user_matches = token.user()? == user;
    let package_matches = container == 1
        && token.inspect(
            TokenAppContainerSid,
            |t: &TOKEN_APPCONTAINER_INFORMATION| sid_text(t.TokenAppContainer),
        )? == package;
    let integrity = token.inspect(TokenIntegrityLevel, |t: &TOKEN_MANDATORY_LABEL| {
        sid_text(t.Label.Sid)
    })?;
    if container != 1
        || elevated != 0
        || capabilities != 0
        || !user_matches
        || !package_matches
        || integrity != "S-1-16-4096"
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "unexpected worker token (appcontainer={container}, elevated={elevated}, capabilities={capabilities}, user matches={user_matches}, package matches={package_matches}, integrity={integrity})"
            ),
        ));
    }
    Ok(())
}

pub(super) struct Sid(pub(super) PSID);
impl Sid {
    pub(super) fn text(&self) -> io::Result<String> {
        sid_text(self.0)
    }
}
impl Drop for Sid {
    fn drop(&mut self) {
        unsafe {
            FreeSid(self.0);
        }
    }
}

type CreateProfile = unsafe extern "system" fn(
    *const u16,
    *const u16,
    *const u16,
    *const SID_AND_ATTRIBUTES,
    u32,
    *mut PSID,
) -> i32;
type DeleteProfile = unsafe extern "system" fn(*const u16) -> i32;

pub(super) struct Profile {
    _library: SystemLibrary,
    name: Vec<u16>,
    delete: DeleteProfile,
}

pub(super) fn nonce() -> io::Result<u128> {
    let mut bytes = [0u8; 16];
    // SAFETY: the system RNG writes to the fixed-size buffer for this call.
    if unsafe {
        BCryptGenRandom(
            null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    } != 0
    {
        return Err(io::Error::other("worker identity unavailable"));
    }
    Ok(u128::from_ne_bytes(bytes))
}

impl Profile {
    pub(super) fn create() -> io::Result<(Self, Sid)> {
        let nonce = nonce()?;
        // SAFETY: load only from System32. Both symbols must match userenv.h
        // and stay pinned through profile deletion on the reaper thread.
        unsafe {
            let name = wide(&format!("Amaterasu.Worker.{nonce:032x}"));
            let library = SystemLibrary::load(w!("userenv.dll"))?;
            let create: CreateProfile =
                std::mem::transmute(library.symbol(c"CreateAppContainerProfile")?);
            let delete: DeleteProfile =
                std::mem::transmute(library.symbol(c"DeleteAppContainerProfile")?);
            let mut sid = null_mut();
            let status = create(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                null(),
                0,
                &mut sid,
            );
            if status != 0 {
                // An existing profile must never be borrowed or deleted.
                return Err(io::Error::from_raw_os_error(status));
            }
            let profile = Self {
                _library: library,
                name,
                delete,
            };
            if sid.is_null() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok((profile, Sid(sid)))
        }
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        if unsafe { (self.delete)(self.name.as_ptr()) } != 0 {
            cleanup_warning("Windows could not delete the retired AppContainer profile");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_requires_elevation_integrity_and_enabled_membership() {
        let mut id = NativeIdentity {
            user: "S-1-5-21-100".into(),
            integrity: "S-1-16-12288".into(),
            session: 2,
        };
        id.require_privileged(0, 1, || Ok(true)).unwrap();
        assert!(id.require_privileged(0, 1, || Ok(false)).is_err());
        assert!(
            id.require_privileged(0, 1, || Err(io::ErrorKind::InvalidData.into()))
                .is_err()
        );
        assert!(id.require_privileged(1, 1, || Ok(true)).is_err());
        assert!(id.require_privileged(0, 0, || Ok(true)).is_err());
        id.integrity = "S-1-16-8192".into();
        assert!(id.require_privileged(0, 1, || Ok(true)).is_err());
        id.user = "S-1-5-18".into();
        assert!(id.require_privileged(0, 1, || Ok(false)).is_err());
        id.integrity = "S-1-16-16384".into();
        id.require_privileged(0, 1, || Ok(false)).unwrap();
    }
}
