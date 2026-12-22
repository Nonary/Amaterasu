#![allow(unsafe_code)]
//! RTSS Hooks and verified global profile updates, adapted from Amaterasu.
use super::{
    Error, ProfileValues,
    rtss_installation::{Installation, StartedProcess},
    rtss_profile,
};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::{path::PathBuf, time::Instant};
const LIMITER_DISABLED_FLAG: u32 = 1 << 2;
const RTSS_SHARED_MEMORY_NAME: &str = "RTSSSharedMemoryV2";

type GetProfileProperty = unsafe extern "system" fn(*const i8, *mut u8, u32) -> i32;
type ProfileOperation = unsafe extern "system" fn(*const i8);
type UpdateProfiles = unsafe extern "system" fn();
type GetFlags = unsafe extern "system" fn() -> u32;
type SetFlags = unsafe extern "system" fn(u32, u32) -> u32;

struct WindowsRtssApi {
    _trusted: Installation,
    library: *mut std::ffi::c_void,
    get_profile_property: GetProfileProperty,
    load_profile: ProfileOperation,
    update_profiles: UpdateProfiles,
    get_flags: GetFlags,
    set_flags: SetFlags,
}

impl WindowsRtssApi {
    fn load(trusted: Installation) -> Result<Self, Error> {
        let install_path = &trusted.root;
        if !rtss_is_running()? {
            return Err(Error::Unavailable("rtss_not_running"));
        }
        let dll_path = trusted.hooks_path().to_path_buf();
        let canonical_dll = std::fs::canonicalize(&dll_path)
            .map_err(|_| Error::Unavailable("rtss_api_dll_not_found"))?;
        if canonical_dll.parent() != Some(install_path) {
            return Err(Error::Unavailable("rtss_api_dll_outside_install_path"));
        }
        let wide_path: Vec<u16> = canonical_dll
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: the path is canonicalized beneath the configured RTSS install
        // directory. Search is limited to that DLL's directory and System32.
        let library = unsafe {
            LoadLibraryExW(
                wide_path.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if library.is_null() {
            return Err(Error::Unavailable("rtss_api_load_failed"));
        }
        if let Err(error) = trusted.check_loaded(library) {
            // SAFETY: this failed load still owns its module handle.
            unsafe { FreeLibrary(library) };
            return Err(error);
        }

        // SAFETY: every symbol is resolved from the configured RTSSHooks DLL;
        // each pointer is converted only to its documented C ABI signature.
        let result = (|| unsafe {
            Ok(Self {
                _trusted: trusted,
                library,
                get_profile_property: resolve_symbol(library, b"GetProfileProperty\0")?,
                load_profile: resolve_symbol(library, b"LoadProfile\0")?,
                update_profiles: resolve_symbol(library, b"UpdateProfiles\0")?,
                get_flags: resolve_symbol(library, b"GetFlags\0")?,
                set_flags: resolve_symbol(library, b"SetFlags\0")?,
            })
        })();
        if result.is_err() {
            // SAFETY: library is a valid handle returned by LoadLibraryExW.
            unsafe { FreeLibrary(library) };
        }
        result
    }

    fn load_profile(&mut self, profile: &str) -> Result<(), Error> {
        let profile = std::ffi::CString::new(profile)
            .map_err(|_| Error::Unavailable("rtss_profile_name_invalid"))?;
        // SAFETY: the profile name is a valid NUL-terminated ANSI string, and
        // the loaded module owns the resolved function pointer.
        unsafe { (self.load_profile)(profile.as_ptr()) };
        Ok(())
    }

    fn read_profile_values(&self) -> Result<ProfileValues, Error> {
        Ok(ProfileValues {
            frame_limit: self.get_i32_property("FramerateLimit")?,
            frame_limit_denominator: self.get_i32_property("FramerateLimitDenominator")?,
            sync_limiter: self.get_i32_property("SyncLimiter")?,
        })
    }

    fn limiter_disabled(&self) -> Result<bool, Error> {
        // SAFETY: GetFlags is a read-only RTSSHooks export with no arguments.
        let flags = unsafe { (self.get_flags)() };
        Ok(flags & LIMITER_DISABLED_FLAG != 0)
    }

    fn update_profiles(&self) {
        // SAFETY: this no-argument RTSSHooks export is resolved from the
        // configured installation and the library remains owned by `self`.
        unsafe { (self.update_profiles)() };
    }

    fn get_i32_property(&self, property: &str) -> Result<i32, Error> {
        let property = std::ffi::CString::new(property)
            .map_err(|_| Error::Unavailable("rtss_property_name_invalid"))?;
        let mut value = 0_i32;
        // SAFETY: value is writable for exactly four bytes, and the property
        // string remains alive through the API call.
        let success = unsafe {
            (self.get_profile_property)(
                property.as_ptr(),
                (&mut value as *mut i32).cast(),
                std::mem::size_of::<i32>() as u32,
            )
        };
        if success == 0 {
            return Err(Error::Unavailable("rtss_profile_property_unreadable"));
        }
        Ok(value)
    }
}

impl Drop for WindowsRtssApi {
    fn drop(&mut self) {
        if !self.library.is_null() {
            // SAFETY: this handle is owned by this struct and no function calls
            // are in flight while it is dropped on the single module thread.
            unsafe { FreeLibrary(self.library) };
        }
    }
}

fn discover_install_path() -> Result<(PathBuf, u32), Error> {
    if !rtss_is_running()? {
        return Err(Error::Unavailable("rtss_not_running"));
    }
    // An empty configured path means auto-detect the running RTSS image and
    // load only the sibling API DLL from that exact canonical installation.
    let session = process_session_id(std::process::id())?;
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(Error::Unavailable("rtss_process_probe_failed"));
    }
    let result = (|| {
        let mut entry = ProcessEntry32W {
            dw_size: std::mem::size_of::<ProcessEntry32W>() as u32,
            ..ProcessEntry32W::default()
        };
        let mut found = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while found {
            let image_name = String::from_utf16_lossy(&entry.sz_exe_file);
            if is_rtss_process_name(image_name.trim_end_matches('\0'))
                && process_session_id(entry.th32_process_id).ok() == Some(session)
            {
                let process = unsafe {
                    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32_process_id)
                };
                if process.is_null() {
                    return Err(Error::Unavailable("rtss_process_path_unavailable"));
                }
                let mut image_path = vec![0_u16; 32768];
                let mut length = image_path.len() as u32;
                // SAFETY: image_path is writable for `length` UTF-16 units; the
                // process handle is opened only for query access.
                let queried = unsafe {
                    QueryFullProcessImageNameW(process, 0, image_path.as_mut_ptr(), &mut length)
                };
                unsafe { CloseHandle(process) };
                if queried == 0 || length == 0 {
                    return Err(Error::Unavailable("rtss_process_path_unavailable"));
                }
                image_path.truncate(length as usize);
                let image = PathBuf::from(std::ffi::OsString::from_wide(&image_path));
                if !image
                    .file_name()
                    .is_some_and(|name| is_rtss_process_name(&name.to_string_lossy()))
                {
                    return Err(Error::Unavailable("rtss_process_path_invalid"));
                }
                let directory = image
                    .parent()
                    .ok_or(Error::Unavailable("rtss_install_path_invalid"))?;
                return std::fs::canonicalize(directory)
                    .map(|root| (root, entry.th32_process_id))
                    .map_err(|_| Error::Unavailable("rtss_install_path_not_found"));
            }
            found = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        Err(Error::Unavailable("rtss_process_not_found"))
    })();
    unsafe { CloseHandle(snapshot) };
    result
}

pub(super) fn process_session_id(pid: u32) -> Result<u32, Error> {
    let mut session = 0;
    // SAFETY: only a process identifier is passed, and the fixed output is live.
    if unsafe { ProcessIdToSessionId(pid, &mut session) } == 0 {
        return Err(Error::Unavailable("rtss_process_session_unavailable"));
    }
    Ok(session)
}

fn is_rtss_process_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("RTSS.exe") || name.eq_ignore_ascii_case("RTSS64.exe")
}

