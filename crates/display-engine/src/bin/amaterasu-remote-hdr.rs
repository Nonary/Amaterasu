#[cfg(windows)]
fn main() -> Result<(), &'static str> {
    vibeshine_display_engine::windows::virtual_display::activate_remote_hdr()
}
#[cfg(not(windows))]
fn main() {}
