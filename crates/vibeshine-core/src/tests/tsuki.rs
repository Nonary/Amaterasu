//! Optional cross-checkout integration. Fresh, private loopback pairings only.
use super::*;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

#[test]
#[ignore = "requires a local Tsuki checkout, built Linux backend and virtual KWin"]
fn paired_seats_through_tsuki() -> Result<(), Error> {
    run_seats(false)
}

#[test]
#[ignore = "requires a local Tsuki checkout, built Linux backend and virtual KWin"]
fn single_pairing_through_tsuki() -> Result<(), Error> {
    run_seats(true)
}

fn run_seats(single: bool) -> Result<(), Error> {
    let client = PathBuf::from(std::env::var_os("TSUKI_CHECKOUT").ok_or("Set TSUKI_CHECKOUT")?);
    let console = Database::new();
    let isolated = Database::new();
    let root = console.0.with_extension("tsuki");
    std::fs::DirBuilder::new().mode(0o700).create(&root)?;
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    let profiles = root.join("config/moonlight-7");
    std::fs::create_dir_all(&profiles)?;
    let start = |db: &Database, capability| -> Result<WebServerLayer, Error> {
        let mut s = Service::configure(db, |p| {
            let feature = ClientFeature {
                provider: "multiuser",
                exclusive: Some(vibeshine_sdk::session::ExclusiveLaunch {
                    namespace: "seat-v1",
                    selector: "pairedSeatV1",
                }),
                feature: "multiseat",
                version: 1,
                client: "core.multiseat",
                capability,
            };
            if single {
                apollo::install(p)
                    .with_client_feature(feature)
                    .unwrap()
                    .with_device_status(
                        ClientFeature {
                            feature: "multiseat-managed",
                            exclusive: None,
                            ..feature
                        },
                        |_| "session-worker",
                    )
                    .unwrap()
                    .with_session_worker(
                        feature.provider,
                        "seat-v1",
                        "isolated",
                        Box::new(move |_, _, _, _| simulated_desktop(feature)),
                    )
                    .unwrap()
            } else {
                p.with_client_feature(feature).unwrap()
            }
        });
        s.enable_streaming();
        // Like the unavailable capture fixture, never use the operator's display.
        disable_capture(&s.pairing)?;
        let device = Device::new();
        let (pin, proof, matched) = transcript(&s, &device, PIN);
        assert!(matched);
        assert_eq!(
            field(
                &pair_command(&s.server, "clientpairingsecret", &proof),
                "paired"
            ),
            "1"
        );
        assert_eq!(
            field(&https(&s.server, &pin, Some(&device), CONFIRM), "paired"),
            "1"
        );
        let port = s.server.http_addr().port();
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(profiles.join(format!("127.0.0.1_{port}.pair")))?;
        writeln!(
            file,
            "moonlight-7-profile-v1\n{}\n{}\n{port:016x}\n{}\n{}\n{}",
            s.pairing.host.id,
            s.server.https_addr().port(),
            HEXLOWER.encode(&device.cert),
            HEXLOWER.encode(device.key.secret_pkcs8_der()),
            HEXLOWER.encode(&pin)
        )?;
        s.server.start()
    };
    let local = start(&console, || Some("console"))?;
    let child = if single {
        None
    } else {
        Some(start(&isolated, || Some("isolated"))?)
    };
    let status = std::process::Command::new("python3")
        .arg(client.join("scripts/test-multiseat.py"))
        .arg(client.join("target/debug/moonlight-7"))
        .arg("--fixture")
        .arg(&root)
        .arg(local.http_addr().port().to_string())
        .arg(
            child
                .as_ref()
                .unwrap_or(&local)
                .http_addr()
                .port()
                .to_string(),
        )
        .status()?;
    assert!(status.success());
    Ok(())
}

pub(super) fn disable_capture(pairing: &Pairing) -> Result<(), Error> {
    let settings = pairing.plugin_settings();
    let catalog = serde_json::to_value(settings.catalog()?)?;
    let rev = catalog
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "vibeshine.virtual-screen")
        .unwrap()["revision"]
        .as_u64()
        .unwrap();
    settings.save(
        "vibeshine.virtual-screen",
        rev,
        [("card".into(), serde_json::json!((1 << 20) - 1))].into(),
    )?;

    Ok(())
}