fn rtss_is_running() -> Result<bool, Error> {
    let name: Vec<u16> = RTSS_SHARED_MEMORY_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: the mapping name is a fixed, valid NUL-terminated string. The
    // handle is closed immediately and never mapped or modified.
    let handle = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr()) };
    if handle.is_null() {
        return Ok(false);
    }
    // SAFETY: this closes only the handle returned by OpenFileMappingW above.
    unsafe { CloseHandle(handle) };
    Ok(true)
}

unsafe fn resolve_symbol<T: Copy>(
    library: *mut std::ffi::c_void,
    symbol_name: &[u8],
) -> Result<T, Error> {
    // SAFETY: callers pass a live module handle and a NUL-terminated symbol name.
    let symbol = unsafe { GetProcAddress(library, symbol_name.as_ptr().cast()) };
    let Some(symbol) = symbol else {
        return Err(Error::Unavailable("rtss_api_symbol_missing"));
    };
    // SAFETY: each call site requests the exact RTSS C ABI function signature.
    Ok(unsafe { std::mem::transmute_copy(&symbol) })
}

const FILE_MAP_READ: u32 = 0x0004;
const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const INVALID_HANDLE_VALUE: *mut std::ffi::c_void = -1_isize as *mut std::ffi::c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct ProcessEntry32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_pri_class_base: i32,
    dw_flags: u32,
    sz_exe_file: [u16; 260],
}

