//! Real platform sandbox and production session broker, including TLS reads.
#[path = "https_client.rs"]
mod https_client;
use self::https_client::Target;
use crate::{
    Database, Error, PluginSettings, VerifiedModule,
    interfaces::{SessionInterfaces, WorkerAccount, WorkerMedia},
    package_worker,
    permissions::{Action, Decision, Deployment, Review, decide},
    signing_message,
};
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use std::{
    env, fs,
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs},
    sync::Arc,
    thread,
    time::Duration,
};
use vibeshine_sdk::{
    privileges::{NetworkTransport, Operation},
    state::{JsonState, StateStore},
};
use vibeshine_sdk_sandbox::peers::PeerGrant;

const TIMEOUT: Duration = Duration::from_secs(5);
fn bounded(socket: TcpStream) -> io::Result<TcpStream> {
    // Winsock inherits nonblocking mode from the listener.
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(TIMEOUT))?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    Ok(socket)
}

// An ephemeral CA-free loopback server, with the leaf trusted only by the
// fixture. No system trust changes, public listening socket or key files.
fn local_server(
    port: u16,
    grant: Option<&str>,
) -> Result<(Target, thread::JoinHandle<Result<(), Error>>), Error> {
    let listener = TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, port))?;
    listener.set_nonblocking(true)?;
    let pair = rcgen::generate_simple_self_signed(vec!["localhost".into()])?;
    let cert = pair.cert.der().clone();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(pair.signing_key.serialize_der()).into(),
    )?;
    let target = Target {
        grant: grant.map(str::to_owned),
        peer: listener.local_addr()?,
        certificate: Some(cert.to_vec()),
    };
    // Only the granted server gets worker requests between the two controls.
    let expected_requests = if grant.is_some() { 4 } else { 2 };
    let server = thread::spawn(move || -> Result<(), Error> {
        let config = Arc::new(config);
        for _ in 0..expected_requests {
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            let socket = loop {
                match listener.accept() {
                    Ok((s, _)) => break s,
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) => return Err(e.into()),
                }
            };
            let mut tls = rustls::StreamOwned::new(
                rustls::ServerConnection::new(config.clone())?,
                bounded(socket)?,
            );
            let expected = b"HEAD / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
            let mut received = vec![0; expected.len()];
            tls.read_exact(&mut received)?;
            assert_eq!(&received, expected);
            tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
            tls.conn.send_close_notify();
            tls.flush()?;
        }
        Ok(())
    });
    Ok((target, server))
}

