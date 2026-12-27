//! Self-signed v2 workers exercise the real broker without changing a physical
//! monitor. A host-only file lock independently witnesses the assigned lease.
#[cfg(any(target_os = "linux", windows))]
#[path = "fixtures/display_probe.rs"]
mod child;
#[cfg(any(target_os = "linux", windows))]
mod qualification {
    use super::child::{CLOSE, EXIT_IDLE, OPEN, deferred, worker};
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use std::{
        env,
        fs::{self, File, TryLockError},
        path::Path,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::{Duration, Instant},
    };
    use vibeshine_module_state::{
        Database, Error, PluginSettings, VerifiedModule,
        interfaces::{
            CallStage, DeferredDelegation, Delegation, Grant, SessionInterfaces, WorkerAccess,
            WorkerMedia,
        },
        package_worker,
        permissions::{self, Action, Decision, Review, Status},
        signing_message,
    };
    use vibeshine_sdk::{
        interfaces::{
            InterfaceError,
            display::{ID, PREPARE, RELEASE},
        },
        logging::{FailureAction, Warning},
        outcome::Decision as Outcome,
        privileges::{EffectiveGrants, Level, Operation},
    };

    fn signed(level: Level, release: bool) -> Result<VerifiedModule, Error> {
        let mut operations = vec![PREPARE.operation];
        if release {
            operations.push(RELEASE.operation);
        }
        let request: Vec<_> = operations
            .into_iter()
            .map(|operation| Operation {
                interface: ID.into(),
                major: 1,
                operation: operation.into(),
            })
            .collect();
        package("fixture.virtual", level, &request)
    }

    fn package(id: &str, level: Level, request: &[Operation]) -> Result<VerifiedModule, Error> {
        let manifest = serde_json::json!({
            "version":2, "drivers":[],
            "privileges":{"level":level, "required":request}
        });
        let package = package_worker(
            VerifiedModule::read_artifact(
                &match env::var_os("VIBESHINE_TEST_QUALIFICATION_WORKER") {
                    Some(path) => path.into(),
                    None => env::current_exe()?,
                },
            )?,
            &serde_json::to_vec(&manifest)?,
        )?;
        let key = SigningKey::from_bytes(&[53; 32]);
        let signature = key.sign(&signing_message(id, &package)?);
        VerifiedModule::verify(
            id,
            &key.verifying_key().to_public_key_pem(Default::default())?,
            package,
            &signature.to_bytes(),
        )
    }

    fn decision(r: &Review, action: Action) -> Decision {
        Decision {
            owner: r.owner.clone(),
            artifact: r.artifact.clone(),
            scope: r.scope.clone(),
            revision: r.revision,
            action,
            confirm_combinations: vec![],
            optional: vec![],
        }
    }

    fn review(db: &Database, module: &VerifiedModule, resource: &str) -> Review {
        permissions::list(db)
            .unwrap()
            .into_iter()
            .find(|r| r.artifact == module.artifact_digest() && r.scope.contains(resource))
            .unwrap()
    }

    fn held(path: &Path) -> bool {
        match File::options()
            .read(true)
            .write(true)
            .open(path)
            .unwrap()
            .try_lock()
        {
            Ok(()) => false,
            Err(TryLockError::WouldBlock) => true,
            Err(other) => panic!("could not check display ownership: {other}"),
        }
    }