impl Default for ProcessEntry32W {
    fn default() -> Self {
        Self {
            dw_size: 0,
            cnt_usage: 0,
            th32_process_id: 0,
            th32_default_heap_id: 0,
            th32_module_id: 0,
            cnt_threads: 0,
            th32_parent_process_id: 0,
            pc_pri_class_base: 0,
            dw_flags: 0,
            sz_exe_file: [0; 260],
        }
    }
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(
        file_name: *const u16,
        file: *mut std::ffi::c_void,
        flags: u32,
    ) -> *mut std::ffi::c_void;
    fn GetProcAddress(
        module: *mut std::ffi::c_void,
        name: *const i8,
    ) -> Option<unsafe extern "system" fn()>;
    fn FreeLibrary(module: *mut std::ffi::c_void) -> i32;
    fn OpenFileMappingW(
        desired_access: u32,
        inherit_handle: i32,
        name: *const u16,
    ) -> *mut std::ffi::c_void;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> *mut std::ffi::c_void;
    fn Process32FirstW(snapshot: *mut std::ffi::c_void, entry: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(snapshot: *mut std::ffi::c_void, entry: *mut ProcessEntry32W) -> i32;
    fn OpenProcess(
        desired_access: u32,
        inherit_handle: i32,
        process_id: u32,
    ) -> *mut std::ffi::c_void;
    fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> i32;
    fn QueryFullProcessImageNameW(
        process: *mut std::ffi::c_void,
        flags: u32,
        image_name: *mut u16,
        size: *mut u32,
    ) -> i32;
}

#[derive(Default)]
pub(super) struct Provider {
    state: Option<State>,
    started: Option<StartedProcess>,
}

struct State {
    api: WindowsRtssApi,
    path: PathBuf,
    identity: rtss_profile::ProfileIdentity,
    before: ProfileValues,
    applied: ProfileValues,
    profile_attempted: bool,
    flag_attempted: bool,
    reload_pending: bool,
    process_id: u32,
}

impl Provider {
    pub(super) fn apply(
        &mut self,
        configured: &str,
        values: ProfileValues,
        deadline: Instant,
    ) -> Result<(), Error> {
        let installation = if rtss_is_running()? {
            let (active, _) = discover_install_path()?;
            let installation = if configured.is_empty() {
                Installation::open(&active)?
            } else {
                Installation::discover(configured)?
            };
            if active != installation.root {
                return Err(Error::Unavailable("rtss_active_installation_mismatch"));
            }
            installation
        } else {
            let installation = Installation::discover(configured)?;
            super::ensure_before_deadline(deadline)?;
            let process = self.started.insert(installation.start()?);
            process.wait_ready(|| {
                discover_install_path().is_ok_and(|(active, _)| active == installation.root)
            })?;
            installation
        };

        let (active, process_id) = discover_install_path()?;
        if active != installation.root {
            return Err(Error::Changed);
        }
        let path = installation.root.join("Profiles").join("Global");
        let mut api = WindowsRtssApi::load(installation)?;
        let (identity, before) = rtss_profile::read_profile(&path)?;
        api.load_profile("")?;
        if api.read_profile_values()? != before {
            return Err(Error::Changed);
        }
        let disabled = api.limiter_disabled()?;
        let state = self.state.insert(State {
            api,
            path,
            identity,
            before,
            applied: values,
            profile_attempted: false,
            flag_attempted: false,
            reload_pending: false,
            process_id,
        });
        if before != values {
            super::ensure_before_deadline(deadline)?;
            state.profile_attempted = true;
            rtss_profile::write_profile_file_verified(&state.path, identity, before, values)?;
            state.publish(values)?;
        }
        if disabled {
            super::ensure_before_deadline(deadline)?;
            state.flag_attempted = true;
            state.set_disabled(true, false)?;
        }
        Ok(())
    }

