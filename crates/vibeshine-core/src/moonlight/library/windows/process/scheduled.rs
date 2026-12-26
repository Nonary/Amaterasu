//! The privileged host keeps its vault and devices. The local provider or Task Scheduler starts a
//! limited worker on this desktop before it receives any launch parameters.
use super::*;
use std::{
    fs::File,
    io::{Read, Write},
    os::windows::process::CommandExt,
    process::{Command, Stdio},
};
use windows_sys::Win32::{
    Foundation::{ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_OUTBOUND},
    System::{
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_NOWAIT,
            PIPE_REJECT_REMOTE_CLIENTS,
        },
        Threading::{
            OpenEventW, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
            PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, SYNCHRONIZATION_SYNCHRONIZE,
        },
    },
};

fn denied() -> io::Error {
    io::Error::other("Windows could not verify the standard desktop launch worker")
}
fn check(user: &Profile, start: Instant) -> io::Result<()> {
    if user.cancelled() || start.elapsed() > Duration::from_secs(12) {
        return Err(io::Error::other(
            "Desktop application startup cancelled or timed out",
        ));
    }
    Ok(())
}

fn schedule(id: &str, start: Instant) -> io::Result<u32> {
    let program = include_str!("worker.ps1").replace("WORKER_ID", id);
    let bytes: Vec<u8> = program.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let script = include_str!("launch.ps1")
        .replace("WORKER_ID", id)
        .replace("WORKER_CODE", &data_encoding::BASE64.encode(&bytes));
    let system = std::path::PathBuf::from(command_shell()?);
    let shell = system
        .with_file_name("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let mut task = Command::new(shell)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &script,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    loop {
        if let Some(status) = task.try_wait()? {
            if !status.success() {
                return Err(io::Error::other(
                    "Task Scheduler could not start the interactive desktop application worker",
                ));
            }
            let mut result = String::new();
            task.stdout
                .take()
                .ok_or_else(denied)?
                .take(32)
                .read_to_string(&mut result)?;
            return result.trim().parse().map_err(|_| denied());
        }
        if start.elapsed() > Duration::from_secs(10) {
            let _ = task.kill();
            let _ = task.wait();
            return Err(denied());
        }
        thread::sleep(Duration::from_millis(15));
    }
}

pub(super) fn launch(
    user: &Profile,
    job: Option<&OwnedHandle>,
    exe: Option<&str>,
    line: &str,
    env: Option<&[u16]>,
    directory: Option<&[u16]>,
) -> io::Result<OwnedHandle> {
    let start = Instant::now();
    check(user, start)?;
    let mut nonce = [0; 16];
    aws_lc_rs::rand::fill(&mut nonce).map_err(|_| denied())?;
    let id = data_encoding::HEXLOWER.encode(&nonce);
    let name = wide(&format!(r"\\.\pipe\Amaterasu-App-{id}"))?;
    let event = wide(&format!(r"Local\Amaterasu-App-{id}"))?;
    // SAFETY: single-instance local pipe with no inheritable handles. No
    // bytes are written until its connected reader has been verified.
    let raw = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS | PIPE_NOWAIT,
            1,
            262144,
            0,
            0,
            null(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let mut pipe = unsafe { File::from_raw_handle(raw) };
    let root = if let Some(launch) = &user.worker {
        launch(&user.logger, &id)?
    } else {
        let pid = schedule(&id, start)?;
        let access = PROCESS_SYNCHRONIZE
            | PROCESS_QUERY_LIMITED_INFORMATION
            | if job.is_some() {
                PROCESS_SET_QUOTA | PROCESS_TERMINATE
            } else {
                0
            };
        // SAFETY: pin the process reported by the local scheduler, not a PID
        // supplied in an application request or by the unprivileged worker.
        let handle = unsafe { OpenProcess(access, 0, pid) };
        if handle.is_null() {
            return Err(denied());
        }
        unsafe { OwnedHandle::from_raw_handle(handle) }
    };
    let handle = root.as_raw_handle();
    let pid = unsafe { windows_sys::Win32::System::Threading::GetProcessId(handle) };
    if pid == 0 {
        return Err(denied());
    }
    loop {
        check(user, start)?;
        if wait_exit(handle, 0)?.is_some() {
            return Err(io::Error::other("The desktop worker exited before startup"));
        }
        if unsafe { ConnectNamedPipe(raw, null_mut()) } != 0
            || io::Error::last_os_error().raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32)
        {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let mut client = 0;
    if unsafe { GetNamedPipeClientProcessId(raw, &mut client) } == 0 || client != pid {
        return Err(denied());
    }
    user.verify_worker(handle)?;
    // The worker is blocked waiting for the command. Its descendants will
    // inherit our job. Failure closes the pipe without launching anything.
    if let Some(job) = job
        && unsafe { AssignProcessToJobObject(job.as_raw_handle(), handle) } == 0
    {
        return Err(io::Error::other(format!(
            "Windows could not attach the application worker to its job ({})",
            io::Error::last_os_error()
        )));
    }
    let text = |v: &[u16]| String::from_utf16(v).map_err(|_| denied());
    let environment = env
        .ok_or_else(denied)?
        .split(|c| *c == 0)
        .filter(|e| !e.is_empty() && e[0] != 61)
        .map(text)
        .collect::<io::Result<Vec<_>>>()?;
    let directory = directory
        .map(|v| text(&v[..v.len() - 1]))
        .transpose()?
        .unwrap_or_default();
    let dispatch = move |exe: &str, line: &str| -> io::Result<OwnedHandle> {
        let arguments = line
            .strip_prefix(&format!("\"{exe}\" "))
            .ok_or_else(denied)?;
        let mut bytes = serde_json::to_vec(
            &serde_json::json!({ "exe":exe,"arguments":arguments,"directory":directory,"environment":environment }),
        )?;
        bytes.push(b'\n');
        check(user, start)?;
        if bytes.len() > 262144 || pipe.write(&bytes)? != bytes.len() {
            return Err(denied());
        }
        loop {
            if let Some(code) = wait_exit(handle, 0)? {
                if code == 0 {
                    return Ok(root);
                }
                return Err(io::Error::other(format!(
                    "Desktop application exited during startup (code {code})"
                )));
            }
            let ready = unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, event.as_ptr()) };
            if !ready.is_null() {
                let ready = unsafe { OwnedHandle::from_raw_handle(ready) };
                if unsafe { WaitForSingleObject(ready.as_raw_handle(), 0) } == WAIT_OBJECT_0 {
                    return Ok(root);
                }
            }
            check(user, start)?;
            thread::sleep(Duration::from_millis(10));
        }
    };
    match exe {
        Some(exe) => dispatch(exe, line),
        None => (user.handoff.launch)(&user.logger, pid, line, Box::new(dispatch)),
    }
}
