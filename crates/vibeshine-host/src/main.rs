use streaming_host_runtime::{Application, Error};

fn main() -> Result<(), Error> {
    Application {
        id: "amaterasu",
        name: "Amaterasu",
        version: env!("CARGO_PKG_VERSION"),
        previous_names: &["Vibeshine", "Vibeshine 3.0"],
        state_folder: if cfg!(any(windows, target_os = "macos")) {
            "Amaterasu"
        } else {
            "vibeshine2"
        },
        web_root: concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/dist"),
        user_service: Some("vibeshine2-core.service"),
        channels: Some(include_str!("../../../updates/channels.json")),
    }
    .run()
}
