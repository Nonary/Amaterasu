//! The launcher authenticates and activates one complete host selection. A
//! distribution update is therefore a single transaction in the SDK console.
use super::{Error, Selection, activation, release_source};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
};
use streaming_host_runtime::ModuleUpdates;

const PUBLIC_FEEDS: [&str; 2] = [
    "https://github.com/Nonary/Amaterasu-Modules/releases/download/host-v1-linux-x64",
    "https://github.com/Nonary/Amaterasu-Modules/releases/download/host-v1-windows-x64",
];

pub(super) fn public_feed() -> &'static str {
    PUBLIC_FEEDS[usize::from(cfg!(windows))]
}

// GitHub release assets have a flat namespace. Private mirrors retain objects/<digest>.
fn resource<'a>(base: &str, name: &'a str) -> &'a str {
    if PUBLIC_FEEDS.contains(&base) {
        name.strip_prefix("objects/").unwrap_or(name)
    } else {
        name
    }
}

const HOST: &str = "amaterasu.host";
const METADATA_LIMIT: usize = 4 * 1024 * 1024;
static RUNNING: OnceLock<Selection> = OnceLock::new();
struct Report {
    row: Value,
    stamp: Option<std::time::SystemTime>,
}
static LAST_REPORT: Mutex<Option<Report>> = Mutex::new(None);

fn stamp(selection: &Selection) -> Option<std::time::SystemTime> {
    selection
        .directory
        .with_file_name("selection.json")
        .metadata()
        .ok()?
        .modified()
        .ok()
}

pub(super) fn restart(report: &Value) -> bool {
    if !report["modules"].as_array().is_some_and(|rows| {
        rows.iter()
            .any(|row| row["id"] == HOST && row["deployment"]["restart"] == true)
    }) {
        return false;
    }
    // A CLI rollback may have canceled the pending release during a stream.
    // A changed journal needs a new verified report on the maintenance tick.
    let (Ok(cached), Ok(selection)) = (LAST_REPORT.try_lock(), registered()) else {
        return false;
    };
    cached
        .as_ref()
        .and_then(|r| r.stamp)
        .is_some_and(|seen| Some(seen) == stamp(selection))
}

pub(super) fn register(selection: Selection) -> Result<(), Error> {
    RUNNING
        .set(selection)
        .map_err(|_| "duplicate host selection".into())
}

pub(super) fn registered() -> Result<&'static Selection, Error> {
    RUNNING.get().ok_or_else(|| "no verified selection".into())
}

