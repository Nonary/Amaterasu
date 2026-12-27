//! Real standalone v2 and v3 workers. Success requires running the verified image
//! inside the platform sandbox. Only explicit Wine checks expect a missing API.
#[cfg(any(target_os = "linux", windows))]
#[path = "fixtures/isolation_probe.rs"]
mod child;
#[cfg(any(target_os = "linux", windows))]
mod qualification {
    use super::child::{HOST_ONLY, Probe, state, worker};
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use rusqlite::{Connection, OptionalExtension};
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

    fn image() -> Result<Vec<u8>, Error> {
        VerifiedModule::read_artifact(&match env::var_os("VIBESHINE_TEST_QUALIFICATION_WORKER") {
            Some(path) => path.into(),
            None => env::current_exe()?,
        })
    }

    fn signed(id: &str) -> Result<VerifiedModule, Error> {
        let manifest = if id.starts_with("fixture.standard") {
            serde_json::json!({"version":3, "drivers":[]})
        } else {
            serde_json::json!({
                "version": 2, "drivers": [], "reuse": "after_process_exit",
                "privileges": {"level": "user", "optional": [state()]}
            })
        };
        let package = package_worker(image()?, &serde_json::to_vec(&manifest)?)?;
        let key = SigningKey::from_bytes(&[49; 32]);
        let signature = key.sign(&signing_message(id, &package)?);
        VerifiedModule::verify(
            id,
            &key.verifying_key().to_public_key_pem(Default::default())?,
            package,
            &signature.to_bytes(),
        )
    }

    fn challenge(db: &Database, review: &Review, probe: &Probe) -> Result<(), Error> {
        set_challenge(db, review, "probe", probe)
    }

