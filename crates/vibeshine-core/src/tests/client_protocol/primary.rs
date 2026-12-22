//! Standalone replacement primary. No bundled protocol or clipboard installed.
use super::*;
use std::path::PathBuf;
use std::time::Instant;

fn service(db: &Database) -> Service {
    let mut s = Service::minimal(db, |pairing| {
        let pairing = super::menu::install(pairing);
        if let Some(path) = std::env::var_os("VIBESHINE_TEST_CLIENT_PRIMARY") {
            signed::install(pairing, &path, "example.orchard", false).0
        } else {
            pairing
                .with_client_protocol("example.orchard", orchard::Orchard)
                .unwrap()
        }
    });
    s.enable_streaming();
    s
}

#[test]
fn replacement_primary_controls_the_proof_format_but_cannot_skip_device_authentication() {
    let db = Database::new();
    let s = service(&db);
    let device = Device::new();
    let secret = b"test phrase";
    let otp = s
        .pairing
        .protocol
        .invite("test phrase", Some("Pocket".into()))
        .unwrap();
    let salt = HEXLOWER.encode(&SALT);
    let hello = device.hello("test");
    let request = |v: &[u8]| format!("{hello}&orchardProof={}", HEXLOWER.encode(v));
    let wrong = crate::identity::hash(&[otp.as_bytes(), salt.as_bytes(), secret]);
    s.assert_denial(&http(&s.server, &request(&wrong)), ReasonCode::AuthInvalid);
    let expected = crate::identity::hash(&[salt.as_bytes(), otp.as_bytes(), secret]);
    let start = http(&s.server, &request(&expected));
    assert!(!s.pairing.host.trusted(&device.cert).unwrap());
    let (pin, proof, matched) = continue_transcript(&s, &device, start, &otp);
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
    assert_eq!(
        field(&get(&s, &device, "/serverinfo"), "OrchardVersion"),
        "1"
    );
    assert!(s.pairing.host.trusted(&device.cert).unwrap());
    s.assert_denial(
        &http(&s.server, &request(&expected)),
        ReasonCode::AuthInvalid,
    );
}

#[test]
fn replacement_primary_serves_only_configured_names_and_pins_the_command_at_launch() {
    let db = Database::new();
    let s = service(&db);
    let d = Device::new();
    let other = Device::new();
    for device in [&d, &other] {
        s.pairing.host.trust(&device.cert, None).unwrap();
        save(&s, device, json!({"favorites":true}));
    }
    let path = db.0.with_extension("orchard");
    let configure = |text: &str| {
        let cmd = format!("printf '{text}' >> '{}'", path.display());
        apollo::configure_plugin(
            &s.pairing,
            json!({"favorites": json!([{"name":"Refresh","cmd":cmd}]).to_string()}),
        );
    };
    configure("ran");
    let list = || get(&s, &d, "/orchard/actions");
    let post = |device: &Device, index: &str| {
        dialect::exchange(
            &s,
            device,
            &format!("POST /orchard/actions/{index} HTTP/1.1\r\nContent-Length: 0\r\n\r\n"),
        )
    };
    let denied = |reply: String| assert_raw_denial(&s, &reply, ReasonCode::AuthorizationDenied);
    denied(list());
    assert_eq!(field(&get(&s, &d, START), "gamesession"), "1");
    let session = s
        .server
        .handler
        .sessions
        .as_ref()
        .unwrap()
        .connect_fixture();
    denied(post(&other, "0"));
    assert_eq!(list().split_once("\r\n\r\n").unwrap().1, r#"["Refresh"]"#);
    assert!(post(&d, "bad").starts_with("HTTP/1.1 400"));
    assert!(post(&d, "9").starts_with("HTTP/1.1 500"));
    assert!(!path.exists());
    assert!(post(&d, "0").starts_with("HTTP/1.1 200"));
    let until = Instant::now() + Duration::from_secs(2);
    while !std::fs::read(&path).is_ok_and(|v| v == b"ran") {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(5));
    }
    configure("changed");
    assert!(list().starts_with("HTTP/1.1 500"));
    assert!(post(&d, "0").starts_with("HTTP/1.1 500"));
    configure("ran");
    save(&s, &d, json!({"favorites":false}));
    denied(list());
    denied(post(&d, "0"));
    assert_eq!(std::fs::read(&path).unwrap(), b"ran");
    session.pause();
    std::fs::remove_file(&path).unwrap();
}

#[test]
#[ignore = "requires the built console, Playwright and Chromium"]
fn replacement_console_in_browser() {
    let db = Database::new();
    let s = service(&db);
    let web = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web");
    let assets = std::env::var_os("VIBESHINE_WEB_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| web.join("dist"));
    let store = crate::catalog_store::CatalogStore::new(s.pairing.host.database.clone());
    store.update(None, |_| Ok(vec![json!({"uuid":"1c844635-147c-4cf7-96d0-11b0514d6140","cmd":"never-run","name":"Test & Sample"})])).unwrap();
    let admin = apollo::admin(&s, &assets);
    let result = std::process::Command::new(web.join("node_modules/.bin/playwright"))
        .args([
            "test",
            "client-primary.spec.ts",
            "--reporter=line",
            "--output",
        ])
        .arg(db.0.with_extension("playwright"))
        .current_dir(&web)
        .env(
            "VIBESHINE_PRIMARY_TEST_URL",
            format!("https://{}", admin.local_addr()),
        )
        .status()
        .unwrap();
    assert!(result.success());
}
