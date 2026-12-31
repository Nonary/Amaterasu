//! Match the linked host's read-only module commands to the product channels.
//! No release check, publisher connection or module installation is needed.
#![cfg(all(
    target_arch = "x86_64",
    any(windows, all(target_os = "linux", target_env = "gnu"))
))]
use serde_json::Value;
use std::{collections::BTreeMap, path::Path, process::Command};

#[cfg(test)]
#[test]
fn linked_host_exposes_configured_modules_for_this_platform() {
    check_inventory(Path::new(env!("CARGO_BIN_EXE_vibeshine-core")));
}

pub fn check_inventory(app: &Path) {
    let modules: Value =
        serde_json::from_str(include_str!("../../../updates/channels.json")).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let work = scratch.path();
    let probe = |args: &[&str], expected: bool| {
        assert!(matches!(
            args,
            ["list"] | ["status", _] | ["updater", "status"]
        ));
        let mut cmd = Command::new(app);
        cmd.current_dir(work).env_clear().arg("modules").args(args);
        for k in ["PATH", "SystemRoot", "WINDIR", "COMSPEC", "PATHEXT", "LANG"] {
            if let Some(v) = std::env::var_os(k) {
                cmd.env(k, v);
            }
        }
        for k in [
            "HOME",
            "APPDATA",
            "LOCALAPPDATA",
            "USERPROFILE",
            "TEMP",
            "TMP",
            "TMPDIR",
            "XDG_STATE_HOME",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "XDG_DATA_HOME",
            "XDG_RUNTIME_DIR",
        ] {
            cmd.env(k, work);
        }
        let reply = cmd.output().unwrap();
        let reason = String::from_utf8(reply.stderr).unwrap();
        assert_eq!(reply.status.success(), expected, "{args:?} {reason}");
        if !expected {
            assert!(reason.contains("unknown host module"), "{args:?} {reason}");
            assert!(reply.stdout.is_empty());
        }
        String::from_utf8(reply.stdout).unwrap()
    };
    let list = probe(&["list"], true);
    let linked: BTreeMap<_, _> = list
        .lines()
        .map(|s| {
            let cols: Vec<_> = s.split('\t').collect();
            assert_eq!(cols.len(), 4);
            (cols[0], cols)
        })
        .collect();
    assert_eq!(linked.len(), list.lines().count());
    let status: Value = serde_json::from_str(&probe(&["updater", "status"], true)).unwrap();
    assert!(status["last_check"].is_null());
    assert_eq!(status["channel"], "stable");
    let mut mapped_keys = false;
    for module in modules["modules"].as_array().unwrap() {
        let id = module["id"].as_str().unwrap();
        let contract = module["contract"].as_str().unwrap();
        let platform = if cfg!(all(windows, target_env = "msvc")) {
            "x86_64-pc-windows-msvc"
        } else if cfg!(windows) {
            "x86_64-pc-windows-gnu"
        } else {
            "x86_64-unknown-linux-gnu"
        };
        if !module["targets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "any" || v == platform)
        {
            assert!(!linked.contains_key(id));
            probe(&["status", id], false);
            println!("PASS excluded {id}@{contract} unknown");
            continue;
        }
        let row = &linked[id];
        assert_eq!(row[1], contract);
        assert!(
            module["targets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == row[2])
        );
        let selected: Vec<_> = status["modules"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["id"] == id)
            .collect();
        assert_eq!(selected.len(), 1, "{id}");
        let entry = selected[0];
        assert_eq!(entry["configured"], true, "{id}");
        assert_eq!(entry["contract"], row[1]);
        assert_eq!(entry["target"], row[2]);
        for k in ["bundled", "selected"] {
            assert_eq!(entry[k], row[3]);
        }
        assert_eq!(entry["changed"], false);
        assert!(entry["error"].is_null());
        assert_eq!(
            probe(&["status", id], true).trim(),
            format!("{id} {}", row[3])
        );
        println!(
            "PASS selected {id}@{contract} bundled={} target={}",
            row[3], row[2]
        );
        mapped_keys |= id == "host.input.devices";
    }
    assert!(
        mapped_keys,
        "the keyboard mapping is shared by both platforms"
    );
    probe(&["status", "absent.module"], false);
    scratch.close().unwrap();
    println!("PASS unknown module refused, isolated state removed");
}