    fn set_challenge(
        db: &Database,
        review: &Review,
        key: &str,
        probe: &impl serde::Serialize,
    ) -> Result<(), Error> {
        let data = serde_json::to_vec(probe)?;
        db.initialize_builtin("fixture", |tx, _| {
            tx.execute(
                "INSERT OR REPLACE INTO module_records(owner,key,value) VALUES(?1,?2,?3)",
                (&review.owner, key, data),
            )?;
            tx.execute(
                "DELETE FROM module_records WHERE owner=?1 AND key='receipt'",
                [&review.owner],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    fn install(dir: &Path, id: &str, extras: &[Operation]) -> Result<(), Error> {
        use serde_json::json;
        let key = SigningKey::from_bytes(&[49; 32]);
        let package = package_worker(
            image()?,
            &serde_json::to_vec(&json!({
                "version":3, "drivers":[], "privileges":{"optional":extras}
            }))?,
        )?;
        fs::write(
            dir.join("pub"),
            key.verifying_key().to_public_key_pem(Default::default())?,
        )?;
        fs::write(
            dir.join("sig"),
            key.sign(&signing_message(id, &package)?).to_bytes(),
        )?;
        fs::write(dir.join("worker"), package)?;
        Ok(())
    }

    // Use one signed v3 package and one unchanged deployment throughout.
    // Independent host observations must agree with the broker at every step.
    fn named_access(dir: &Path, db: &Database, tcp: &TcpListener) -> Result<(), Error> {
        use serde_json::json;
        use std::{
            io::{Read, Write},
            net::UdpSocket,
        };
        fn wait_for<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
            let until = Instant::now() + Duration::from_secs(6);
            loop {
                match attempt() {
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => {
                        thread::sleep(Duration::from_millis(2))
                    }
                    result => return result,
                }
            }
        }
        use vibeshine_module_state::session_config;
        use vibeshine_sdk::privileges::{FileAction, NetworkTransport};
        let udp = UdpSocket::bind("127.0.0.1:0")?;
        let datagram = udp.local_addr()?;
        let peer = tcp.local_addr()?;
        let mut packet = [0; 64];
        // Check the receiver from the same account outside the sandbox.
        UdpSocket::bind("127.0.0.1:0")?.send_to(b"control", datagram)?;
        udp.set_read_timeout(Some(Duration::from_secs(2)))?;
        let n = udp.recv(&mut packet)?;
        assert_eq!(&packet[..n], b"control");
        udp.set_nonblocking(true)?;
        let path = dir.join("selected.txt");
        fs::write(&path, b"control")?;
        assert_eq!(fs::read(&path)?, b"control");
        let extras = [
            FileAction::Read.operation("input")?,
            FileAction::Write.operation("input")?,
            NetworkTransport::Tcp.operation("receiver")?,
            NetworkTransport::Udp.operation("receiver")?,
        ];
        let id = "fixture.standard.access";
        install(dir, id, &extras)?;
        let graph = dir.join("graph.json");
        fs::write(
            &graph,
            serde_json::to_vec(&json!({
                "providers":[], "files":[{"name":"input","path":path,"access":"read_write"}],
                "consumers":[{
                    "package":{"id":id,"pinned_key":"pub","signature":"sig","executable":"worker"},
                    "grants":[], "media":{"peers":[
                        {"name":"receiver","transport":"tcp","peer":peer},
                        {"name":"receiver","transport":"udp","peer":datagram}
                    ]}
                }]
            }))?,
        )?;
        let mut review = session_config::review(db, &graph)?.remove(0);
        assert_eq!(review.status, Status::Approved);
        assert_eq!(review.files["input"], path);
        assert_eq!(review.approved, Operation::private_storage());
        let mut run = |r: &Review, count: usize| -> Result<(), Error> {
            assert_eq!(r.approved.len(), 2 + count);
            assert!(extras[..count].iter().all(|op| r.approved.contains(op)));
            let mut bytes = [0; 16];
            getrandom::fill(&mut bytes)?;
            fs::write(&path, bytes)?;
            challenge(
                db,
                r,
                &Probe {
                    path: path.clone(),
                    peer,
                    datagram: Some(datagram),
                    revision: r.revision,
                    task: "grants".into(),
                },
            )?;
            thread::scope(|scope| -> Result<(), Error> {
                // Require the UDP round trip to work while the TCP peer is idle.
                let responder = scope.spawn(|| -> io::Result<()> {
                    if count < 3 {
                        return Ok(());
                    }
                    let (mut connection, _) = wait_for(|| tcp.accept())?;
                    connection.set_nonblocking(false)?;
                    connection.set_read_timeout(Some(Duration::from_secs(3)))?;
                    let mut received = [0; 16];
                    connection.read_exact(&mut received)?;
                    assert_eq!(received, bytes);
                    received.reverse();
                    if count >= 4 {
                        let (n, from) = wait_for(|| udp.recv_from(&mut packet))?;
                        assert_eq!(&packet[..n], bytes);
                        udp.send_to(&received, from)?;
                    }
                    connection.write_all(&received)
                });
                session_config::run(&dir.join("state.sqlite"), &graph)?;
                responder.join().unwrap()?;
                Ok(())
            })?;
            let saved: Vec<u8> = db.read_builtin(|tx| {
                Ok(tx.query_row(
                    "SELECT value FROM module_records WHERE owner=?1 AND key='receipt'",
                    [&r.owner],
                    |row| row.get(0),
                )?)
            })?;
            assert_eq!(saved, if count >= 1 { &bytes[..] } else { &[] });
            assert_eq!(
                fs::read(&path)?,
                if count >= 2 { b"updated" } else { &bytes[..] }
            );
            assert_eq!(tcp.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
            assert_eq!(
                udp.recv(&mut packet).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
            println!(
                "Verified v3 grants read={} write={} tcp={} udp={}",
                count >= 1,
                count >= 2,
                count >= 3,
                count >= 4
            );
            Ok(())
        };
        run(&review, 0)?;
        for (index, operation) in extras.iter().enumerate() {
            let mut request = Decision {
                owner: review.owner.clone(),
                artifact: review.artifact.clone(),
                scope: review.scope.clone(),
                revision: review.revision,
                action: Action::Extend,
                optional: vec![operation.clone()],
                confirm_combinations: vec![],
            };
            if index >= 2 {
                assert!(decide(db, &review, Action::Extend, vec![operation.clone()]).is_err());
                request
                    .confirm_combinations
                    .push("network-file-read".into());
            }
            review = permissions::decide(db, request)?;
            run(&review, index + 1)?;
        }
        let revoked = decide(db, &review, Action::Revoke, vec![])?;
        assert!(session_config::run(&dir.join("state.sqlite"), &graph).is_err());
        let restored = decide(db, &revoked, Action::Approve, vec![])?;
        run(&restored, 0)?;
        println!("Signed v3 file and network grant sequence and withdrawal passed.");
        Ok(())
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
                confirm_combinations: vec![],
                optional,
            },
        )
    }

    #[cfg(windows)]
    fn dns_egress(dir: &Path) -> Result<(), Error> {
        use super::child::dns::{Trial, query, tcp_reply, udp_socket, verify_reply};
        use serde_json::json;
        use std::{
            io::Write,
            net::{IpAddr, SocketAddr},
        };
        use vibeshine_module_state::session_config;
        use vibeshine_sdk::privileges::NetworkTransport;

        // Keep the numeric zone index on link-local IPv6 addresses.
        let mut args = env::args().skip(3);
        let mut resolver = || -> Result<SocketAddr, Error> {
            let address = args.next().ok_or("expected a DNS resolver address")?;
            Ok(if address.contains(':') {
                format!("[{address}]:53").parse()?
            } else {
                format!("{address}:53").parse()?
            })
        };
        let mut trial = Trial {
            lan: resolver()?,
            internet: resolver()?,
            stage: 0,
            revision: 0,
        };
        let local = match trial.lan.ip() {
            IpAddr::V4(ip) => ip.is_private(),
            IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local(),
        };
        let public = match trial.internet.ip() {
            IpAddr::V4(ip) => {
                !(ip.is_private()
                    || ip.is_loopback()
                    || ip.is_unspecified()
                    || ip.is_multicast()
                    || ip.is_broadcast()
                    || ip.is_link_local())
            }
            IpAddr::V6(ip) => ip.segments()[0] & 0xe000 == 0x2000,
        };
        if !local || !public || args.next().is_some() {
            return Err("expected a local LAN and a public DNS resolver".into());
        }
        let routes = trial.routes();
        let control = |id: u16| -> Result<(), Error> {
            let timeout = Duration::from_secs(3);
            for (kind, name, peer) in routes {
                let mut response = [0u8; 512];
                let n = if kind == NetworkTransport::Tcp {
                    let mut socket = TcpStream::connect_timeout(&peer, timeout)?;
                    socket.set_read_timeout(Some(timeout))?;
                    socket.set_write_timeout(Some(timeout))?;
                    socket.write_all(&query(id, true))?;
                    tcp_reply(socket, &mut response)?
                } else {
                    let socket = udp_socket(peer)?;
                    socket.connect(peer)?;
                    socket.set_read_timeout(Some(timeout))?;
                    socket.send(&query(id, false))?;
                    socket.recv(&mut response)?
                };
                verify_reply(id, &response[..n]);
                println!("Host control {id:04x} {name} {kind:?} {peer} received {n} bytes");
            }
            Ok(())
        };
        control(0xc100)?;
        let database = dir.join("state.sqlite");
        let db = Database::open(&database)?;
        let id = "fixture.standard.egress";
        let extras = routes
            .iter()
            .map(|(kind, name, _)| kind.operation(name))
            .collect::<Result<Vec<_>, _>>()?;
        install(dir, id, &extras)?;
        let peers: Vec<_> = routes
            .iter()
            .map(|(transport, name, peer)| json!({ "name":name,"transport":transport,"peer":peer }))
            .collect();
        let graph = dir.join("graph.json");
        fs::write(
            &graph,
            serde_json::to_vec(&json!({
                "providers":[],"consumers":[{
                    "package":{"id":id,"pinned_key":"pub","signature":"sig","executable":"worker"},
                    "grants":[], "media":{"peers":peers}
                }]
            }))?,
        )?;
        let mut review = session_config::review(&db, &graph)?.remove(0);
        assert_eq!(review.approved, Operation::private_storage());
        for stage in 0..=5 {
            if stage == 5 {
                let revoked = decide(&db, &review, Action::Revoke, vec![])?;
                assert!(session_config::run(&database, &graph).is_err());
                println!("Revoked launch refused");
                review = decide(&db, &revoked, Action::Approve, vec![])?;
                assert_eq!(review.approved, Operation::private_storage());
            } else if stage > 0 {
                review = decide(
                    &db,
                    &review,
                    Action::Extend,
                    vec![extras[stage - 1].clone()],
                )?;
            }
            trial.stage = stage as u8;
            trial.revision = review.revision;
            set_challenge(&db, &review, "egress", &trial)?;
            session_config::run(&database, &graph)?;
            let receipt: Vec<u8> = db.read_builtin(|tx| {
                Ok(tx.query_row(
                    "SELECT value FROM module_records WHERE owner=?1 AND key='receipt'",
                    [&review.owner],
                    |row| row.get(0),
                )?)
            })?;
            let results: Vec<(String, String, bool)> = serde_json::from_slice(&receipt)?;
            assert_eq!(results.len(), extras.len());
            for (index, (op, direct, sent)) in results.iter().enumerate() {
                assert_eq!(*op, extras[index].operation);
                assert_eq!(*sent, stage < 5 && index < stage);
                println!("Stage {stage} {op} broker={sent} direct={direct}");
            }
        }
        control(0xc101)?;
        println!("Check adapter traffic before accepting DNS egress results.");
        Ok(())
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
            challenge(
                &db,
                review,
                &Probe {
                    path: path.clone(),
                    peer,
                    datagram: None,
                    revision: review.revision,
                    task: task.into(),
                },
            )
        };

        // Same signer, different module IDs. Both start with empty private
        // files and can read their own writes after a process replacement.
        let standard = signed("fixture.standard")?;
        let second = signed("fixture.standard.other")?;
        for (app, task) in [
            (&standard, "create"),
            (&second, "create"),
            (&standard, "read"),
        ] {
            let review = app.review_standalone(&db, false)?.unwrap();
            assert!(review.private_defaults);
            assert_eq!(review.status, Status::Approved);
            assert_eq!(review.approved, Operation::private_storage());
            challenge(&review, task)?;
            app.run(&db)?;
            let saved: Vec<u8> = db.read_builtin(|tx| {
                Ok(tx.query_row(
                "SELECT value FROM module_records WHERE owner=?1 AND key='files/data/local/probe'",
                [&review.owner],|row| row.get(0),
            )?)
            })?;
            assert_eq!(saved, b"bundled asset");
        }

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
            // A state writer can outlive the entire approval retry window.
            // The supervisor must still see the last committed decision.
            let writer = Connection::open(dir.join("state.sqlite"))?;
            assert_eq!(
                writer.query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))?,
                "wal"
            );
            writer.execute_batch(
                "BEGIN EXCLUSIVE;
                 INSERT INTO module_records VALUES ('builtin:test','unrelated',x'01');",
            )?;
            thread::sleep(Duration::from_millis(700));
            check_active(1)?;
            writer.execute_batch("ROLLBACK")?;
            assert!(!running.is_finished());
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
        named_access(dir, &db, &listener)?;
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
        #[cfg(windows)]
        let result = if env::args().nth(2).as_deref() == Some("--dns-egress") {
            dns_egress(&dir)
        } else {
            exercise(&dir, unavailable)
        };
        #[cfg(not(windows))]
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
