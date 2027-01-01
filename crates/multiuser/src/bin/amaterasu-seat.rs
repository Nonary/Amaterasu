//! Installed under the filename required by the managed-seat package.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
#[path = "../../../vibeshine-host/src/project.rs"]
mod project;

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    streaming_host_multiuser::run_seat_for(project::NAME)
}

#[cfg(not(windows))]
fn main() {}
