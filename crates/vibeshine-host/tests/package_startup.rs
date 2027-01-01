#![cfg(target_os = "linux")]
use serde_json::json;
use std::{fs, path::Path, process::Command};
use streaming_host_module_state::updates::Package;

#[test]
fn host_channels_persist_across_processes_and_respect_custom_sources() {
    let root = std::env::temp_dir().join(format!("vibeshine-channels-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let custom = root.join("custom.json");
    fs::write(&custom, "{}").unwrap();
    let run = |args: &[&str], external: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vibeshine-core"));
        cmd.current_dir(&root)
            .env("HOME", &root)
            .env("XDG_STATE_HOME", root.join("state"))
            .env_remove("STREAMING_MODULES")
            .env_remove("STREAMING_MODULAR_HOST")
            .args(["modules", "updater"])
            .args(args);
        if external {
            cmd.env("STREAMING_MODULES", &custom);
        }
        cmd.output().unwrap()
    };
    let report = |args: &[&str], external| -> serde_json::Value {
        let output = run(args, external);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let initial = report(&["status"], false);
    assert_eq!(initial["channel"], "stable");
    assert!(
        initial["modules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "host.management.console" && entry["configured"] == true)
    );
    for channel in ["pre-release", "stable"] {
        assert_eq!(report(&["channel", channel], false)["channel"], channel);
        assert_eq!(report(&["status"], false)["channel"], channel);
    }
    assert!(!run(&["channel", "canary"], false).status.success());
    assert!(report(&["status"], true)["channel"].is_null());
    assert!(!run(&["channel", "pre-release"], true).status.success());
    assert_eq!(report(&["status"], false)["channel"], "stable");
    let path = root.join("state/vibeshine2/module-channels.json");
    assert!(path.with_extension("installed").is_dir());
    assert!(!path.exists());
    assert_eq!(fs::read(custom).unwrap(), b"{}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn launcher_selects_only_the_installed_verified_bundle() {
    let root = std::env::temp_dir().join(format!("vibeshine-startup-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let openssl = |args: &[&str]| {
        assert!(
            Command::new("openssl")
                .args(args)
                .current_dir(&root)
                .status()
                .unwrap()
                .success()
        );
    };
    openssl(&["genpkey", "-algorithm", "ED25519", "-out", "signing.key"]);
    openssl(&[
        "pkey",
        "-in",
        "signing.key",
        "-pubout",
        "-out",
        "publisher.pem",
    ]);
    fs::write(
        root.join("bundle.json"),
        json!({
            "pinned_key":"publisher.pem",
            "updates":{"version":"1.0.0","directory":"store","repository":root.join("repo")}
        })
        .to_string(),
    )
    .unwrap();
    // A disposable executable acknowledges exactly the arguments it received.
    let image = b"#!/bin/sh\nprintf '%s\\n' \"$@\" \"$STREAMING_PYROWAVE_LIBRARY\"\n";
    fs::write(root.join("fixture"), image).unwrap();
    let target = format!("linux-{}", std::env::consts::ARCH);
    assert!(
        Command::new("python3")
            .current_dir(&root)
            .arg(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../scripts/publish_plugin_update.py")
            )
            .args([
                "repo",
                "vibeshine-core",
                &target,
                "1.0.1",
                "fixture",
                "signing.key"
            ])
            .status()
            .unwrap()
            .success()
    );
    let bundle = Package::bundle(&root.join("bundle.json")).unwrap();
    let release = bundle
        .verify_release(
            &fs::read(root.join("repo").join(bundle.target()).join("latest.json")).unwrap(),
        )
        .unwrap();
    bundle.stage(&release, image.to_vec()).unwrap();
    assert!(bundle.installed_bundle().unwrap().is_none());
    bundle.install(&release).unwrap();
    let launch = || {
        Command::new(env!("CARGO_BIN_EXE_vibeshine-core"))
            .current_dir(&root)
            .args(["serve", "test.sqlite", "--init-port", "50001"])
            .env_remove("STREAMING_PYROWAVE_LIBRARY")
            .env("VIBESHINE_BUNDLE_UPDATES", root.join("bundle.json"))
            .env("STREAMING_WEB_DIR", root.join("missing-assets"))
            .output()
            .unwrap()
    };
    let result = launch();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let library = Path::new(env!("CARGO_BIN_EXE_vibeshine-core"))
        .canonicalize()
        .unwrap()
        .with_file_name("pyrowave")
        .join("libpyrowave-shared.so.1.0.0");
    assert_eq!(
        result.stdout,
        format!(
            "serve\ntest.sqlite\n--init-port\n50001\n{}\n",
            library.display()
        )
        .as_bytes()
    );
    let path = bundle.installed_bundle().unwrap().unwrap();
    fs::write(path, b"#!/bin/sh\necho changed\n").unwrap();
    let result = launch();
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert!(String::from_utf8_lossy(&result.stderr).contains("web assets missing"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn application_reports_its_own_identity() {
    let output = Command::new(env!("CARGO_BIN_EXE_vibeshine-core"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    let product: serde_json::Value = serde_json::from_str(include_str!(
        "../../../packaging/windows/setup/Product.json"
    ))
    .unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        format!("Amaterasu {}", product["Version"].as_str().unwrap())
    );
}
