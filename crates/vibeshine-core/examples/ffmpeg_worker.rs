//! Run the same FFmpeg provider as the built-in route, isolated under
//! the signed encoder SDK. The operator supplies the installed libraries
//! and, for hardware, the selected render node through the media grant.
#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    vibeshine_sdk::encoder::worker::publish(vibeshine_encode::FfmpegProvider::default())
}

#[cfg(not(target_os = "linux"))]
fn main() {}
