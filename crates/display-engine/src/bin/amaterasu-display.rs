//! Local Windows service for the Sunshine virtual display control interface.
#[cfg(windows)]
fn main() -> std::io::Result<()> {
    vibeshine_display_engine::windows::virtual_display::run_display_service()
}

#[cfg(not(windows))]
fn main() {}
