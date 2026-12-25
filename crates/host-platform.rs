//! The host service and its CLI must agree on whether RTSP is available.
use std::env;

fn main() {
    println!("cargo:rerun-if-changed=../host-platform.rs");
    println!("cargo:rustc-check-cfg=cfg(moonlight_host)");
    let os = env::var("CARGO_CFG_TARGET_OS").expect("Cargo target OS");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").expect("Cargo target architecture");
    if matches!(os.as_str(), "linux" | "macos") || (os == "windows" && arch == "x86_64") {
        println!("cargo:rustc-cfg=moonlight_host");
    }
}
