//! Built-in Moonlight Gen 7 pairing over host-granted HTTP and HTTPS listeners.
mod admin;
mod artwork;
#[cfg(target_os = "linux")]
pub mod capture;
#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "capture/windows.rs"]
pub mod capture;
#[cfg(target_os = "linux")]
mod capture_plugins;
mod catalog_store;
mod client;
mod config;
#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
pub mod discovery;
#[cfg(target_os = "linux")]
mod display;
pub mod drivers;
pub mod encoder;
#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
mod frame_limiter;
mod http;
mod https;
mod identity;
mod library_provider;
#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
mod moonlight;
#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
pub use moonlight::extensions::ClientFeature;
#[cfg(all(windows, target_arch = "x86_64"))]
pub use moonlight::worker::{DesktopChannel, run_desktop_worker};
pub use vibeshine_module_state::logging;
mod pairing;
mod steam_artwork_broker;
mod tls;
mod web;

pub use admin::{AdminRuntime, AdminService, PackageUpdates};
#[cfg(target_os = "linux")]
pub use capture_plugins::CapturePlugins;
pub use http::PairingService;
#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
pub use moonlight::extensions::SessionPlugins;
pub use pairing::{ApprovalRequest, Pairing};
pub use vibeshine_module_state::PluginSettings;
pub use web::{WebServerLayer, lan_netmask};

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// Describe a network denial without exposing request or peer data.
pub fn network_denial_message(code: &str) -> String {
    match vibeshine_network_reporting::ReasonCode::from_code(code) {
        Some(reason) => format!("{} ({code})", reason.summary()),
        None => "Network policy denied the operation".into(),
    }
}

#[cfg(test)]
mod tests;
