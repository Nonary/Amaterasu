use streaming_host_runtime::Application;

#[path = "project.rs"]
mod project;

pub fn host() -> Application {
    Application {
        id: "amaterasu",
        name: project::NAME,
        version: env!("CARGO_PKG_VERSION"),
        previous_names: &["Vibeshine", "Vibeshine 3.0"],
        state_folder: if cfg!(any(windows, target_os = "macos")) {
            project::NAME
        } else {
            "vibeshine2"
        },
        web_root: crate::WEB_ROOT,
        user_service: Some("vibeshine2-core.service"),
        channels: Some(include_str!("../../../updates/channels.json")),
    }
}
