//! Worker side of both host-signed network tests. Keep this SDK-only so
//! headless Windows sessions can run it without loading the host's DLLs.
use std::net::SocketAddr;
use vibeshine_sdk::{
    Worker,
    interfaces::{Method, worker::Router},
    network::{
        Purpose,
        streaming::{OpenError, StreamingSender, Transport},
    },
    privileges::{EffectiveGrants, WORKER_INTERFACE, WORKER_MAJOR},
    state::worker::private,
};

type Error = Box<dyn std::error::Error + Send + Sync>;

pub(super) const PEERS: Method<(), [SocketAddr; 3]> = Method::new("fixture.peers", 1, 0, "read");
pub(super) const PROBE: Method<(SocketAddr, bool), Option<u64>> =
    Method::new("fixture.stream", 1, 0, "probe");

pub(super) fn handles(grants: &EffectiveGrants) -> bool {
    grants.allows(WORKER_INTERFACE, WORKER_MAJOR, "file.read.report")
        || grants.allows(WORKER_INTERFACE, 1, "network.udp.video")
        || grants.allows(WORKER_INTERFACE, 1, "network")
}

fn open(peer: SocketAddr, tcp: bool) -> Result<StreamingSender, u64> {
    let transport = if tcp { Transport::Tcp } else { Transport::Udp };
    let purpose = Purpose::new("Check selected stream destination").unwrap();
    match StreamingSender::connect(transport, peer, &purpose) {
        Ok(sender) => Ok(sender),
        Err(OpenError::Denied { reason, audit_id }) => {
            assert_eq!(reason, "AUTHORIZATION_DENIED");
            assert_ne!(audit_id, 0);
            Err(audit_id)
        }
        Err(error) => panic!("unexpected network response: {error}"),
    }
}

pub(super) fn serve(grants: &EffectiveGrants) -> Result<(), Error> {
    if grants.allows(WORKER_INTERFACE, WORKER_MAJOR, "file.read.report") {
        return deliver_report(grants);
    }
    if grants.allows(PROBE.interface, 1, PROBE.operation) {
        return Worker::run_with_context(|host, _, decision| -> Result<(), Error> {
            let [video, telemetry, other] = PEERS.call(host, &())?;
            // Even a granted TCP peer is accessible only through the broker.
            #[cfg(windows)]
            assert!(
                std::net::TcpStream::connect_timeout(
                    &telemetry,
                    std::time::Duration::from_millis(300),
                )
                .is_err()
            );
            let selected = grants.allows(WORKER_INTERFACE, 1, "network.tcp.telemetry");
            // The other UDP peer is configured but absent from the signed request.
            assert!(open(other, false).is_err());
            if !selected {
                assert!(open(telemetry, true).is_err());
            }
            open(video, false).unwrap().send(b"direct")?;
            assert_eq!(PROBE.call(host, &(video, false))?, None);
            // The provider has both grants. Its caller may have only one.
            assert_eq!(PROBE.call(host, &(telemetry, true))?.is_none(), selected);
            if selected {
                // A second callback has to open a new connection to the same peer.
                assert_eq!(PROBE.call(host, &(telemetry, true))?, None);
            }
            decision.fulfill(Ok(()))
        });
    }
    let scoped = !grants.allows(WORKER_INTERFACE, 1, "network");
    let mut retained: Option<StreamingSender> = None;
    let mut router = Router::new(PROBE.interface, 1, 0);
    router.add(PROBE, move |_, (peer, tcp), decision| {
        if let Some(previous) = retained.take() {
            assert_eq!(
                previous.try_recv(&mut [0]).unwrap_err().kind(),
                std::io::ErrorKind::ConnectionAborted
            );
            assert!(previous.send(b"expired").is_err());
        }
        if scoped {
            // A new thread has no scoped call, even during an authorized exchange.
            assert!(
                std::thread::spawn(move || open(peer, tcp).is_err())
                    .join()
                    .unwrap()
            );
        }
        let audit = match open(peer, tcp) {
            Ok(sender) => {
                sender.send(b"provider").unwrap();
                retained = Some(sender);
                None
            }
            Err(id) => Some(id),
        };
        Ok(decision.fulfill(audit))
    })?;
    router.publish()?;
    Ok(())
}

fn deliver_report(grants: &EffectiveGrants) -> Result<(), Error> {
    Worker::run_with_context(|_, _, decision| -> Result<(), Error> {
        let bytes = private()?.read_file("report")?;
        let (peer, _): (SocketAddr, [u8; 16]) = serde_json::from_slice(&bytes)?;
        let purpose = Purpose::new("Deliver the fixture report")?;
        let sender = StreamingSender::connect(Transport::Udp, peer, &purpose);
        if grants.allows(WORKER_INTERFACE, WORKER_MAJOR, "network.udp.report") {
            sender?.send(&bytes)?;
        } else {
            // A read-only approval must leave the network channel unprovisioned.
            assert!(matches!(sender, Err(OpenError::Unavailable(_))));
        }
        decision.fulfill(Ok(()))
    })
}
