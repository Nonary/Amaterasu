//! The host signs this test executable for three sandboxed roles. A separate
//! host service counts actual layer entries independently of worker reports.
#[cfg(target_os = "linux")]
mod linux {
    mod plans;
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use serde_json::json;
    use std::{
        io,
        path::Path,
        time::{Duration, Instant},
    };
    use vibeshine_module_state::{
        Database, Error, PluginSettings, VerifiedModule,
        interfaces::{Grant, SessionInterfaces, WorkerAccess, WorkerMedia},
        package_worker,
        permissions::{self, Action, Decision, Review, Status},
        signing_message,
    };
    use vibeshine_sdk::{
        Worker,
        interfaces::{
            InterfaceError, Method,
            worker::{Router, layer},
        },
        privileges::{EffectiveGrants, Level, Operation, WORKER_INTERFACE, WORKER_MAJOR},
        state::{StateError, StateStore, worker::private},
    };

    const READ: Method<(), u32> = Method::new("fixture.counter", 1, 0, "read");
    const WRITE: Method<(), u32> = Method::new("fixture.counter", 1, 0, "write");
    const TAP: Method<(), u32> = Method::new("fixture.witness", 1, 0, "visit");

    fn operation(method: Method<(), u32>) -> Operation {
        Operation {
            interface: method.interface.into(),
            major: method.major,
            operation: method.operation.into(),
        }
    }

    fn serve() -> Result<(), Error> {
        let grants = EffectiveGrants::from_env()?.ok_or("missing worker grant view")?;
        assert_eq!(grants.level(), Level::User);
        assert!(grants.revision() > 0);
        if grants.allows(WORKER_INTERFACE, WORKER_MAJOR, "audio_plan") {
            return plans::serve(&grants);
        }
        let allowed = |m: Method<(), u32>| grants.allows(m.interface, m.major, m.operation);
        if allowed(READ) {
            Worker::run_with_context(|host, _, decision| -> Result<(), Error> {
                assert!(READ.available(host)?);
                assert_eq!(READ.call(host, &())?, 7);
                // Configured but absent from the signed request.
                assert!(!allowed(TAP));
                assert_eq!(TAP.call(host, &()), Err(InterfaceError::Denied));
                assert_eq!(WRITE.available(host)?, allowed(WRITE));
                if allowed(WRITE) {
                    assert_eq!(WRITE.call(host, &())?, 21);
                } else {
                    // Exercise both wire paths regardless of the SDK snapshot.
                    assert_eq!(WRITE.call(host, &()), Err(InterfaceError::Denied));
                    assert!(matches!(
                        WRITE.call_reported(host, &()),
                        Err(InterfaceError::Denied)
                    ));
                }
                if grants.allows(WORKER_INTERFACE, WORKER_MAJOR, "state") {
                    host.put("value", b"yes")?;
                    assert_eq!(host.get("value")?.as_deref(), Some(&b"yes"[..]));
                } else {
                    assert_eq!(host.get("value"), Err(StateError::Unavailable));
                }
                decision.fulfill(Ok(()))
            })?;
        } else if allowed(TAP) {
            let host = private()?;
            // This deployment permits private state, but the layer never requested it.
            assert_eq!(host.get("value"), Err(StateError::Unavailable));
            layer::wrap_method(WRITE, 0, |caller, (), next, _, _| {
                assert!(caller.ends_with(":perm.consumer") || caller == "builtin:perm.host");
                TAP.call(host, &())?;
                next.original()
            })?;
        } else {
            assert!(grants.operations().is_empty());
            let mut router = Router::new(READ.interface, 1, 0);
            router.add(READ, |_, (), decision| Ok(decision.fulfill(7)))?;
            router.add(WRITE, |caller, (), decision| {
                assert!(caller.ends_with(":perm.consumer") || caller == "builtin:perm.host");
                Ok(decision.fulfill(21))
            })?;
            router.publish()?;
        }
        Ok(())
    }

