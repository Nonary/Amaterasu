use super::*;
use crate::database::MAX_EXTERNAL_SETTINGS;
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use std::path::PathBuf;
use vibeshine_sdk::settings::{Choice, Component, Field, FieldKind};

struct TempDb(PathBuf);

impl TempDb {
    fn new() -> Self {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).unwrap();
        Self(std::env::temp_dir().join(format!(
            "vibeshine-settings-{}.sqlite",
            data_encoding::HEXLOWER.encode(&nonce)
        )))
    }

    fn open(&self) -> Database {
        Database::open(&self.0).unwrap()
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn schema(sources: &[&str]) -> Schema {
    Schema {
        title: "Capture".into(),
        fields: vec![Field {
            key: "source".into(),
            label: "Source".into(),
            description: None,
            kind: FieldKind::Choice {
                default: sources[0].into(),
                options: sources
                    .iter()
                    .map(|&source| Choice {
                        value: source.into(),
                        label: source.into(),
                    })
                    .collect(),
            },
        }],
        components: vec![Component::Field {
            key: "source".into(),
        }],
    }
}

fn edits(key: &str, value: &str) -> Values {
    [(key.into(), value.into())].into()
}

fn verified(id: &str) -> VerifiedModule {
    let publisher = SigningKey::from_bytes(&[1; 32]);
    let artifact = b"approved test worker";
    let signed = publisher.sign(&crate::signing_message(id, artifact).unwrap());
    VerifiedModule::verify(
        id,
        &publisher
            .verifying_key()
            .to_public_key_pem(Default::default())
            .unwrap(),
        artifact.to_vec(),
        &signed.to_bytes(),
    )
    .unwrap()
}

#[test]
fn edits_are_scoped_validated_revisioned_and_durable() {
    let file = TempDb::new();
    let db = file.open();
    let (_, unrelated) = db.initialize_builtin("capture", |_, _| Ok(())).unwrap();
    unrelated.put(SETTINGS_KEY, b"unrelated").unwrap();
    let registry = PluginSettings::new(db);
    let first = registry
        .register_builtin("capture", schema(&["single", "dual"]))
        .unwrap();
    let other = registry
        .register_builtin("backup", schema(&["dual", "single"]))
        .unwrap();
    let revision = first.snapshot().unwrap().revision;
    assert!(matches!(
        registry.save("capture", revision, edits("source", "unknown")),
        Err(Error::InvalidValue)
    ));
    assert!(matches!(
        registry.save("capture", revision, edits("extra", "dual")),
        Err(Error::InvalidValue)
    ));

    let race = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let save = || {
            race.wait();
            registry.save("capture", revision, edits("source", "dual"))
        };
        let a = scope.spawn(save);
        let b = scope.spawn(save);
        let results = [a.join().unwrap(), b.join().unwrap()];
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert!(
            results
                .iter()
                .any(|result| matches!(result, Err(Error::Conflict)))
        );
    });
    assert_eq!(other.snapshot().unwrap().revision, revision);
    assert_eq!(
        unrelated.get(SETTINGS_KEY).unwrap().as_deref(),
        Some(&b"unrelated"[..])
    );

    let reopened = PluginSettings::new(file.open());
    let reader = reopened
        .register_builtin("capture", schema(&["single", "dual"]))
        .unwrap();
    let saved = reader.snapshot().unwrap();
    assert_eq!(saved.revision, revision + 1);
    assert_eq!(saved.get::<String>("source").unwrap(), "dual");
}

#[test]
fn a_retired_choice_requires_an_explicit_repair() {
    let file = TempDb::new();
    let first = PluginSettings::new(file.open());
    let reader = first
        .register_builtin("capture", schema(&["windows", "retired"]))
        .unwrap();
    let current = reader.snapshot().unwrap();
    let saved = first
        .save("capture", current.revision, edits("source", "retired"))
        .unwrap();

    let reopened = PluginSettings::new(file.open());
    let reader = reopened
        .register_builtin("capture", schema(&["windows", "other"]))
        .unwrap();
    assert_eq!(reader.snapshot(), Err(Error::InvalidValue));
    let catalog = reopened.catalog().unwrap();
    assert_eq!(catalog.len(), 1);
    let current = &catalog[0];
    assert_eq!(current.invalid_fields, ["source"]);
    assert_eq!(current.snapshot.get::<String>("source").unwrap(), "windows");
    assert!(matches!(
        reopened.save(
            "capture",
            saved.snapshot.revision,
            edits("source", "windows")
        ),
        Err(Error::Conflict)
    ));
    assert!(matches!(
        reopened.save("capture", current.snapshot.revision, Values::new()),
        Err(Error::InvalidValue)
    ));
    reopened
        .save(
            "capture",
            current.snapshot.revision,
            edits("source", "other"),
        )
        .unwrap();
    assert_eq!(
        reader.snapshot().unwrap().get::<String>("source").unwrap(),
        "other"
    );
}

