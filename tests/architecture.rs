use std::collections::BTreeSet;
use std::process::Command;

use streaming_host_network_reporting::ReasonCode;

#[test]
fn registry_codes_are_permanent_unique_and_round_trip() {
    let expected = BTreeSet::from([
        "AUTH_INVALID",
        "AUTHORIZATION_DENIED",
        "ENCRYPTION_REQUIRED",
        "HTTP_INVALID_REQUEST",
        "RTSP_INVALID_FRAME",
        "RTSP_DEADLINE_EXCEEDED",
        "CONTROL_DEADLINE_EXCEEDED",
        "CAPTURE_NO_VIABLE_BACKEND",
        "INPUT_NO_VIABLE_BACKEND",
        "ENCODER_NO_VIABLE_BACKEND",
        "STREAM_CAPACITY_EXHAUSTED",
        "VIDEO_PROBE_DEADLINE_EXCEEDED",
        "APPLICATION_EXITED_UNSUCCESSFULLY",
        "APPLICATION_LAUNCH_FAILED",
        "STREAM_PREPARATION_PENDING",
        "STREAM_PROFILE_INCOMPATIBLE",
        "STREAM_TARGET_UNAVAILABLE",
        "STREAM_PREREQUISITE_UNAVAILABLE",
        "STREAM_PREPARATION_DEADLINE_EXCEEDED",
        "PLUGIN_INIT_FAILED",
        "PLUGIN_CLEANUP_FAILED",
        "DISPLAY_CONFIG_FAILED",
        "HDR_UNAVAILABLE",
        "VRR_UNAVAILABLE",
        "OPTION_UNSUPPORTED",
        "PERFORMANCE_DEGRADED",
        "PLUGIN_NETWORK_IO_FAILED",
        "PLUGIN_NETWORK_AUTHORIZED",
        "SESSION_ENDED_NORMALLY",
    ]);
    let registered = ReasonCode::ALL
        .iter()
        .map(|reason| reason.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(registered, expected);
    assert_eq!(registered.len(), ReasonCode::ALL.len());
    for &reason in ReasonCode::ALL {
        assert_eq!(ReasonCode::from_code(reason.as_str()), Some(reason));
    }
    assert_eq!(ReasonCode::from_code("UNREGISTERED_CODE"), None);
}

#[test]
fn base_plugin_apis_have_no_dependencies_and_the_host_uses_both() {
    let reporting = "streaming-host-network-reporting";
    let sdk = "streaming-host-sdk";
    for (directory, root, allowed) in [
        ("sdk/host-plugins", reporting, BTreeSet::from([reporting])),
        ("sdk/host", sdk, BTreeSet::from([sdk])),
        (
            ".",
            "vibeshine",
            BTreeSet::from(["vibeshine", "streaming-host-services", reporting, sdk]),
        ),
    ] {
        let tree = Command::new(env!("CARGO"))
            .current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(directory))
            .args([
                "tree",
                "--locked",
                "--offline",
                if root == sdk {
                    "--no-default-features"
                } else {
                    "--all-features"
                },
                "--target",
                "all",
                "--edges",
                "normal,build,dev",
                "--prefix",
                "none",
                "--format",
                "{p}",
                "-p",
                root,
            ])
            .output()
            .expect("run Cargo dependency boundary check");
        assert!(
            tree.status.success(),
            "{}",
            String::from_utf8_lossy(&tree.stderr)
        );
        let output = String::from_utf8(tree.stdout).expect("UTF-8 package tree");
        let packages = output
            .lines()
            .filter_map(|line| {
                if line.starts_with('[') {
                    return None;
                }
                line.split_whitespace().next()
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(packages, allowed, "{root} dependency boundary");
    }
}

#[test]
fn executable_wrappers_delegate_to_the_sdk() {
    for (executable, runtime) in [
        ("vibeshine-host", "streaming-host-runtime"),
        ("vibeshine-module-state", "streaming-host-module-state"),
        ("vibeshine-multiuser", "streaming-host-multiuser"),
    ] {
        let tree = Command::new(env!("CARGO"))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "tree",
                "--locked",
                "--offline",
                "--target",
                "all",
                "--edges",
                "normal,build",
                "--depth",
                "1",
                "--prefix",
                "none",
                "--format",
                "{p}",
                "-p",
                executable,
            ])
            .output()
            .expect("run Cargo dependency boundary check");
        assert!(
            tree.status.success(),
            "{}",
            String::from_utf8_lossy(&tree.stderr)
        );
        let output = String::from_utf8(tree.stdout).unwrap();
        let packages: Vec<_> = output
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .collect();
        assert_eq!(
            packages,
            [executable, runtime],
            "{executable} production dependencies"
        );
    }
}
