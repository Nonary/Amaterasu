//! Application-owned inventory. No repository can introduce a new module.
extern crate streaming_abi as _;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use streaming_sdk::{Endpoint, catalog};
use streaming_updates::Module;

type Result<T> = std::result::Result<T, vibeshine_core::Error>;

// The service and CLI use the same account's state directory, independent
// of the database path or current working directory. The JSON is compiled
// into the host. Only the SDK's adjacent .installed store lives on disk.
pub(super) fn register_channels() -> Result<()> {
    use std::env;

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
    let channels: Value = serde_json::from_str(include_str!("../../../updates/channels.json"))?;
    let mut updates = Endpoint::open("updates", b"{}")?;
    let path = root.join("module-channels.json");
    let path = path.to_str().ok_or("invalid module channel path")?;
    updates.call_json::<bool>(
        "register_channels",
        &json!({"path": path, "channels": channels}),
    )?;
    Ok(())
}

/// Resolve the operator's pinned distribution. The original executable owns
/// process startup and keeps running when there is no selected release.
pub(super) fn installed_bundle(config: &Path) -> Result<Option<PathBuf>> {
    let path = std::path::absolute(config)?;
    let path = path
        .to_str()
        .ok_or("expected a UTF-8 bundle configuration path")?;
    let options = serde_json::to_vec(&json!({"bundle":{"config":path}}))?;
    let mut packages = Endpoint::open(catalog::DOMAIN_PACKAGES, &options)?;
    packages.call_json_empty::<Value>(catalog::METHOD_PACKAGES_UPDATE_BUNDLE)?;
    Ok(packages.call_json_empty(catalog::METHOD_PACKAGES_UPDATE_INSTALLED_BUNDLE)?)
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

// Only the host chooses module contracts and validators. The C runtime verifies
// each signed payload before dispatching its application-specific check.
fn endpoint(modules: &[Module<'static>]) -> Result<Endpoint> {
    let descriptors: Vec<_> = modules
        .iter()
        .map(|module| {
            json!({
                "id": module.id,
                "contract": module.contract,
                "bundled": module.bundled,
                "target": module.target,
                "limit": module.limit,
                "validate": "peer"
            })
        })
        .collect();
    let config = serde_json::to_vec(&json!({"modules":descriptors}))?;
    let validators: Vec<_> = modules.iter().map(|m| (m.id, m.validate)).collect();
    Ok(Endpoint::open_with(
        "updates",
        &config,
        move |method, bytes| {
            if let Some(id) = method.strip_prefix("updates.validate.")
                && let Some((_, validator)) = validators.iter().find(|(name, _)| *name == id)
                && validator(bytes).is_ok()
            {
                return Ok(b"true".to_vec());
            }
            Err(streaming_sdk::Error::new(
                streaming_sdk::sys::STREAMING_FAILED as i32,
                "host module validation failed",
            ))
        },
    )?)
}

pub(super) fn updater(action: &str, argument: Option<&str>) -> Result<Value> {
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
    Ok(endpoint(&modules)?.call_json(
        "run",
        &json!({"app": "host", "action": action, "argument": argument}),
    )?)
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
            let mut updates = endpoint(&modules)?;
            for module in modules {
                updates.call_json::<()>("describe", &module.id)?;
            }
            Ok(())
        }
        [action, id] => {
            let module = modules
                .into_iter()
                .find(|m| m.id == id)
                .ok_or("unknown host module")?;
            #[cfg(all(windows, feature = "multiuser"))]
            let module = if module.id == streaming_seat_helpers::MODULE.id {
                // Preserve the machine pin and staging gate on individual CLI commands.
                streaming_seat_helpers::updater_module(action)?
            } else {
                module
            };
            endpoint(&[module])?.call_json::<()>("command", &json!({"id": id, "action": action}))?;
            Ok(())
        }
        _ => Err("usage: modules list | modules status|check|update|rollback ID | modules updater status|check|update|rollback|policy|tick [ID_OR_MODE] | modules updater channel stable|pre-release|canary".into()),
    }
}
