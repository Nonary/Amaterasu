//! Win32 process ownership for locally configured application commands.
#![allow(unsafe_code)]

use crate::client::actions::Environment;
use std::{
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
            QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
        },
        SystemInformation::GetSystemDirectoryW,
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
            GetExitCodeProcess, PROCESS_INFORMATION, ResumeThread, STARTUPINFOW, TerminateProcess,
            WaitForSingleObject,
        },
    },
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
};

pub(super) struct Process {
    job: Option<OwnedHandle>,
    root: OwnedHandle,
}

impl Process {
    #[cfg(test)]
    pub(super) fn start(command: &str, directory: Option<&str>) -> io::Result<Self> {
        Self::start_with_environment(command, directory, &Environment::new())
    }

    pub(super) fn start_with_environment(
        command: &str,
        directory: Option<&str>,
        environment: &Environment,
    ) -> io::Result<Self> {
        Self::spawn(command, directory, Some(create_job()?), environment)
    }

    /// Explicitly detached catalog commands have an independent lifetime.
    pub(super) fn detach(
        command: &str,
        directory: Option<&str>,
        environment: &Environment,
    ) -> io::Result<()> {
        Self::spawn(command, directory, None, environment).map(drop)
    }

    pub(super) fn handoff(
        command: &str,
        directory: Option<&str>,
        environment: &Environment,
    ) -> io::Result<()> {
        let launcher = Self::spawn(command, directory, None, environment)?;
        if launcher.root_status(100)?.is_some_and(|code| code != 0) {
            return Err(io::Error::other(
                "External launcher returned an unsuccessful status",
            ));
        }
        Ok(())
    }

    fn spawn(
        command: &str,
        directory: Option<&str>,
        job: Option<OwnedHandle>,
        environment: &Environment,
    ) -> io::Result<Self> {
        let environment = environment_block(environment)?;
        let system = command_shell()?;
        let directory = directory.map(wide).transpose()?;
        let mut line = wide(&format!("\"{system}\" /D /S /C \"{command}\""))?;
        let application = wide(&system)?;
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut process = PROCESS_INFORMATION::default();
        // The writable command line and the optional directory live through CreateProcessW.
        // Ownership of both returned handles transfers only when the call succeeds.
        let started = unsafe {
            CreateProcessW(
                application.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                CREATE_NO_WINDOW | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
                environment
                    .as_ref()
                    .map_or(null(), |block| block.as_ptr().cast()),
                directory.as_ref().map_or(null(), |dir| dir.as_ptr()),
                &startup,
                &mut process,
            )
        };
        if started == 0 {
            return Err(io::Error::last_os_error());
        }
        let (root, main_thread) = unsafe {
            (
                OwnedHandle::from_raw_handle(process.hProcess),
                OwnedHandle::from_raw_handle(process.hThread),
            )
        };
        // The shell cannot run or spawn descendants until assigned to our job.
        // On failure terminate only the child whose process handle we just acquired.
        if let Some(job) = &job
            && unsafe { AssignProcessToJobObject(job.as_raw_handle(), root.as_raw_handle()) } == 0
        {
            let error = io::Error::last_os_error();
            unsafe { TerminateProcess(root.as_raw_handle(), 1) };
            return Err(error);
        }
        if unsafe { ResumeThread(main_thread.as_raw_handle()) } == u32::MAX {
            let error = io::Error::last_os_error();
            unsafe { TerminateProcess(root.as_raw_handle(), 1) };
            return Err(error);
        }
        Ok(Self { job, root })
    }

    pub(super) fn placement_job(&self) -> io::Result<OwnedHandle> {
        self.job
            .as_ref()
            .ok_or_else(|| io::Error::other("Application does not own a Job Object"))?
            .try_clone()
    }

    pub(super) fn root_status(&self, millis: u32) -> io::Result<Option<u32>> {
        wait_exit(self.root.as_raw_handle(), millis)
    }