    fn signed(
        id: &str,
        required: &[Operation],
        optional: &[Operation],
    ) -> Result<VerifiedModule, Error> {
        let manifest = json!({
            "version": 2, "drivers": [], "reuse": "after_process_exit",
            "privileges": { "level": "user", "required": required, "optional": optional }
        });
        let artifact = package_worker(
            VerifiedModule::read_artifact(&std::env::current_exe()?)?,
            &serde_json::to_vec(&manifest)?,
        )?;
        let key = SigningKey::from_bytes(&[47; 32]);
        let signature = key.sign(&signing_message(id, &artifact)?);
        VerifiedModule::verify(
            id,
            &key.verifying_key().to_public_key_pem(Default::default())?,
            artifact,
            &signature.to_bytes(),
        )
    }

    fn review(db: &Database, suffix: &str) -> Result<Review, Error> {
        permissions::list(db)?
            .into_iter()
            .find(|r| r.owner.ends_with(suffix))
            .ok_or_else(|| format!("no signed review for {suffix}").into())
    }

    fn decide(
        db: &Database,
        r: &Review,
        action: Action,
        optional: &[Operation],
    ) -> Result<Review, Error> {
        permissions::decide(
            db,
            Decision {
                owner: r.owner.clone(),
                artifact: r.artifact.clone(),
                scope: r.scope.clone(),
                revision: r.revision,
                action,
                optional: optional.to_vec(),
            },
        )
    }

    fn session(db: &Database) -> Result<SessionInterfaces, Error> {
        Ok(SessionInterfaces::new(None)?.with_settings(PluginSettings::new(db.clone())))
    }

    fn stack(
        db: &Database,
        provider: &VerifiedModule,
        layer: &VerifiedModule,
    ) -> Result<SessionInterfaces, Error> {
        let mut registry = session(db)?;
        registry.register_builtin("perm.witness", TAP.interface, 1, &[], |_, _| {
            let mut visits = 0;
            let mut router = Router::new(TAP.interface, 1, 0);
            router.add(TAP, move |caller, (), decision| {
                if caller.ends_with(":perm.layer") {
                    visits += 1;
                } else {
                    assert_eq!(caller, "builtin:perm.host");
                }
                Ok(decision.fulfill(visits))
            })?;
            Ok(router)
        })?;
        registry.register(provider, READ.interface, 1)?;
        registry.register_layer_with_access(
            layer,
            READ.interface,
            1,
            &[WRITE.operation.into()],
            &WorkerMedia::default(),
            &WorkerAccess {
                grants: vec![Grant::method(TAP)],
                private_state: true,
            },
        )?;
        Ok(registry)
    }

