//! The signed test worker is this executable. Bubblewrap launches it as /worker.
#[cfg(target_os = "linux")]
fn main() -> Result<(), vibeshine_module_state::Error> {
    use data_encoding::HEXLOWER;
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use rusqlite::Connection;
    use std::{fs, path::Path, sync::Arc};
    use vibeshine_module_state::{
        Database, PluginSettings, VerifiedModule, package_worker, signing_message,
    };
    use vibeshine_sdk::drivers::Requirement;
    use vibeshine_sdk::settings::{Component, Field, FieldKind, Schema};
    use vibeshine_sdk::state::{
        Change, Check, JsonState, ProtectedStateStore, StateError, StateStore, worker::WorkerState,
    };

    if std::env::args().next().as_deref() == Some("/worker") {
        return WorkerState::run_with_context(|state, _, decision| {
            // These are real host paths. The worker mount namespace exposes neither.
            assert!(!Path::new(env!("CARGO_MANIFEST_DIR")).exists());
            assert!(!Path::new("/proc").exists());
            assert!(std::env::var_os("HOME").is_none());
            if let Some(path) = state.get_json::<String>("probe-path")? {
                assert!(fs::File::open(&path).is_err());
                assert!(fs::OpenOptions::new().write(true).open(&path).is_err());
                state.delete("probe-path")?;
            }
            let previous = state.get_json::<u32>("runs")?;
            match previous {
                None => assert!(state.list("")?.is_empty()),
                Some(_) => assert_eq!(state.list("")?, vec!["runs"]),
            }
            state.register_settings(Schema {
                title: "Sample worker".into(),
                fields: vec![Field {
                    key: "enabled".into(),
                    label: "Enabled".into(),
                    description: None,
                    kind: FieldKind::Boolean { default: false },
                }],
                components: vec![Component::Field {
                    key: "enabled".into(),
                }],
            })?;
            assert_eq!(
                state.settings_reader().snapshot()?.get::<bool>("enabled")?,
                previous.is_some()
            );
            assert!(state.get("config/v1")?.is_none());
            state.put_json("runs", &(previous.unwrap_or(0) + 1))?;
            assert_eq!(state.get_secret("private"), Err(StateError::Unavailable));
            assert_eq!(
                state.compare_exchange_secret("private", None, Some(b"secret")),
                Err(StateError::Unavailable)
            );
            assert!(!Path::new("/run/vibeshine-protected").exists());
            assert!(state.get("private")?.is_none());
            state.delete("private")?;
            *decision = vibeshine_sdk::outcome::Decision::fulfilled();
            Ok(())
        });
    }

    let art = fs::read(std::env::current_exe()?)?;
    let verify = |id: &str, seed: u8, bytes: Vec<u8>| {
        let signing = SigningKey::from_bytes(&[seed; 32]);
        let sig = signing.sign(&signing_message(id, &bytes)?);
        VerifiedModule::verify(
            id,
            &signing
                .verifying_key()
                .to_public_key_pem(Default::default())?,
            bytes,
            &sig.to_bytes(),
        )
    };
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce)?;
    let path = std::env::temp_dir().join(format!(
        "module-state-test-{}.sqlite",
        HEXLOWER.encode(&nonce)
    ));
    let db = Database::open(&path)?;
    let (_, core) = db.initialize_builtin("vibeshine-core", |_, _| Ok(()))?;
    core.put("private", b"paired device")?;
    let missing = verify(
        "example.missing-driver",
        1,
        package_worker(
            art.clone(),
            br#"{"version":1,"drivers":[{"id":"test.unregistered-driver","requirement":"required"}]}"#,
        )?,
    )?;
    for error in [
        missing.run(&db).unwrap_err(),
        missing.run_with_protected_state(&db).unwrap_err(),
    ] {
        assert_eq!(
            error.to_string(),
            "worker has an unavailable required driver"
        );
    }
    let claims = db.driver_dependencies()?;
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].module, "example.missing-driver");
    assert_eq!(claims[0].dependency.requirement, Requirement::Required);
    // A replacement signed by the same publisher can drop its manifest entirely.
    let replacement = verify("example.missing-driver", 1, art.clone())?;
    replacement.run(&db)?;
    assert!(db.driver_dependencies()?.is_empty());
    db.remove_module_data(&replacement)?;
    // An embedder can preflight before it chooses the consumer's database.
    assert!(missing.run(&db).is_err());
    let prepared = replacement
        .prepare_launch(None, &vibeshine_sdk::logging::Logger::stderr("test"))?
        .unwrap();
    use vibeshine_module_state::interfaces::{SessionInterfaces, WorkerMedia};
    SessionInterfaces::new(None)?.run_consumer_with_media(
        &db,
        prepared,
        &[],
        &WorkerMedia::default(),
    )?;
    assert!(db.driver_dependencies()?.is_empty());
    db.remove_module_data(&replacement)?;

    let a = verify("vibeshine-core", 1, art.clone())?;
    let b = verify(
        "example.second",
        1,
        package_worker(
            art.clone(),
            br#"{"version":1,"drivers":[{"id":"test.unregistered-driver","requirement":"optional"}]}"#,
        )?,
    )?;
    let c = verify("vibeshine-core", 2, art.clone())?;
    for worker in [&a, &b, &c] {
        worker.run(&db)?;
    }
    let claims = db.driver_dependencies()?;
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].module, "example.second");
    assert_eq!(claims[0].dependency.requirement, Requirement::Optional);
    use sha2::{Digest, Sha256};
    let publisher = SigningKey::from_bytes(&[1; 32]).verifying_key();
    let id = format!(
        "publisher-{}.vibeshine-core",
        HEXLOWER.encode(&Sha256::digest(publisher.as_bytes()))
    );
    let settings = PluginSettings::new(db.clone());
    let catalog = serde_json::to_value(settings.catalog()?)?;
    let rows = catalog.as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row["values"]["enabled"] == false));
    let original = rows.iter().find(|row| row["id"] == id).unwrap();
    settings.save(
        &id,
        original["revision"].as_u64().unwrap(),
        [("enabled".into(), true.into())].into(),
    )?;
    // Give the next worker the actual host database path to check OS confinement
    // independently of the SDK. The path is ordinary JSON module data in this test.
    let host_read = Connection::open(&path)?;
    let safe_path =
        host_read.query_row("SELECT json_quote(?1)", [path.to_str().unwrap()], |row| {
            row.get::<_, String>(0)
        })?;
    host_read.execute("INSERT INTO module_records SELECT owner, 'probe-path', ?1 FROM module_records WHERE key='runs'",
        [safe_path.as_bytes()])?;
    drop(host_read);
    // New signed artifact, same publisher and ID: update in place.
    let mut updated = art;
    updated.extend_from_slice(b"version two");
    verify("vibeshine-core", 1, updated)?.run(&db)?;
    assert_eq!(
        core.get("private")?.as_deref(),
        Some(b"paired device".as_slice())
    );
    assert_eq!(core.list("")?, ["private"]);
    let values = || -> Result<Vec<Vec<u8>>, vibeshine_module_state::Error> {
        let read = Connection::open(&path)?;
        let mut rows =
            read.prepare("SELECT value FROM module_records WHERE key='runs' ORDER BY value")?;
        Ok(rows
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    };
    assert_eq!(values()?, [b"1", b"1", b"2"]);
    db.remove_module_data(&b)?;
    assert!(db.driver_dependencies()?.is_empty());
    assert_eq!(values()?, [b"1", b"2"]);
    let remaining = serde_json::to_value(settings.catalog()?)?;
    let rows = remaining.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row["values"]["enabled"] == (row["id"] == id))
    );

    // Concurrent conditional writes see the same baseline exactly once.
    let handles = (0..8)
        .map(|_| {
            let core = Arc::clone(&core);
            std::thread::spawn(move || {
                core.apply(
                    &[Check {
                        key: "once".into(),
                        expected: None,
                    }],
                    &[Change::Put {
                        key: "once".into(),
                        value: vec![1],
                    }],
                )
            })
        })
        .collect::<Vec<_>>();
    let outcomes = handles
        .into_iter()
        .map(|h| h.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(outcomes.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        outcomes
            .iter()
            .filter(|r| **r == Err(StateError::Conflict))
            .count(),
        7
    );
    drop(core);
    drop(settings);
    drop(db);
    fs::remove_file(path)?;
    println!(
        "Signed worker isolation, publisher and module separation, update, purge, and atomic writes passed."
    );
    Ok(())
}
#[cfg(not(target_os = "linux"))]
fn main() {}
