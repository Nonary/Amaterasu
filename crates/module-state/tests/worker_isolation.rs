//! A real standalone v2 worker. Success requires running the verified image
//! inside the platform sandbox. Only explicit Wine checks expect a missing API.
#[cfg(any(target_os = "linux", windows))]
#[path = "fixtures/isolation_probe.rs"]
mod child;
#[cfg(any(target_os = "linux", windows))]
mod qualification {
    use super::child::{HOST_ONLY, Probe, state, worker};
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use rusqlite::OptionalExtension;
    use std::{
        env, fs, io,
        net::{TcpListener, TcpStream},
        path::Path,
        process::Command,
        thread,
        time::{Duration, Instant},
    };
    use vibeshine_module_state::{
        Database, Error, VerifiedModule, package_worker,
        permissions::{self, Action, Decision, Review, Status},
        signing_message,
    };
    use vibeshine_sdk::{
        logging::Logger,
        outcome::Violation,
        privileges::{EFFECTIVE_GRANTS_ENV, Operation},
    };

    fn signed(id: &str) -> Result<VerifiedModule, Error> {
        let manifest = serde_json::json!({
            "version": 2, "drivers": [], "reuse": "after_process_exit",
            "privileges": {"level": "user", "optional": [state()]}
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
        let key = SigningKey::from_bytes(&[49; 32]);
        let signature = key.sign(&signing_message(id, &package)?);
        VerifiedModule::verify(
            id,
            &key.verifying_key().to_public_key_pem(Default::default())?,
            package,
            &signature.to_bytes(),
        )
    }

    fn decide(
        db: &Database,
        review: &Review,
        action: Action,
        optional: Vec<Operation>,
    ) -> Result<Review, Error> {
        permissions::decide(
            db,
            Decision {
                owner: review.owner.clone(),
                artifact: review.artifact.clone(),
                scope: review.scope.clone(),
                revision: review.revision,
                action,
                optional,
            },
        )
    }

    fn exercise(dir: &Path, unavailable: bool) -> Result<(), Error> {
        assert!(env::var_os(HOST_ONLY).is_some());
        let path = dir.join("host-only");
        fs::write(&path, b"private")?;
        fs::File::open(&path)?;
        fs::OpenOptions::new().write(true).open(&path)?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let peer = listener.local_addr()?;
        drop(TcpStream::connect_timeout(&peer, Duration::from_secs(2))?);
        listener.set_nonblocking(true)?;
        drop(listener.accept()?);

        let db = Database::open(&dir.join("state.sqlite"))?;
        let module = signed("fixture.isolation")?;
        let pending = module.review_standalone(&db, false)?.unwrap();
        assert_eq!(pending.status, Status::Pending);
        assert!(module.run(&db).is_err());
        let receipt = || {
            db.read_builtin(|tx| {
                Ok(tx
                    .query_row(
                        "SELECT value FROM module_records WHERE owner=?1 AND key='receipt'",
                        [&pending.owner],
                        |row| row.get::<_, Vec<u8>>(0),
                    )
                    .optional()?)
            })
        };

        let limited = decide(&db, &pending, Action::Approve, vec![])?;
        if unavailable {
            let error = module.run(&db).unwrap_err();
            assert_eq!(
                error.downcast_ref::<io::Error>().map(io::Error::kind),
                Some(io::ErrorKind::Unsupported),
                "{error}"
            );
            assert!(receipt()?.is_none());
            println!("Unsupported sandbox rejected the approved worker.");
            return Ok(());
        }
        module.run(&db)?;
        assert!(receipt()?.is_none());
        let revoked = decide(&db, &limited, Action::Revoke, vec![])?;
        assert!(module.run(&db).is_err());
        let approved = decide(&db, &revoked, Action::Approve, vec![state()])?;
        let challenge = |review: &Review, task: &str| -> Result<(), Error> {
            let data = serde_json::to_vec(&Probe {
                path: path.clone(),
                peer,
                revision: review.revision,
                task: task.into(),
            })?;
            db.initialize_builtin("fixture", |tx, _| {
                tx.execute(
                    "INSERT OR REPLACE INTO module_records(owner,key,value) VALUES(?1,'probe',?2)",
                    (&review.owner, data),
                )?;
                Ok(())
            })?;
            Ok(())
        };

        // The unavailable diagnostic sink cannot hide a missing disposition
        // or turn a later success into a failure.
        let (send, warnings) = std::sync::mpsc::channel();
        vibeshine_module_state::set_diagnostic_factory(move |owner| {
            let send = send.clone();
            let owner = owner.to_owned();
            let stderr = Logger::stderr(&owner);
            Logger::new(move |failure| {
                if failure.operation == "worker.run"
                    && failure.reason.contains("without a disposition")
                {
                    let _ = send.send(owner.clone());
                    return Err(io::Error::other("dropped test diagnostic"));
                }
                stderr.record(failure.clone())
            })
        })?;
        challenge(&approved, "missing-disposition")?;
        let error = module.run(&db).unwrap_err();
        assert!(error.is::<Violation>(), "{error}");
        assert_eq!(
            warnings.recv_timeout(Duration::from_secs(2))?,
            approved.owner
        );
        assert_eq!(
            receipt()?.as_deref(),
            Some("missing-disposition".as_bytes())
        );

        let check_active = |expected: usize| -> Result<(), Error> {
            let record = permissions::list(&db)?
                .into_iter()
                .find(|r| r.owner == approved.owner)
                .unwrap();
            let isolation = record.isolation.expect("missing sandbox backend");
            assert_eq!(
                isolation.backend,
                if cfg!(windows) {
                    "appcontainer"
                } else {
                    "bubblewrap"
                }
            );
            assert_eq!(isolation.active, expected);
            Ok(())
        };
        check_active(0)?;
        // Bar all new work, even when this child is idle inside its operation.
        let independent = signed("fixture.neighbor")?;
        let other = independent.review_standalone(&db, false)?.unwrap();
        decide(&db, &other, Action::Approve, vec![])?;
        challenge(&approved, "wait-for-revoke")?;
        let revoked = thread::scope(|scope| -> Result<Review, Error> {
            let running = scope.spawn(|| module.run(&db));
            let deadline = Instant::now() + Duration::from_secs(10);
            while receipt()?.as_deref() != Some("wait-for-revoke".as_bytes()) {
                assert!(
                    Instant::now() < deadline && !running.is_finished(),
                    "worker never started"
                );
                thread::sleep(Duration::from_millis(10));
            }
            independent.run(&db)?;
            check_active(1)?;
            let start = Instant::now();
            let revoked = decide(&db, &approved, Action::Revoke, vec![])?;
            assert!(running.join().unwrap().is_err());
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "worker was not retired"
            );
            Ok(revoked)
        })?;
        assert!(module.run(&db).is_err());
        independent.run(&db)?;
        let restored = decide(&db, &revoked, Action::Approve, vec![state()])?;

        // The completion already acknowledged by the host survives a stuck
        // finalizer. The next run must wait for the exact previous process.
        for task in ["stall-cleanup", "recovered"] {
            challenge(&restored, task)?;
            let start = Instant::now();
            loop {
                match module.run(&db) {
                    Err(e)
                        if e.downcast_ref::<io::Error>()
                            .is_some_and(|e| e.kind() == io::ErrorKind::WouldBlock)
                            && start.elapsed() < Duration::from_secs(3) =>
                    {
                        thread::sleep(Duration::from_millis(20))
                    }
                    result => break result?,
                }
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            assert_eq!(receipt()?.as_deref(), Some(task.as_bytes()));
        }
        check_active(0)?;
        assert_eq!(fs::read(path)?, b"private");
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        println!(
            "{} sandbox denied ambient file and network access, enforced state grants, retired a revoked worker and recovered after stalled cleanup.",
            env::consts::OS
        );
        Ok(())
    }

    pub fn run() -> Result<(), Error> {
        if env::args_os().nth(1).as_deref() == Some("--unexpected-child".as_ref()) {
            return Err("unexpected child process".into());
        }
        if env::var_os(EFFECTIVE_GRANTS_ENV).is_some() {
            return worker();
        }
        if env::args_os().nth(1).as_deref() != Some("--host".as_ref()) {
            // Supply one synthetic host variable without mutating the process
            // environment. Set a hard bound on startup and all fault scenarios.
            let mut test = Command::new(env::current_exe()?)
                .arg("--host")
                .args(env::args_os().skip(1))
                .env(HOST_ONLY, "test")
                .spawn()?;
            let deadline = Instant::now() + Duration::from_secs(90);
            loop {
                if let Some(status) = test.try_wait()? {
                    return if status.success() {
                        Ok(())
                    } else {
                        Err(format!("sandbox qualification failed ({status})").into())
                    };
                }
                if Instant::now() >= deadline {
                    test.kill()?;
                    test.wait()?;
                    return Err("sandbox qualification timed out".into());
                }
                thread::sleep(Duration::from_millis(25));
            }
        }
        let unavailable = cfg!(windows) && env::args_os().any(|arg| arg == "--expect-unavailable");
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce)?;
        let dir = env::temp_dir().join(data_encoding::HEXLOWER.encode(&nonce));
        fs::create_dir(&dir)?;
        let result = exercise(&dir, unavailable);
        // A retiring SQLite supervisor can briefly retain a read handle
        // after the last call. Windows denies deletion until that handle closes.
        let deadline = Instant::now() + Duration::from_secs(2);
        while let Err(error) = fs::remove_dir_all(&dir) {
            if !cfg!(windows) || Instant::now() >= deadline {
                return Err(error.into());
            }
            thread::sleep(Duration::from_millis(20));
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