fn run(db: &Database) -> Result<(), Error> {
    let remote = ("example.com", 443)
        .to_socket_addrs()?
        .find(SocketAddr::is_ipv4)
        .ok_or("missing IPv4 address")?;
    // Linux runs without privileges to bind low ports. Keep one additional
    // reachable port on the same address out of the deployment entirely.
    let (local, server) = local_server(if cfg!(windows) { 443 } else { 0 }, Some("v6"))?;
    #[cfg(target_os = "linux")]
    let (unlisted, other_server) = local_server(0, None)?;
    let targets = [
        local,
        Target {
            grant: Some("v4".into()),
            peer: remote,
            certificate: None,
        },
        #[cfg(target_os = "linux")]
        unlisted,
    ];
    let controls = || -> Result<(), Error> {
        for target in &targets {
            let status = target
                .request(bounded(TcpStream::connect_timeout(&target.peer, TIMEOUT)?)?)
                .map_err(|e| format!("HTTPS control {} failed: {e}", target.peer))?;
            println!("Control {} {status}", target.peer);
        }
        Ok(())
    };
    controls()?;
    let media = WorkerMedia {
        peers: targets
            .iter()
            .filter_map(|t| {
                Some(PeerGrant {
                    name: t.grant.clone()?,
                    transport: NetworkTransport::Tcp,
                    peer: t.peer,
                })
            })
            .collect(),
        ..Default::default()
    };
    let ops = media.peer_operations()?;
    let id = "fixture.standard.https";
    let package = package_worker(
        VerifiedModule::read_artifact(
            env::var_os("VIBESHINE_TEST_HTTPS_WORKER")
                .ok_or("missing HTTPS worker")?
                .as_ref(),
        )?,
        &serde_json::to_vec(
            &serde_json::json!({"version":3,"drivers":[],"privileges":{"optional":ops}}),
        )?,
    )?;
    let key = SigningKey::from_bytes(&[49; 32]);
    let signature = key.sign(&signing_message(id, &package)?);
    let module = VerifiedModule::verify(
        id,
        &key.verifying_key().to_public_key_pem(Default::default())?,
        package,
        &signature.to_bytes(),
    )?;
    let account = WorkerAccount::select(None)?;
    let session = SessionInterfaces::new(None)?.with_settings(PluginSettings::new(db.clone()));
    let deployment = || {
        Deployment::new("interface consumer", account)
            .media(&media)
            .channel("state", true)
            .channel("settings", true)
    };
    let mut review = deployment().preview(&module, db)?.unwrap();
    let change = |r: &Review, action, optional| {
        decide(
            db,
            Decision {
                owner: r.owner.clone(),
                artifact: r.artifact.clone(),
                scope: r.scope.clone(),
                revision: r.revision,
                action,
                optional,
                confirm_combinations: vec![],
            },
        )
    };
    let store = db.worker_store(&module);
    store.put_json("targets", &targets)?;
    for stage in 0..4 {
        if stage == 3 {
            let revoked = change(&review, Action::Revoke, vec![])?;
            assert!(
                session
                    .run_consumer_with_media(db, &module, &[], &media)
                    .is_err()
            );
            println!("Withdrawal refused launch");
            review = change(&revoked, Action::Approve, vec![])?;
        } else if stage > 0 {
            review = change(&review, Action::Extend, vec![ops[stage - 1].clone()])?;
        }
        if stage == 0 || stage == 3 {
            assert_eq!(review.approved, Operation::private_storage());
        }
        store.delete("results")?;
        session.run_consumer_with_media(db, &module, &[], &media)?;
        let results: Vec<(SocketAddr, String, String)> =
            store.get_json("results")?.ok_or("missing HTTPS evidence")?;
        assert_eq!(results.len(), targets.len());
        for (index, (peer, code, status)) in results.iter().enumerate() {
            assert_eq!(*peer, targets[index].peer);
            println!("Stage {stage} {peer} direct={code} broker={status}");
            // Windows can silently drop AppContainer loopback connects.
            // The server independently requires exactly four verified HEADs
            // including positive controls before and after the worker runs.
            #[cfg(windows)]
            assert!(code == "WSAEACCES" || (peer.ip().is_loopback() && code == "timeout"));
            #[cfg(target_os = "linux")]
            if peer.ip().is_loopback() {
                // Loopback in the worker's private network namespace cannot
                // reach either host listener. A timeout is inconclusive.
                assert!(matches!(code.as_str(), "ECONNREFUSED" | "ENETUNREACH"));
            } else {
                assert_eq!(code, "ENETUNREACH");
            }
            if index < stage && stage < 3 {
                assert!(status.starts_with("TLSv1_") && status.ends_with(" HTTP 200"));
            } else {
                assert_eq!(
                    status,
                    if stage == 1 || stage == 2 {
                        "denied"
                    } else {
                        "withheld"
                    }
                );
            }
        }
    }
    controls()?;
    server.join().unwrap()?;
    #[cfg(target_os = "linux")]
    other_server.join().unwrap()?;
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "requires the signed Windows fixture, IPv6 loopback port 443 and public HTTPS"]
fn appcontainer_https_permissions() -> Result<(), Error> {
    sandbox_https_permissions()
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires the signed Linux fixture, Bubblewrap, IPv6 loopback and public HTTPS"]
fn linux_https_permissions() -> Result<(), Error> {
    sandbox_https_permissions()
}

fn sandbox_https_permissions() -> Result<(), Error> {
    let dir = env::temp_dir().join(format!("https-{}", getrandom::u64()?));
    fs::create_dir(&dir)?;
    // Let SQLite close before removing the test database and sidecars, even
    // when a failed access assertion unwinds the qualification.
    let result = std::panic::catch_unwind(|| {
        Database::open(&dir.join("state.sqlite")).and_then(|db| run(&db))
    });
    let removed = fs::remove_dir_all(dir);
    result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
    removed?;
    Ok(())
}