fn control(action: &str, dir: Option<&Path>, id: Option<&str>) -> Result<Value, Error> {
    let output = Command::new(std::env::current_exe()?)
        .args(["generation", action])
        .args(dir)
        .args(id)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "the installed verifier rejected {action}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

pub(super) fn status() -> Result<Value, Error> {
    control("status", None, None)
}

// Only accept coordinates from an authenticated inspection. The launcher
// rechecks the entire directory, including all hashes, during stage.
fn download_objects(
    dir: &Path,
    checked: &Value,
    mut fetch: impl FnMut(&str, usize) -> Result<Vec<u8>, Error>,
) -> Result<(), Error> {
    let objects = dir.join("objects");
    fs::create_dir(&objects)?;
    for (id, module) in checked["next"]["modules"]
        .as_object()
        .ok_or("missing signed modules")?
    {
        if checked["active"]["modules"][id]["sha256"] == module["sha256"] {
            continue;
        }
        let digest = module["sha256"].as_str().ok_or("missing signed hash")?;
        let size = module["size"].as_u64().ok_or("missing signed length")?;
        if digest.len() != 64
            || !digest.bytes().all(|b| b.is_ascii_hexdigit())
            || !(1..=536_870_912).contains(&size)
        {
            return Err("invalid signed object".into());
        }
        let file = objects.join(digest);
        if !file.exists() {
            let bytes = fetch(&format!("objects/{digest}"), size as usize)?;
            if bytes.len() as u64 != size {
                return Err("incomplete module download".into());
            }
            fs::write(file, bytes)?;
        }
    }
    Ok(())
}

impl Selection {
    pub(super) fn operation(&self, action: &str, id: Option<&str>) -> Result<Value, Error> {
        if action == "rollback" {
            return control("rollback", None, id);
        }
        if !matches!(action, "update" | "check") {
            return Err("unsupported host operation".into());
        }
        let source = release_source::source(
            &std::env::current_exe()?,
            std::env::var_os("AMATERASU_RELEASE_FEED"),
            std::env::var_os("AMATERASU_RELEASE_PROVIDER").is_some(),
        )?;
        let scratch;
        let mut remote = None;
        let directory = if let Some(url) = source
            .as_deref()
            .and_then(|v| v.to_str())
            .filter(|v| v.starts_with("https://"))
        {
            let channel = self.resolve_feed(PathBuf::new())?;
            let mut base = url.trim_end_matches('/').to_owned();
            if !channel.as_os_str().is_empty() {
                base.push('/');
                base.push_str(channel.to_str().ok_or("invalid release channel")?);
            }
            scratch = tempfile::tempdir()?;
            let metadata = streaming_updates::fetch_https(&base, "release.json", METADATA_LIMIT)?;
            fs::write(scratch.path().join("release.json"), metadata)?;
            remote = Some(base);
            scratch.path().to_owned()
        } else {
            self.resolve_feed(release_source::feed_directory(
                &std::env::current_exe()?,
                source.map(PathBuf::from),
            )?)?
        };
        let checked = control("inspect", Some(&directory), id)?;
        if action == "check" {
            return Ok(checked);
        }
        if checked["changed"].as_array().is_some_and(Vec::is_empty) {
            return status();
        }
        if let Some(base) = remote {
            download_objects(&directory, &checked, |name, limit| {
                streaming_updates::fetch_https(&base, resource(&base, name), limit)
            })?;
        }
        control("stage", Some(&directory), id)
    }
}

fn row(running: u64, state: &Value, offer: Option<&Value>, changed: bool) -> Value {
    let active = state["active"]["sequence"].as_u64();
    let pending = state["pending"]["sequence"].as_u64();
    let selected = pending.or(active).map(|n| n.to_string());
    let available = offer.filter(|r| {
        r["changed"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    });
    json!({
        "id": HOST, "contract": "signed-host/1", "configured": true,
        "bundled": selected, "selected": selected, "changed": changed,
        "available": available.and_then(|r| r["next"]["sequence"].as_u64()).map(|n| n.to_string()),
        "can_rollback": pending.is_some() || state["previous"].is_number(),
        "error": null,
        "deployment": {
            "running": running.to_string(),
            "restart": pending.is_some() || active != Some(running),
            "modules": state["active"]["modules"].as_object().map(|m| m.len()),
            "changes": available.map(|r| &r["changed"]).or_else(|| pending.map(|_| &state["reversible"])),
            "failed": state["failed"].as_u64().filter(|n| Some(*n) > active && pending.is_none()),
            "rollback": state["reversible"],
        }
    })
}

fn job<'a>(action: &'a str, argument: Option<&str>, report: &'a Value) -> Option<&'a str> {
    match (action, argument) {
        ("check" | "update", None | Some(HOST)) | ("rollback", Some(HOST)) => Some(action),
        ("tick", None) => match (report["scheduled_action"].as_str(), report["mode"].as_str()) {
            (Some("check"), Some("check")) => Some("check"),
            (Some("update"), Some("install")) => Some("update"),
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn run(
    sdk: ModuleUpdates,
    action: &str,
    argument: Option<&str>,
) -> Result<Value, Error> {
    let selection = registered()?;
    let mut report = if argument == Some(HOST) && matches!(action, "check" | "update" | "rollback")
    {
        sdk("status", None)?
    } else {
        sdk(action, argument)?
    };
    let operation = job(action, argument, &report);
    let mut cached = LAST_REPORT
        .lock()
        .map_err(|_| "host update report unavailable")?;
    // Feed checks follow SDK policy. Local state may also change via the CLI.
    let last = cached.as_ref().and_then(|r| r.stamp);
    if operation.is_some() || action == "status" || last.is_none() || last != stamp(selection) {
        let result = operation
            .map(|op| selection.operation(op, None))
            .transpose();
        let mut seen = stamp(selection);
        let state = match &result {
            Ok(Some(state)) if operation != Some("check") => Ok(state.clone()),
            _ => status(),
        };
        let mut entry = match state {
            Ok(mut state) => {
                let changed = operation == Some("rollback")
                    || operation == Some("update") && !state["pending"].is_null();
                let refreshed = selection.refresh(&mut state);
                let offer = result
                    .as_ref()
                    .ok()
                    .and_then(Option::as_ref)
                    .filter(|_| operation == Some("check"));
                let mut entry = row(activation::running(selection), &state, offer, changed);
                if refreshed.is_err() {
                    entry["error"] = json!(
                        "The updated data could not be loaded. The running host is unchanged."
                    );
                    entry["deployment"]["restart"] = json!(false);
                    entry["changed"] = json!(false);
                    seen = None;
                }
                entry
            }
            Err(_) => {
                seen = None;
                let running = activation::running(selection).to_string();
                json!({
                    "id": HOST, "configured": true, "changed": false, "can_rollback": false,
                    "bundled": running, "selected": running,
                    "available": null, "error": "The signed host selection is unavailable."
                })
            }
        };
        if result.is_err() {
            entry["error"] =
                json!("The signed host update failed. Check the release source and selection.");
        }
        *cached = Some(Report {
            row: entry,
            stamp: seen,
        });
    } else if let Some(last) = cached.as_mut() {
        last.row["changed"] = json!(false);
    }
    report["modules"]
        .as_array_mut()
        .ok_or("invalid SDK update report")?
        .push(
            cached
                .as_ref()
                .ok_or("missing host update report")?
                .row
                .clone(),
        );
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sdk_schedule_and_operator_scope_are_authoritative() {
        let install = json!({"mode":"install","scheduled_action":"update"});
        assert_eq!(job("tick", None, &install), Some("update"));
        assert_eq!(job("tick", None, &json!({"mode":"install"})), None);
        assert_eq!(
            job(
                "tick",
                None,
                &json!({"mode":"off","scheduled_action":"update"})
            ),
            None
        );
        assert_eq!(
            job(
                "tick",
                None,
                &json!({"mode":"check","scheduled_action":"check"})
            ),
            Some("check")
        );
        assert_eq!(job("check", Some(HOST), &install), Some("check"));
        assert_eq!(job("update", None, &install), Some("update"));
        assert_eq!(job("rollback", Some(HOST), &install), Some("rollback"));
        assert_eq!(job("update", Some("host.input.pointer"), &install), None);
        assert_eq!(job("rollback", None, &install), None);
        assert_eq!(job("channel", Some("stable"), &install), None);
    }

    #[test]
    fn host_row_distinguishes_the_active_process_from_a_pending_selection() {
        let mut state = json!({"active":{"sequence":12, "modules":{"host.ui":{}}}});
        let next = json!({"changed":["host.ui"],"next":{"sequence":13}});
        let offer = row(12, &state, Some(&next), false);
        assert_eq!(offer["available"], "13");
        assert_eq!(offer["deployment"]["restart"], false);
        state["pending"] = next["next"].clone();
        state["reversible"] = next["changed"].clone();
        let pending = row(12, &state, None, true);
        assert_eq!(pending["selected"], "13");
        assert_eq!(pending["can_rollback"], true);
        assert_eq!(pending["deployment"]["running"], "12");
        assert_eq!(pending["deployment"]["restart"], true);
        assert_eq!(pending["deployment"]["changes"], json!(["host.ui"]));
        assert!(pending["available"].is_null());
    }

    #[test]
    fn only_public_release_assets_use_flat_object_paths() {
        for url in PUBLIC_FEEDS {
            assert_eq!(resource(url, "objects/abc"), "abc");
        }
        assert_eq!(
            resource("https://example.org", "objects/abc"),
            "objects/abc"
        );
    }

    #[test]
    fn only_fetch_changed_content_once_and_enforce_its_size() {
        let before = "1".repeat(64);
        let after = "2".repeat(64);
        let checked = json!({
            "active":{"modules":{"a":{"sha256": before}}},
            "next":{"modules":{"a":{"sha256":before},"b":{"sha256":after,"size":2},
                               "c":{"sha256":after,"size":2}}}
        });
        let tmp = tempfile::tempdir().unwrap();
        let mut count = 0;
        download_objects(tmp.path(), &checked, |name, limit| {
            count += 1;
            assert_eq!(name, format!("objects/{after}"));
            assert_eq!(limit, 2);
            Ok(vec![1, 2])
        })
        .unwrap();
        assert_eq!(count, 1);
        let bad = tempfile::tempdir().unwrap();
        assert!(download_objects(bad.path(), &checked, |_, _| Ok(vec![1])).is_err());
        let unsafe_name = json!({"next":{"modules":{"bad":{"sha256":"../bad","size":4}}}});
        let empty = tempfile::tempdir().unwrap();
        assert!(download_objects(empty.path(), &unsafe_name, |_, _| panic!()).is_err());
    }
}