    pub(super) fn restore(&mut self, keep_rtss_running: bool) -> Result<(), Error> {
        if let Some(state) = self.state.as_mut() {
            // Attempt both independent restores even when one encounters a failure.
            let disk = state.restore_profile();
            let bit = state.restore_flag();
            disk.and(bit)?;
            self.state = None;
        }
        if let Some(started) = self.started.as_mut() {
            if keep_rtss_running {
                started.detach()?;
            } else {
                started.stop()?;
            }
            self.started = None;
        }
        Ok(())
    }
}

impl State {
    fn publish(&mut self, expected: ProfileValues) -> Result<(), Error> {
        self.api.load_profile("")?;
        self.api.update_profiles();
        self.api.load_profile("")?;
        if self.api.read_profile_values()? != expected {
            return Err(Error::Uncertain("rtss_profile_reload_unconfirmed"));
        }
        Ok(())
    }

    fn set_disabled(&self, expected: bool, disabled: bool) -> Result<(), Error> {
        if self.api.limiter_disabled()? != expected {
            return Err(Error::Changed);
        }
        // SAFETY: SetFlags comes from the verified module. The update affects only
        // the limiter-disable bit and retains every unrelated control.
        let xor_mask = if disabled { LIMITER_DISABLED_FLAG } else { 0 };
        unsafe { (self.api.set_flags)(!LIMITER_DISABLED_FLAG, xor_mask) };
        if self.api.limiter_disabled()? != disabled {
            return Err(Error::Uncertain("rtss_limiter_flag_unconfirmed"));
        }
        Ok(())
    }

    fn active_installation(&self) -> Result<bool, Error> {
        if !rtss_is_running()? {
            return Ok(false);
        }
        let (root, pid) = discover_install_path()?;
        Ok(root == self.api._trusted.root && pid == self.process_id)
    }

    fn restore_profile(&mut self) -> Result<(), Error> {
        if !self.profile_attempted {
            return Ok(());
        }
        let (identity, current) = match rtss_profile::read_profile(&self.path) {
            Ok((identity, current)) if identity == self.identity => (identity, current),
            Ok(_) | Err(Error::MissingProfile) => {
                self.profile_attempted = false;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let target = current.restore_owned(self.before, self.applied);
        if target != current {
            rtss_profile::write_profile_file_verified(&self.path, identity, current, target)?;
            self.reload_pending = true;
        }
        if self.reload_pending && self.active_installation()? {
            self.publish(target)?;
        }
        self.profile_attempted = false;
        Ok(())
    }

    fn restore_flag(&mut self) -> Result<(), Error> {
        if self.flag_attempted && self.active_installation()? && !self.api.limiter_disabled()? {
            self.set_disabled(false, true)?;
        }
        self.flag_attempted = false;
        Ok(())
    }
}
