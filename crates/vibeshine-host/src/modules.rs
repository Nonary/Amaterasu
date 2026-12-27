//! Application-owned inventory. No repository can introduce a new module.
use streaming_updates::{Module, Result};

// The service and CLI use the same account's state directory, independent
// of the database path or current working directory. The JSON is compiled
// into the host. Only the SDK's adjacent .installed store lives on disk.
pub(super) fn register_channels() -> Result<()> {
    use std::{env, path::PathBuf};

    if env::var_os("STREAMING_MODULES").is_some() {
        return Ok(());
    }
    let absolute = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    #[cfg(windows)]
    let root = absolute("LOCALAPPDATA").map(|p| p.join("Amaterasu"));
    #[cfg(target_os = "macos")]
    let root = absolute("HOME").map(|p| p.join("Library/Application Support/Amaterasu"));
    #[cfg(not(any(windows, target_os = "macos")))]
    let root = absolute("XDG_STATE_HOME")
        .or_else(|| absolute("HOME").map(|p| p.join(".local/state")))
        .map(|p| p.join("vibeshine2"));
    let root = root.ok_or("missing per-account state directory")?;
    streaming_updates::updater::register_channels(
        include_str!("../../../updates/channels.json"),
        root.join("module-channels.json"),
    )
}

fn inventory() -> Vec<Module<'static>> {
    let mut modules: Vec<Module<'static>> = vec![
        streaming_web_console::MODULE,
        #[cfg(any(windows, target_os = "linux"))]
        streaming_device_output::POINTER,
        #[cfg(windows)]
        streaming_device_output::VHF,
        #[cfg(windows)]
        streaming_device_output::DESKTOP,
        #[cfg(all(windows, target_arch = "x86_64"))]
        vibeshine_windows_capture::MODULE,
        #[cfg(all(windows, feature = "multiuser"))]
        streaming_seat_helpers::MODULE,
    ];
    // The distribution bootstrap handles the combined libraries, including
    // their rollback path. Do not expose a second contract under the same ID.
    if std::env::var_os("STREAMING_MODULAR_HOST").is_none() {
        modules.push(streaming_input::HOST);
        if let Some(encoder) = vibeshine_core::encoder_module() {
            modules.push(encoder);
        }
    }
    modules
}

pub(super) fn updater(action: &str, argument: Option<&str>) -> Result<serde_json::Value> {
    let modules = inventory();
    #[cfg(all(windows, feature = "multiuser"))]
    let modules: Vec<_> = modules
        .into_iter()
        .filter_map(|module| {
            if module.id != streaming_seat_helpers::MODULE.id {
                return Some(module);
            }
            // The privileged seat package needs the machine pin and a staging
            // validator. An ineligible seat must not block the other modules.
            streaming_seat_helpers::updater_module(action).ok()
        })
        .collect();
    streaming_updates::updater::run("host", &modules, action, argument)
}

pub(super) fn command(args: &[String]) -> Result<()> {
    if let [verb, action, rest @ ..] = args
        && verb == "updater"
        && rest.len() <= 1
    {
        let report = updater(action, rest.first().map(String::as_str))?;
        println!("{report}");
        return Ok(());
    }
    let modules = inventory();
    match args {
        [action] if action == "list" => {
            modules.iter().for_each(streaming_updates::describe);
            Ok(())
        }
        [action, id] => {
            let module = modules
                .iter()
                .find(|m| m.id == id)
                .ok_or("unknown host module")?;
            #[cfg(all(windows, feature = "multiuser"))]
            if module.id == streaming_seat_helpers::MODULE.id {
                return streaming_seat_helpers::command(action);
            }
            streaming_updates::command(module, action)
        }
        _ => Err("usage: modules list | modules status|check|update|rollback ID | modules updater status|check|update|rollback|policy|tick [ID_OR_MODE] | modules updater channel stable|pre-release|canary".into()),
    }
}