    pub(super) fn has_members(&self) -> io::Result<bool> {
        let Some(job) = &self.job else {
            return Ok(false);
        };
        let mut counts = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // The paired information class describes the type and size of counts.
        if unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut counts).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(counts.ActiveProcesses != 0)
    }

    pub(super) fn stop(self, timeout: Duration) -> io::Result<()> {
        if let Some(job) = &self.job
            && self.has_members()?
        {
            // The job is unnamed, has no inheritable handles, and only contains
            // descendants of the shell we created and assigned before resume.
            if unsafe { TerminateJobObject(job.as_raw_handle(), 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let limit = Instant::now() + timeout.max(Duration::from_millis(250));
            while self.has_members()? {
                if Instant::now() >= limit {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Job release was not confirmed",
                    ));
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        Ok(())
    }
}

fn command_shell() -> io::Result<String> {
    let mut path = [0; 32768];
    let length = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    if length >= path.len() {
        return Err(io::Error::other("Windows system directory is too long"));
    }
    Ok(format!(
        "{}\\cmd.exe",
        String::from_utf16_lossy(&path[..length])
    ))
}

// Pass a private, sorted Unicode environment to CreateProcessW. A null
// pointer preserves native inheritance for sessions with no additional fields.
fn environment_block(overrides: &Environment) -> io::Result<Option<Vec<u16>>> {
    use std::os::windows::ffi::OsStrExt;
    if overrides.is_empty() {
        return Ok(None);
    }
    let mut variables: Vec<_> = std::env::vars_os()
        .filter(|(key, _)| !overrides.contains_key(&key.to_string_lossy().to_ascii_uppercase()))
        .collect();
    for (key, value) in overrides {
        if key.contains(['=', '\0']) || value.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid launch environment",
            ));
        }
        variables.push((key.into(), value.into()));
    }
    variables.sort_by_cached_key(|(key, _)| key.to_string_lossy().to_uppercase());
    let mut block = Vec::new();
    for (key, value) in variables {
        block.extend(key.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    Ok(Some(block))
}

fn wide(text: &str) -> io::Result<Vec<u16>> {
    if text.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Windows command contains a NUL",
        ));
    }
    Ok(text.encode_utf16().chain([0]).collect())
}

fn create_job() -> io::Result<OwnedHandle> {
    // Null attributes make the anonymous job handle non-inheritable by default.
    let job = unsafe { CreateJobObjectW(null(), null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // The information class and buffer agree, and the job is uniquely owned.
    if unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

fn wait_exit(handle: HANDLE, millis: u32) -> io::Result<Option<u32>> {
    // A signalled process handle confirms exit, including when its code is 259.
    match unsafe { WaitForSingleObject(handle, millis) } {
        WAIT_TIMEOUT => Ok(None),
        WAIT_FAILED => Err(io::Error::last_os_error()),
        WAIT_OBJECT_0 => {
            let mut code = 0;
            if unsafe { GetExitCodeProcess(handle, &mut code) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Some(code))
        }
        _ => Err(io::Error::other("Unexpected process wait result")),
    }
}

pub(super) fn dispatch_steam(id: u32) -> io::Result<()> {
    let uri = wide(&format!("steam://rungameid/{id}"))?;
    // The only dynamic part is a validated numeric ID. ShellExecute returns an
    // outcome for handing off the URI, without granting ownership of the game.
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            null(),
            uri.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if result > 32 {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "Steam URI dispatch failed ({result})"
        )))
    }
}

#[test]
fn apollo_environment_is_unicode_private_and_double_terminated() {
    assert!(environment_block(&Environment::new()).unwrap().is_none());
    let before = std::env::var_os("APOLLO_APP_NAME");
    let mut env = Environment::from([
        ("APOLLO_APP_NAME".into(), "ゲーム🎮".into()),
        ("APOLLO_CLIENT_WIDTH".into(), "2560".into()),
    ]);
    let block = environment_block(&env).unwrap().unwrap();
    assert!(block.ends_with(&[0, 0]));
    let text = String::from_utf16_lossy(&block);
    assert!(text.contains("APOLLO_APP_NAME=ゲーム🎮\0APOLLO_CLIENT_WIDTH=2560\0"));
    assert_eq!(before, std::env::var_os("APOLLO_APP_NAME"));
    env.insert("APOLLO_APP_NAME".into(), "bad\0value".into());
    assert!(environment_block(&env).is_err());
}
