//! Installed under the filename required by the managed-seat package.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    streaming_host_multiuser::run_seat()
}

#[cfg(not(windows))]
fn main() {}