    fn exercise(path: &Path) -> Result<(), Error> {
        let db = Database::open(path)?;
        plans::exercise(&db)?;
        let provider = signed("perm.provider", &[], &[])?;
        let layer = signed("perm.layer", &[operation(TAP)], &[])?;
        let optional = [
            operation(WRITE),
            Operation {
                interface: WORKER_INTERFACE.into(),
                major: WORKER_MAJOR,
                operation: "state".into(),
            },
        ];
        let consumer = signed("perm.consumer", &[operation(READ)], &optional)?;
        let grants = [
            Grant::method(READ),
            Grant::method(WRITE),
            Grant::method(TAP),
        ];

        assert!(
            session(&db)?
                .register(&provider, READ.interface, 1)
                .is_err()
        );
        let pending = review(&db, ":perm.provider")?;
        let denied = decide(&db, &pending, Action::Deny, &[])?;
        assert!(
            session(&db)?
                .register(&provider, READ.interface, 1)
                .is_err()
        );
        let Err(stale) = decide(&db, &pending, Action::Approve, &[]) else {
            panic!("stale decision replaced a denial")
        };
        assert_eq!(
            stale.downcast_ref::<StateError>(),
            Some(&StateError::Conflict)
        );
        decide(&db, &denied, Action::Approve, &[])?;

        // An unapproved mandatory layer blocks only the operation it covers.
        {
            let registry = stack(&db, &provider, &layer)?;
            let client = registry.builtin("perm.host", &grants)?;
            assert_eq!(READ.call(&client, &())?, 7);
            assert_eq!(WRITE.call(&client, &()), Err(InterfaceError::Unavailable));
        }
        decide(&db, &review(&db, ":perm.layer")?, Action::Approve, &[])?;
        let registry = stack(&db, &provider, &layer)?;
        let client = registry.builtin("perm.host", &grants)?;
        let run = || registry.run_consumer(&db, &consumer, &grants);
        assert!(run().is_err());
        let pending = review(&db, ":perm.consumer")?;
        assert!(decide(&db, &pending, Action::Approve, &[operation(TAP)]).is_err());
        let limited = decide(&db, &pending, Action::Approve, &[])?;
        assert_eq!(limited.approved, [operation(READ)]);
        run()?;
        assert_eq!(TAP.call(&client, &())?, 0);
        let revoked = decide(&db, &limited, Action::Revoke, &[])?;
        assert!(run().is_err());
        let enabled = decide(&db, &revoked, Action::Approve, &optional)?;
        run()?;
        assert_eq!(TAP.call(&client, &())?, 1);
        // Even a deployment change on an undeclared operation has its own
        // review. It must neither borrow nor invalidate the original grant.
        assert!(registry.run_consumer(&db, &consumer, &grants[..2]).is_err());
        assert!(permissions::list(&db)?.iter().any(|r| {
            r.owner == enabled.owner
                && r.artifact == enabled.artifact
                && r.scope != enabled.scope
                && r.status == Status::Pending
        }));
        run()?;
        assert_eq!(TAP.call(&client, &())?, 2);

        // A local revocation closes the live layer without bypassing it.
        decide(&db, &review(&db, ":perm.layer")?, Action::Revoke, &[])?;
        assert!(WRITE.call(&client, &()).is_err());
        assert_eq!(TAP.call(&client, &())?, 2);
        assert_eq!(READ.call(&client, &())?, 7);

        // A separate operator process commits a revocation while both
        // providers and the original caller are still held by this graph.
        assert!(
            std::process::Command::new(std::env::current_exe()?)
                .arg("--revoke-provider")
                .arg(path)
                .status()?
                .success()
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while READ.call(&client, &()).is_ok() {
            assert!(
                Instant::now() < deadline,
                "revoked provider still serving calls"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(TAP.call(&client, &())?, 2);
        let reopened = Database::open(path)?;
        assert!(
            session(&reopened)?
                .register(&provider, READ.interface, 1)
                .is_err()
        );
        decide(
            &reopened,
            &review(&reopened, ":perm.provider")?,
            Action::Approve,
            &[],
        )?;

        // after_process_exit protects this exact owner. A fresh launch must
        // become possible after the revoked process exits, even with old handles.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut fresh = session(&reopened)?;
        loop {
            match fresh.register(&provider, READ.interface, 1) {
                Ok(()) => break,
                Err(error)
                    if error
                        .downcast_ref::<io::Error>()
                        .is_some_and(|e| e.kind() == io::ErrorKind::WouldBlock)
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(error) => return Err(error),
            }
        }
        assert_eq!(READ.call(&fresh.builtin("perm.host", &grants)?, &())?, 7);
        assert!(READ.call(&client, &()).is_err());
        assert_eq!(TAP.call(&client, &())?, 2);
        Ok(())
    }

    pub fn run() -> Result<(), Error> {
        let mut args = std::env::args_os();
        if args.next().as_deref() == Some("/worker".as_ref()) {
            return serve();
        }
        if args.next().as_deref() == Some("--revoke-provider".as_ref()) {
            let db = Database::open(Path::new(&args.next().unwrap()))?;
            decide(&db, &review(&db, ":perm.provider")?, Action::Revoke, &[])?;
            return Ok(());
        }
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce)?;
        let path = std::env::temp_dir().join(data_encoding::HEXLOWER.encode(&nonce));
        let result = exercise(&path);
        std::fs::remove_file(path)?;
        result?;
        println!(
            "Signed worker approval, operation grants, live revocation and replacement passed."
        );
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn main() -> Result<(), vibeshine_module_state::Error> {
    linux::run()
}

#[cfg(not(target_os = "linux"))]
fn main() {}