    fn wait_released(path: &Path) {
        let end = Instant::now() + Duration::from_secs(3);
        while held(path) {
            assert!(
                Instant::now() < end,
                "display lease survived channel closure"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn exercise(dir: &Path, unavailable: bool) -> Result<(), Error> {
        let db = Database::open(&dir.join("state"))?;
        let seat = dir.join("seat-a");
        File::create_new(&seat)?;
        let opened = Arc::new(AtomicUsize::new(0));
        let session = |resource: &str| -> Result<SessionInterfaces, Error> {
            let mut graph =
                SessionInterfaces::new(None)?.with_settings(PluginSettings::new(db.clone()));
            let path = dir.join(resource);
            let calls = opened.clone();
            graph.register_display_adapter(
                "fixture.mock",
                resource,
                move |ctx, cancelled, decision| {
                    assert!(!cancelled());
                    let lock = File::options().read(true).write(true).open(&path).unwrap();
                    if lock.try_lock().is_err() {
                        *decision = Outcome::explained(
                            ctx.logger(),
                            Warning::new(
                                "The test seat is reserved",
                                "Another channel holds the lock",
                                "This worker has no lease",
                            )
                            .for_operation("display.prepare", FailureAction::FailOperation),
                        );
                        return Err(InterfaceError::Busy);
                    }
                    calls.fetch_add(1, Ordering::Relaxed);
                    ctx.defer_cleanup(move || {
                        drop(lock);
                        Ok(())
                    });
                    decision.fulfill(Ok(()))
                },
            )?;
            Ok(graph)
        };
        let grants = || vec![Grant::method(PREPARE), Grant::method(RELEASE)];
        let provider = |module: &VerifiedModule, resource| -> Result<SessionInterfaces, Error> {
            let mut graph = session(resource)?;
            graph.register_with_access(
                module,
                OPEN.interface,
                1,
                &WorkerMedia::default(),
                &WorkerAccess {
                    grants: grants(),
                    private_state: false,
                },
            )?;
            let owner = graph.provider_owner(OPEN.interface, 1).unwrap().to_owned();
            for (entry, effect) in [
                (Grant::method(OPEN), Grant::method(PREPARE)),
                (Grant::method(CLOSE), Grant::method(RELEASE)),
            ] {
                graph.delegate_service(Delegation {
                    origin: "builtin:fixture.host".into(),
                    provider: owner.clone(),
                    entry,
                    effect,
                })?;
            }
            Ok(graph)
        };
        let ordinary = signed(Level::User, true)?;
        assert!(provider(&ordinary, "seat-a").is_err());
        let denied = review(&db, &ordinary, "seat-a");
        assert!(denied.available.is_empty());
        assert!(permissions::decide_local(&db, decision(&denied, Action::Approve)).is_err());

        let admin = signed(Level::Admin, true)?;
        assert!(provider(&admin, "seat-a").is_err());
        let pending = review(&db, &admin, "seat-a");
        assert_eq!(pending.available.len(), 2);
        assert!(permissions::decide(&db, decision(&pending, Action::Approve)).is_err());
        let approval = permissions::decide_local(&db, decision(&pending, Action::Approve))?;
        assert!(provider(&admin, "seat-b").is_err());
        assert_eq!(review(&db, &admin, "seat-b").status, Status::Pending);
        assert_eq!(opened.load(Ordering::Relaxed), 0);
        let starting = provider(&admin, "seat-a");
        if unavailable {
            assert!(starting.is_err());
            assert_eq!(opened.load(Ordering::Relaxed), 0);
            println!("The unavailable Windows sandbox kept the Admin display worker inactive.");
            return Ok(());
        }
        let mut graph = starting?;
        // A separately reviewed User receives just this pair of typed methods.
        // It owns no display grant and cannot call the display broker directly.
        let operations = [
            Grant::method(OPEN),
            Grant::method(CLOSE),
            Grant::method(deferred::SUBMIT),
            Grant::method(deferred::SIGNAL),
            Grant::method(deferred::RESULT),
        ];
        let user = package("fixture.controller", Level::User, &operations)?;
        assert!(
            session("seat-a")?
                .run_consumer(&db, &user, &operations)
                .is_err()
        );
        let pending = review(&db, &user, "interface consumer");
        let controller_approval = permissions::decide(&db, decision(&pending, Action::Approve))?;
        for (entry, effect) in [
            (Grant::method(OPEN), Grant::method(PREPARE)),
            (Grant::method(CLOSE), Grant::method(RELEASE)),
        ] {
            graph.delegate_service(Delegation {
                origin: controller_approval.owner.clone(),
                provider: approval.owner.clone(),
                entry,
                effect,
            })?;
        }
        graph.delegate_deferred(DeferredDelegation {
            rule: Delegation {
                origin: controller_approval.owner.clone(),
                provider: approval.owner.clone(),
                entry: Grant::method(deferred::SUBMIT),
                effect: Grant::method(PREPARE),
            },
            ttl_ms: 30_000,
        })?;
        graph.run_consumer(&db, &user, &operations)?;
        wait_released(&seat);
        assert_eq!(opened.load(Ordering::Relaxed), 2);
        // The Admin process still has the second receipt. Once the User
        // activation has retired, even a fresh trigger cannot execute it.
        let trigger = graph.builtin("fixture.host", &operations)?;
        assert_eq!(deferred::run(&trigger)?.0, 0);
        assert!(!held(&seat));
        assert!(!deferred::SUBMIT.call(&trigger, &())?);
        let history = graph.recent_calls();
        for (stage, expected) in [
            (
                CallStage::Submission,
                vibeshine_sdk_security::Decision::Granted,
            ),
            (
                CallStage::Execution,
                vibeshine_sdk_security::Decision::Granted,
            ),
            (
                CallStage::Execution,
                vibeshine_sdk_security::Decision::Revoked,
            ),
        ] {
            assert!(history.iter().any(|event| event.stage == stage
                && event.delegated
                && event.decision == expected
                && event.effect == Grant::method(PREPARE)
                && event.chain.len() == 2
                && event.chain[0].owner == controller_approval.owner
                && event.chain[0].revision == controller_approval.revision
                && event.chain[1].owner == approval.owner
                && event.chain[1].entry == Some(Grant::method(deferred::SUBMIT))));
        }
        assert!(graph.recent_calls().iter().any(|event| event.delegated
            && event.chain[0].owner == controller_approval.owner
            && event.chain[1].owner == approval.owner
            && event.effect == Grant::method(PREPARE)
            && event.decision == vibeshine_sdk_security::Decision::Granted));
        let calls = [
            Grant::method(OPEN),
            Grant::method(CLOSE),
            Grant::method(EXIT_IDLE),
        ];
        let unprivileged = graph.builtin("fixture.viewer", &calls)?;
        assert_eq!(OPEN.call(&unprivileged, &())?.0, 0);
        assert_eq!(opened.load(Ordering::Relaxed), 2);
        assert!(!held(&seat));
        let controller = graph.builtin("fixture.host", &calls)?;
        let first = OPEN.call(&controller, &())?;
        assert!(held(&seat));
        assert!(!CLOSE.call(&unprivileged, &first)?);
        assert!(held(&seat));
        assert!(CLOSE.call(&controller, &first)?);
        let history = graph.recent_calls();
        assert!(
            history
                .iter()
                .any(|event| event.effect == Grant::method(PREPARE)
                    && event.chain.len() == 2
                    && event.chain[0].owner == "builtin:fixture.viewer"
                    && event.decision == vibeshine_sdk_security::Decision::Unapproved)
        );
        assert!(
            history
                .iter()
                .any(|event| event.effect == Grant::method(PREPARE)
                    && event.chain.len() == 2
                    && event.chain[0].owner == "builtin:fixture.host"
                    && event.chain[1].level == Level::Admin
                    && event.delegated
                    && event.decision == vibeshine_sdk_security::Decision::Granted)
        );
        wait_released(&seat);
        let second = OPEN.call(&controller, &())?;
        assert_ne!(first, second);
        assert!(!CLOSE.call(&controller, &first)?);
        assert!(held(&seat));
        let revoked = permissions::decide(&db, decision(&approval, Action::Revoke))?;
        assert!(OPEN.call(&controller, &()).is_err());
        wait_released(&seat);
        assert_eq!(opened.load(Ordering::Relaxed), 4);

        permissions::decide_local(&db, decision(&revoked, Action::Approve))?;
        {
            let next = provider(&admin, "seat-a")?;
            let fresh = next.builtin("fixture.host", &calls)?;
            let _third = OPEN.call(&fresh, &())?;
            assert!(!CLOSE.call(&fresh, &second)?);
            assert!(CLOSE.call(&controller, &second).is_err());
            assert!(held(&seat));
            let active = || review(&db, &admin, "seat-a").isolation.unwrap().active;
            assert_eq!(active(), 1);
            EXIT_IDLE.call(&fresh, &())?;
            wait_released(&seat);
            let end = Instant::now() + Duration::from_secs(3);
            while active() != 0 {
                assert!(
                    Instant::now() < end,
                    "exited instance still reported active"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(OPEN.call(&fresh, &()).is_err());
        }
        wait_released(&seat);
        let consumer = signed(Level::Admin, false)?;
        let run = || session("seat-a")?.run_consumer(&db, &consumer, &grants());
        assert!(run().is_err());
        permissions::decide_local(
            &db,
            decision(&review(&db, &consumer, "seat-a"), Action::Approve),
        )?;
        run()?;
        wait_released(&seat);
        assert_eq!(opened.load(Ordering::Relaxed), 6);
        println!(
            "Admin display grants, scoped preparation, release, live revocation, replacement, idle exit and one-shot cleanup passed."
        );
        Ok(())
    }

    pub fn run() -> Result<(), Error> {
        if let Some(grants) = EffectiveGrants::from_env()? {
            return worker(grants);
        }
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce)?;
        let dir = env::temp_dir().join(data_encoding::HEXLOWER.encode(&nonce));
        fs::create_dir(&dir)?;
        let unavailable = cfg!(windows) && env::args_os().any(|a| a == "--expect-unavailable");
        let result = exercise(&dir, unavailable);
        // On Windows a retiring policy watcher may still hold its read-only
        // SQLite handle through the end of its poll interval.
        let end = Instant::now() + Duration::from_secs(2);
        while let Err(error) = fs::remove_dir_all(&dir) {
            if !cfg!(windows) || Instant::now() >= end {
                return Err(error.into());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        result
    }
}

#[cfg(any(target_os = "linux", windows))]
fn main() -> Result<(), vibeshine_module_state::Error> {
    qualification::run()
}

#[cfg(not(any(target_os = "linux", windows)))]
fn main() {}
