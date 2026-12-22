#![cfg(target_os = "linux")]
use serde_json::json;
use std::{fs, path::Path, process::Command};
use vibeshine_module_state::updates::Package;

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
    let image = b"#!/bin/sh\nprintf '%s\\n' \"$@\" \"$VIBESHINE_PYROWAVE_LIBRARY\"\n";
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
            .env_remove("VIBESHINE_PYROWAVE_LIBRARY")
            .env("VIBESHINE_BUNDLE_UPDATES", root.join("bundle.json"))
            .env("VIBESHINE_WEB_DIR", root.join("missing-assets"))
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
