//! A signed consumer and a signed provider share a host-selected peer table.
//! Actual loopback delivery and the host's audit are independent witnesses.
use super::network_probe::{PEERS, PROBE};
use super::*;
use std::{
    io::Read,
    net::{SocketAddr, TcpListener, UdpSocket},
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use vibeshine::{MemoryAuditRecorder, NetworkHost, Origin, StderrEmergencyLog};
use vibeshine_sdk::privileges::NetworkTransport;

fn named_media([video, telemetry, other]: [SocketAddr; 3]) -> Result<WorkerMedia, Error> {
    Ok(serde_json::from_value(json!({"peers":[
        {"name":"video","transport":"udp","peer":video},
        {"name":"telemetry","transport":"tcp","peer":telemetry},
        {"name":"spare","transport":"udp","peer":other}
    ]}))?)
}

pub(super) fn exercise(db: &Database) -> Result<(), Error> {
    let udp = UdpSocket::bind("127.0.0.1:0")?;
    let spare = UdpSocket::bind("127.0.0.1:0")?;
    let tcp = TcpListener::bind("127.0.0.1:0")?;
    udp.set_read_timeout(Some(Duration::from_secs(2)))?;
    tcp.set_nonblocking(true)?;
    let addresses = [udp.local_addr()?, tcp.local_addr()?, spare.local_addr()?];
    let [video, telemetry, other] = addresses;
    let media = named_media(addresses)?;
    let video_op = NetworkTransport::Udp.operation("video")?;
    let telemetry_op = NetworkTransport::Tcp.operation("telemetry")?;
    let wrong = NetworkTransport::Udp.operation("telemetry")?;
    let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap()));
    let host = NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog));
    let mut graph =
        SessionInterfaces::with_network(None, host)?.with_settings(PluginSettings::new(db.clone()));
    let calls = Arc::new(AtomicUsize::new(0));
    let witness = calls.clone();
    graph.register_builtin("destinations", PEERS.interface, 1, &[], move |_, _| {
        let mut router = Router::new(PEERS.interface, 1, 0);
        router.add(PEERS, move |_, (), decision| {
            witness.fetch_add(1, Ordering::SeqCst);
            Ok(decision.fulfill(addresses))
        })?;
        Ok(router)
    })?;
    let provider = signed(
        "peers.provider",
        &[video_op.clone(), telemetry_op.clone()],
        &[],
    )?;
    let register =
        |s: &mut SessionInterfaces| s.register_with_media(&provider, PROBE.interface, 1, &media);
    assert!(register(&mut graph).is_err());
    let pending = review(db, ":peers.provider")?;
    assert!(pending.scope.contains(&video.to_string()));
    assert!(pending.scope.contains(&telemetry.to_string()));
    let active = decide(db, &pending, Action::Approve, &[])?;

    // Stage both deployments before starting supervision. Keep the live
    // revocation and replacement below separate from initial database setup.
    let grants = [Grant::method(PROBE), Grant::method(PEERS)];
    let mut required = grants.to_vec();
    required.push(video_op);
    let consumer = signed(
        "peers.consumer",
        &required,
        &[telemetry_op.clone(), wrong.clone()],
    )?;
    assert!(
        session(db)?
            .run_consumer_with_media(db, &consumer, &grants, &media)
            .is_err()
    );
    let pending = review(db, ":peers.consumer")?;
    assert!(pending.available.contains(&telemetry_op));
    assert!(!pending.available.contains(&wrong));
    assert!(decide(db, &pending, Action::Approve, &[wrong]).is_err());
    let limited = decide(db, &pending, Action::Approve, &[])?;
    // Another deployment cannot reuse that decision by moving an alias.
    let rebound = named_media([other, telemetry, video])?;
    assert!(
        session(db)?
            .run_consumer_with_media(db, &consumer, &grants, &rebound)
            .is_err()
    );
    let moved = permissions::list(db)?
        .into_iter()
        .find(|r| {
            r.owner == limited.owner && r.status == Status::Pending && r.scope != limited.scope
        })
        .unwrap();
    decide(db, &moved, Action::Approve, &[])?;

    #[cfg(windows)]
    let admin = {
        // The same transport must stay scoped for a locally approved Admin.
        let admin = signed_at("peers.admin", Level::Admin, &required, &[])?;
        assert!(
            session(db)?
                .run_consumer_with_media(db, &admin, &grants, &media)
                .is_err()
        );
        let request = review(db, ":peers.admin")?;
        assert!(decide(db, &request, Action::Approve, &[]).is_err());
        permissions::decide_local(
            db,
            Decision {
                owner: request.owner,
                artifact: request.artifact,
                scope: request.scope,
                revision: request.revision,
                action: Action::Approve,
                optional: vec![],
                confirm_combinations: vec![],
            },
        )?;
        admin
    };

    // A method grant by itself cannot authorize an outbound connection.
    register(&mut graph)?;
    #[cfg(windows)]
    {
        let observed = review(db, ":peers.provider")?.isolation.unwrap();
        assert_eq!(observed.backend, "appcontainer");
        assert_eq!(observed.active, 1);
    }
    let builtin = graph.builtin("probe", &grants)?;
    let denied = PROBE.call(&builtin, &(video, false))?.unwrap();
    let events = audit.snapshot()?;
    let event = events.iter().find(|e| e.id.get() == denied).unwrap();
    assert_eq!(
        event.origin,
        Origin::plugin("plugin network", &active.owner)
    );
    assert_eq!(event.decision, vibeshine::Decision::Reject);
    assert_eq!(event.condition.reason.as_str(), "AUTHORIZATION_DENIED");

    // Both mappings now have approval, but cannot coexist in a single graph.
    assert!(
        graph
            .run_consumer_with_media(db, &consumer, &grants, &rebound)
            .is_err()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let receive = |bytes: &[u8]| -> Result<(), Error> {
        let mut packet = [0; 64];
        let len = udp.recv(&mut packet)?;
        assert_eq!(&packet[..len], bytes);
        Ok(())
    };
    let run = || graph.run_consumer_with_media(db, &consumer, &grants, &media);
    run()?;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    receive(b"direct")?;
    receive(b"provider")?;
    assert_eq!(tcp.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    #[cfg(windows)]
    {
        graph.run_consumer_with_media(db, &admin, &grants, &media)?;
        receive(b"direct")?;
        receive(b"provider")?;
        assert_eq!(tcp.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        println!("Locally approved Admin delivered UDP with TCP withheld.");
    }
    let revoked = decide(db, &limited, Action::Revoke, &[])?;
    decide(db, &revoked, Action::Approve, &[telemetry_op])?;
    run()?;
    receive(b"direct")?;
    receive(b"provider")?;
    for last in [false, true] {
        let (mut peer, _) = tcp.accept()?;
        // Accepted sockets can inherit the listener's nonblocking mode on Windows.
        peer.set_nonblocking(false)?;
        peer.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut data = [0; 8];
        peer.read_exact(&mut data)?;
        assert_eq!(&data, b"provider");
        if last {
            decide(db, &active, Action::Revoke, &[])?;
        }
        assert_eq!(peer.read(&mut data)?, 0);
    }
    assert!(PROBE.call(&builtin, &(video, false)).is_err());

    spare.set_nonblocking(true)?;
    assert_eq!(
        spare.recv(&mut [0; 64]).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(tcp.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    #[cfg(target_os = "linux")]
    {
        check_legacy(db, video, &media)?;
        receive(b"provider")?;
        println!(
            "Named UDP/TCP grants, caller scope, recovery, revocation and legacy transport passed."
        );
    }
    #[cfg(windows)]
    {
        // Windows has never offered the collective network permission.
        let broad = Grant {
            interface: WORKER_INTERFACE.into(),
            major: WORKER_MAJOR,
            operation: "network".into(),
        };
        let legacy = signed("peers.legacy", &[broad], &[])?;
        let old = WorkerMedia {
            udp_peers: vec![video],
            ..Default::default()
        };
        assert!(
            session(db)?
                .register_with_media(&legacy, PROBE.interface, 1, &old)
                .is_err()
        );
        assert!(review(db, ":peers.legacy").is_err());
        println!(
            "Named UDP/TCP grants, caller scope, recovery, revocation and AppContainer isolation passed."
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn check_legacy(db: &Database, video: SocketAddr, media: &WorkerMedia) -> Result<(), Error> {
    // Explicitly configured, previously supported deployments still work.
    let broad = Grant {
        interface: WORKER_INTERFACE.into(),
        major: WORKER_MAJOR,
        operation: "network".into(),
    };
    let legacy = signed("peers.legacy", &[broad], &[])?;
    let old = WorkerMedia {
        udp_peers: vec![video],
        ..Default::default()
    };
    let mut registry = session(db)?;
    assert!(
        registry
            .register_with_media(&legacy, PROBE.interface, 1, &old)
            .is_err()
    );
    decide(db, &review(db, ":peers.legacy")?, Action::Approve, &[])?;
    assert!(
        session(db)?
            .register_with_media(&legacy, PROBE.interface, 1, media)
            .is_err()
    );
    registry.register_with_media(&legacy, PROBE.interface, 1, &old)?;
    let grants = [Grant::method(PROBE)];
    let caller = registry.builtin("probe", &grants)?;
    assert_eq!(PROBE.call(&caller, &(video, false))?, None);
    Ok(())
}
