//! Same signed graph for both decisions. The file itself is the witness.
use super::*;
use std::fs;
use vibeshine_module_state::session_config;
use vibeshine_sdk::privileges::FileAction;

const COPY: Method<(), bool> = Method::new("fixture.export", 1, 0, "copy");

pub(super) fn handles(grants: &EffectiveGrants) -> bool {
    grants.allows(WORKER_INTERFACE, 1, "file.read.input")
        || (grants.allows(WORKER_INTERFACE, 1, "settings")
            && std::env::var_os(vibeshine_sdk::state::worker::STDIO_SETTINGS_ENV).is_some())
}

pub(super) fn serve(grants: &EffectiveGrants) -> Result<(), Error> {
    let standard = grants.allows(WORKER_INTERFACE, 1, "settings")
        && grants.allows(WORKER_INTERFACE, 1, "state");
    if grants.allows(WORKER_INTERFACE, 1, "settings") && !standard {
        use vibeshine_sdk::settings::{Field, FieldKind, Schema};
        return Worker::run_with_context(|host, _, decision| -> Result<(), Error> {
            host.register_settings(Schema::from_fields(
                "Example",
                [Field {
                    key: "enabled".into(),
                    label: "Enabled".into(),
                    description: None,
                    kind: FieldKind::Boolean { default: true },
                }],
            )?)?;
            assert!(host.settings_reader().snapshot()?.get::<bool>("enabled")?);
            assert_eq!(host.get("k"), Err(StateError::Unavailable));
            assert!(private().is_err());
            assert_eq!(grants.operations().len(), 1);
            decision.fulfill(Ok(()))
        });
    }
    let files = private()?;
    if standard {
        // Neither role opted into legacy private_state in the graph.
        let mut data = vibeshine_sdk::state::PrivateFiles::data(files);
        let owner = if grants.level() == Level::Admin {
            b"provider"
        } else {
            b"consumer"
        };
        if let Some(saved) = data.read("local")? {
            assert_eq!(saved, owner);
        } else {
            data.write("local", owner)?;
        }
    } else {
        assert_eq!(files.get("k"), Err(StateError::Unavailable));
    }
    assert_eq!(files.read_file("output"), Err(StateError::Unavailable));
    assert_eq!(
        files.write_file("input", b"no"),
        Err(StateError::Unavailable)
    );
    if grants.level() == Level::Admin {
        // Even a reviewed provider with no other outbound services needs a live call.
        assert_eq!(
            files.write_file("output", b"early"),
            Err(StateError::Unavailable)
        );
        let mut router = Router::new(COPY.interface, 1, 0);
        let mut last_call = None;
        router.add(COPY, move |_, (), decision| {
            let id = vibeshine_sdk::interfaces::worker::CallId::current().unwrap();
            if let Some(previous) = last_call.replace(id) {
                // An old request cannot borrow authority from a later invocation.
                let late = std::thread::spawn(move || {
                    previous.run(|| files.write_file("output", b"late"))
                });
                assert_eq!(late.join().unwrap(), Err(StateError::Unavailable));
            }
            let bytes = files.read_file("input").unwrap();
            let allowed = files.write_file("output", &bytes).is_ok();
            // A denied operation must leave this channel usable.
            assert_eq!(files.read_file("input").unwrap(), bytes);
            Ok(decision.fulfill(allowed))
        })?;
        router.publish()?;
    } else {
        Worker::run_with_context(|host, _, decision| -> Result<(), Error> {
            assert_eq!(files.read_file("input")?, b"approved");
            let write = grants.allows(WORKER_INTERFACE, 1, "file.write.output");
            if !write {
                assert_eq!(
                    files.write_file("output", b"no"),
                    Err(StateError::Unavailable)
                );
            }
            assert_eq!(COPY.call(host, &())?, write);
            assert_eq!(COPY.call(host, &())?, write);
            decision.fulfill(Ok(()))
        })?;
    }
    Ok(())
}

pub(super) fn exercise(db: &Database, path: &Path) -> Result<(), Error> {
    let dir = path.with_extension("files");
    fs::create_dir(&dir)?;
    let result = configured(db, path, &dir, 2).and_then(|()| configured(db, path, &dir, 3));
    fs::remove_dir_all(&dir)?;
    result
}

