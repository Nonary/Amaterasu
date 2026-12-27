//! The plugin's own process on a managed desktop. It creates the console user's
//! logon there, or starts the worker for an account that signed in itself. Task
//! Scheduler starts a GUI-subsystem process so Windows Terminal never opens. The worker still connects directly to the verified controller pipe.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    use std::{env, os::windows::process::CommandExt, process::Command};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let args: Vec<_> = env::args_os().skip(1).collect();
    let text: Vec<_> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if let Some(code) = vibeshine_multiuser::logon_helper(&text) {
        std::process::exit(code);
    }
    if args.len() != 5
        || !matches!(
            args[0].to_str(),
            Some("managed-worker" | "managed-worker-vhf")
        )
    {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let worker = streaming_seat_helpers::worker_for_helper(&env::current_exe()?)?;
    let status = Command::new(worker)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    std::process::exit(status.code().unwrap_or(1))
}

#[cfg(not(windows))]
fn main() {}