#[test]
fn a_corrupt_external_registration_leaves_other_plugins_visible() {
    use vibeshine_sdk::state::StateStore;

    let file = TempDb::new();
    let db = file.open();
    let registry = PluginSettings::new(db.clone());
    registry
        .register_builtin("capture", schema(&["windows"]))
        .unwrap();
    let malformed = db.scoped(format!(
        "settings:publisher:{}:example.broken",
        "a".repeat(64)
    ));
    malformed
        .put(SETTINGS_KEY, b"corrupt stored bytes")
        .unwrap();
    let catalog = registry.catalog().unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].id, "capture");
}

#[test]
fn catalog_admission_is_atomic_and_never_hides_committed_entries() {
    let file = TempDb::new();
    let first = PluginSettings::new(file.open());
    let second = PluginSettings::new(file.open());
    let declaration = schema(&["one", "two"]);
    let original = verified("display");
    first
        .register_verified(&original, declaration.clone())
        .unwrap();
    for index in 1..MAX_EXTERNAL_SETTINGS - 1 {
        first
            .register_verified(&verified(&format!("worker-{index}")), declaration.clone())
            .unwrap();
    }

    let race = std::sync::Barrier::new(2);
    let register = |registry: &PluginSettings, id: &str| {
        let module = verified(id);
        race.wait();
        registry.register_verified(&module, declaration.clone())
    };
    std::thread::scope(|scope| {
        let a = scope.spawn(|| register(&first, "race-a"));
        let b = scope.spawn(|| register(&second, "race-b"));
        let results = [a.join().unwrap(), b.join().unwrap()];
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert!(
            results
                .iter()
                .any(|result| matches!(result, Err(Error::LimitExceeded)))
        );
    });
    assert_eq!(first.catalog().unwrap().len(), MAX_EXTERNAL_SETTINGS);
    let mut revised_declaration = declaration.clone();
    revised_declaration.title = "Revised display".into();
    first
        .register_verified(&original, revised_declaration)
        .unwrap();

    // An owner that sorts first used to consume a slot in the public query.
    // Simulate a database edited by an older tool outside the broker's limits.
    let raw = rusqlite::Connection::open(&file.0).unwrap();
    let corrupt = format!("settings:publisher:{}:broken", "0".repeat(64));
    raw.execute(
        "INSERT INTO module_records VALUES (?1, ?2, ?3)",
        rusqlite::params![corrupt, SETTINGS_KEY, &b"invalid record"[..]],
    )
    .unwrap();
    let existing = format!("settings:{}", original.owner());
    let overflow = format!("settings:publisher:{}:overflow", "f".repeat(64));
    raw.execute("INSERT INTO module_records SELECT ?1, key, value FROM module_records WHERE owner=?2 AND key=?3", rusqlite::params![overflow, existing, SETTINGS_KEY]).unwrap();
    let catalog = second.catalog().unwrap();
    assert_eq!(catalog.len(), MAX_EXTERNAL_SETTINGS + 1);
    let display = catalog
        .iter()
        .find(|entry| entry.id.ends_with(".display"))
        .unwrap();
    second
        .save(
            &display.id,
            display.snapshot.revision,
            edits("source", "two"),
        )
        .unwrap();
    assert!(matches!(
        second.register_verified(&verified("over-cap"), declaration),
        Err(Error::LimitExceeded)
    ));
}