fn configured(db: &Database, database: &Path, dir: &Path, version: u8) -> Result<(), Error> {
    let key = SigningKey::from_bytes(&[52; 32]);
    fs::write(
        dir.join("pub"),
        key.verifying_key().to_public_key_pem(Default::default())?,
    )?;
    let package = |id: &str, format: u8, privileges| -> Result<serde_json::Value, Error> {
        let image = package_worker(
            VerifiedModule::read_artifact(&std::env::current_exe()?)?,
            &serde_json::to_vec(&json!({"version":format,"drivers":[],"privileges":privileges}))?,
        )?;
        let sig = format!("{id}.sig");
        fs::write(
            dir.join(&sig),
            key.sign(&signing_message(id, &image)?).to_bytes(),
        )?;
        fs::write(dir.join(id), image)?;
        Ok(json!({"id":id,"executable":id,"pinned_key":"pub","signature":sig}))
    };
    let input = dir.join("in");
    let output = dir.join("out");
    fs::write(&input, b"approved")?;
    fs::write(&output, b"original data")?;
    let read = FileAction::Read.operation("input")?;
    let write = FileAction::Write.operation("output")?;
    let wrong = FileAction::Write.operation("input")?;
    let provider = package(
        &format!("fixture.writer.v{version}"),
        version,
        json!({"level":"admin","required":[read, write]}),
    )?;
    let consumer = package(
        &format!("fixture.reader.v{version}"),
        version,
        json!({"level":"user","required":[read, Grant::method(COPY)],"optional":[write,wrong]}),
    )?;
    let settings = package(
        &format!("fixture.preferences.only.v{version}"),
        2,
        json!({
            "required":[{"interface":WORKER_INTERFACE, "major":1, "operation":"settings"}],
            "optional":[read,write]
        }),
    )?;
    let graph = dir.join("graph");
    fs::write(
        &graph,
        serde_json::to_vec(&json!({
            "files":[
                {"name":"input","path":input,"access":"read"},
                {"name":"output","path":output,"access":"write"}
            ],
            "providers":[{"package":provider,"interface":COPY.interface,"major":1}],
            "consumers":[{"package":consumer,"grants":[Grant::method(COPY)]},
                         {"package":settings,"grants":[]}]
        }))?,
    )?;
    let mut reviews = session_config::review(db, &graph)?;
    let settings = reviews.pop().unwrap();
    let consumer = reviews.pop().unwrap();
    decide(db, &settings, Action::Approve, &[])?;
    let provider = reviews.pop().unwrap();
    assert_eq!(provider.private_defaults, version == 3);
    assert_eq!(consumer.private_defaults, version == 3);
    assert_eq!(consumer.files["input"], input);
    assert_eq!(consumer.files["output"], output);
    assert!(provider.scope.contains(output.to_str().unwrap()));
    assert!(consumer.available.contains(&write));
    assert!(!consumer.available.contains(&wrong));
    assert!(decide(db, &consumer, Action::Approve, &[wrong]).is_err());
    permissions::decide_local(
        db,
        Decision {
            owner: provider.owner,
            artifact: provider.artifact,
            scope: provider.scope,
            revision: provider.revision,
            action: Action::Approve,
            confirm_combinations: vec![],
            optional: vec![],
        },
    )?;
    let readonly = decide(db, &consumer, Action::Approve, &[])?;
    session_config::run(database, &graph)?;
    assert_eq!(fs::read(&output)?, b"original data");
    let approved = if version == 3 {
        decide(db, &readonly, Action::Extend, &[write])?
    } else {
        let readonly = decide(db, &readonly, Action::Revoke, &[])?;
        decide(db, &readonly, Action::Approve, &[write])?
    };
    session_config::run(database, &graph)?;
    assert_eq!(fs::read(&output)?, b"approved");
    assert_eq!(fs::read(&input)?, b"approved");
    decide(db, &approved, Action::Revoke, &[])?;
    assert!(session_config::run(database, &graph).is_err());
    fs::rename(&output, dir.join(format!("old-{version}")))?;
    fs::write(&output, b"different")?;
    let changed = session_config::review(db, &graph)?;
    assert!(changed.iter().all(|r| r.status == Status::Pending));
    assert_ne!(changed[1].scope, consumer.scope);
    assert_eq!(fs::read(output)?, b"different");
    println!(
        "Settings only, named files, scoped Admin provider, optional write, revocation and replacement passed."
    );
    Ok(())
}