#[test]
fn overlapping_schemas_keep_explicit_choices_for_reintroduced_fields() {
    let file = TempDb::new();
    let first = PluginSettings::new(file.open());
    let second = PluginSettings::new(file.open());
    let module = verified("display");
    let original_schema = schema(&["one", "two"]);
    let original_reader = first
        .register_verified(&module, original_schema.clone())
        .unwrap();
    let original = first.catalog().unwrap().pop().unwrap();
    first
        .save(
            &original.id,
            original.snapshot.revision,
            edits("source", "two"),
        )
        .unwrap();

    let renamed_schema = |key: &str| {
        let mut declaration = original_schema.clone();
        declaration.fields[0].key = key.into();
        declaration.components[0] = Component::Field { key: key.into() };
        declaration
    };
    let alternate = renamed_schema("alternate");
    let another = renamed_schema("another");
    let race = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            race.wait();
            first.register_verified(&module, alternate.clone())
        });
        let b = scope.spawn(|| {
            race.wait();
            second.register_verified(&module, another)
        });
        let a = a.join().unwrap().unwrap().snapshot().unwrap();
        let b = b.join().unwrap().unwrap().snapshot().unwrap();
        assert!(a.values.contains_key("alternate"));
        assert!(b.values.contains_key("another"));
    });

    first.register_verified(&module, alternate.clone()).unwrap();
    let active = second.catalog().unwrap().pop().unwrap();
    assert!(!active.snapshot.values.contains_key("source"));
    assert!(matches!(
        second.save(&active.id, active.snapshot.revision, edits("source", "one")),
        Err(Error::InvalidValue)
    ));
    second
        .save(
            &active.id,
            active.snapshot.revision,
            edits("alternate", "two"),
        )
        .unwrap();

    let old_view = original_reader.snapshot().unwrap();
    assert_eq!(old_view.get::<String>("source").unwrap(), "two");
    assert!(!old_view.values.contains_key("alternate"));
    assert_eq!(second.catalog().unwrap()[0].schema, alternate);

    let registry = PluginSettings::new(file.open());
    let again = registry
        .register_verified(&module, original_schema)
        .unwrap()
        .snapshot()
        .unwrap();
    assert_eq!(again.get::<String>("source").unwrap(), "two");
    let again = registry
        .register_verified(&module, alternate)
        .unwrap()
        .snapshot()
        .unwrap();
    assert_eq!(again.get::<String>("alternate").unwrap(), "two");
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn builtin_api_exposes_only_granted_settings_and_keeps_operator_edits() {
    use crate::interfaces::{SessionInterfaces, WorkerAccount};
    use vibeshine_sdk::{
        interfaces::{InterfaceError, Method, worker::Router},
        settings::peer::{Reply, Setting},
    };
    const API: Method<(), ()> = Method::new("capture.api", 1, 0, "status");
    const SOURCE: Setting<String> = Setting::new(API.interface, 1, "source");
    for (edits_policy, require_admin) in [
        (PeerEdits::Allow, false),
        (PeerEdits::Deny, false),
        (PeerEdits::AdminOnly, false),
        (PeerEdits::Allow, true),
    ] {
        let file = TempDb::new();
        let registry = PluginSettings::new(file.open());
        let schema = schema(&["single", "dual"]);
        let reader = if edits_policy == PeerEdits::Allow {
            registry.register_builtin("capture", schema)
        } else {
            registry.register_builtin_with_peer_edits("capture", schema, edits_policy)
        }
        .unwrap();
        let mut graph = SessionInterfaces::new(WorkerAccount::for_test())
            .unwrap()
            .with_settings(registry.clone());
        graph
            .register_builtin("capture", API.interface, 1, &[], |_, _| {
                let mut router = Router::new(API.interface, 1, 0);
                router.add(API, |_, (), decision| decision.fulfill(Ok(())))?;
                Ok(router)
            })
            .unwrap();
        let grants = [SOURCE.grant()];
        if require_admin {
            graph.set_admin_operations(&grants).unwrap();
        }
        let caller = graph.builtin("other", &grants).unwrap();
        let owner = graph.builtin("capture", &grants).unwrap();
        assert_eq!(SOURCE.revision(&owner), Err(InterfaceError::Denied));
        assert_eq!(API.call(&caller, &()), Err(InterfaceError::Denied));
        let rev = reader.snapshot().unwrap().revision;
        let write = SOURCE.set(&caller, rev, "dual".into());
        if edits_policy == PeerEdits::Allow && !require_admin {
            assert_eq!(write, Ok(Reply::Revision(rev + 1)));
        } else {
            assert_eq!(write, Err(InterfaceError::Denied));
            assert_eq!(SOURCE.revision(&caller), Err(InterfaceError::Denied));
            assert_eq!(reader.snapshot().unwrap().revision, rev);
            registry
                .save("capture", rev, edits("source", "dual"))
                .unwrap();
        }
        assert_eq!(
            reader.snapshot().unwrap().get::<String>("source").unwrap(),
            "dual"
        );
    }
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn private_read_after_restart_does_not_publish_a_peer_api() {
    use vibeshine_sdk::{interfaces::InterfaceError, settings::peer::Change};
    let file = TempDb::new();
    let db = file.open();
    let module = verified("capture");
    let declaration = schema(&["single", "dual"]);
    let old = PluginSettings::for_worker(&db, &module).unwrap();
    old.publish(declaration.clone()).unwrap();
    let worker = Arc::new(PluginSettings::for_worker(&db, &module).unwrap());
    worker.snapshot().unwrap();
    let peer = PeerSettings::worker(worker.clone());
    assert_eq!(
        peer.edit("source", Change::Revision, |_| true),
        Err(InterfaceError::Denied)
    );
    worker.publish(declaration).unwrap();
    assert!(peer.edit("source", Change::Revision, |_| true).is_ok());
}
