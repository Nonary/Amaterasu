use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use streaming_host_network_reporting::{Condition, ReasonCode};
use streaming_host_sdk::network::{Network, NetworkError, NetworkResult, Purpose};
use streaming_host_sdk::rtsp::{RtspRequest, RtspResponse, RtspServer};
use vibeshine::{
    AuditEvent, Decision, Evidence, FallbackAssessment, FallbackCandidate, FallbackStatus,
    HostEvidence, MemoryAuditRecorder, NetworkHost, Origin, PluginNetworkFinding,
    PluginNetworkGrants, PluginNetworkOperation, RtspExchangeCodec, RtspExchangeReply,
    StderrEmergencyLog, TargetKind,
};

const LOOPBACK: Ipv4Addr = Ipv4Addr::LOCALHOST;
#[path = "../sdk/host-runtime/tests/support/rtsp.rs"]
mod rtsp;
use rtsp::{CLIENT_TIMEOUT, serve_pending, wait_for_peer};

fn harness() -> (NetworkHost, Arc<MemoryAuditRecorder>) {
    let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap()));
    (
        NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog)),
        audit,
    )
}

fn denied<T>(result: NetworkResult<T>, expected: ReasonCode) -> u64 {
    match result {
        Err(NetworkError::Denied { reason, audit_id }) => {
            assert_eq!(reason, expected.as_str());
            audit_id
        }
        Err(error) => panic!("expected {expected:?}, got {error}"),
        Ok(_) => panic!("expected {expected:?}, network operation succeeded"),
    }
}

fn event(audit: &MemoryAuditRecorder, audit_id: u64) -> AuditEvent {
    audit
        .snapshot()
        .unwrap()
        .into_iter()
        .find(|event| event.id.get() == audit_id)
        .unwrap()
}

#[test]
fn ungranted_plugin_operations_reject_before_socket_io() {
    use PluginNetworkOperation::{ConnectTcp, ConnectUdp, ListenRtsp};

    let (host, audit) = harness();
    let endpoint = SocketAddr::from((LOOPBACK, 40000));
    let other = SocketAddr::from((LOOPBACK, 40001));
    let purpose = Purpose::new("Fetch preview metadata").unwrap();
    let mut grants = PluginNetworkGrants::default();
    grants.allow_tcp_connect(endpoint);
    let granted_plugin = host.plugin_network("preview", grants);
    let other_plugin = host.plugin_network("other", PluginNetworkGrants::default());

    for (result, plugin, operation) in [
        (
            other_plugin.connect_tcp(endpoint, &purpose).map(drop),
            "other",
            ConnectTcp { peer: endpoint },
        ),
        (
            granted_plugin.connect_tcp(other, &purpose).map(drop),
            "preview",
            ConnectTcp { peer: other },
        ),
        (
            granted_plugin.connect_udp(endpoint, &purpose).map(drop),
            "preview",
            ConnectUdp { peer: endpoint },
        ),
        (
            granted_plugin.serve_rtsp(endpoint, &purpose).map(drop),
            "preview",
            ListenRtsp { bind: endpoint },
        ),
    ] {
        let audit_id = denied(result, ReasonCode::AuthorizationDenied);
        let recorded = event(&audit, audit_id);
        assert_eq!(recorded.origin, Origin::plugin("plugin network", plugin));
        assert_eq!(recorded.decision, Decision::Reject);
        assert_eq!(recorded.target.kind(), TargetKind::Request);
        assert_eq!(recorded.condition.reason, ReasonCode::AuthorizationDenied);
        assert_eq!(
            recorded.evidence,
            Evidence::Host(HostEvidence::PluginNetwork {
                operation,
                purpose: purpose.clone(),
                finding: PluginNetworkFinding::GrantMissing,
            })
        );
    }
}

#[test]
fn granted_tcp_and_connected_udp_exchange_only_with_their_peers() {
    let tcp = TcpListener::bind((LOOPBACK, 0)).unwrap();
    let udp = UdpSocket::bind((LOOPBACK, 0)).unwrap();
    let unrelated = UdpSocket::bind((LOOPBACK, 0)).unwrap();
    udp.set_read_timeout(Some(CLIENT_TIMEOUT)).unwrap();
    let (host, audit) = harness();
    let mut grants = PluginNetworkGrants::default();
    let tcp_peer = tcp.local_addr().unwrap();
    let udp_peer = udp.local_addr().unwrap();
    grants.allow_tcp_connect(tcp_peer);
    grants.allow_udp_connect(udp_peer);
    let plugin = host.plugin_network("preview", grants);
    let purpose = Purpose::new("Fetch preview metadata").unwrap();

    let mut connection = plugin.connect_tcp(tcp_peer, &purpose).unwrap();
    let (mut remote, _) = tcp.accept().unwrap();
    remote.set_read_timeout(Some(CLIENT_TIMEOUT)).unwrap();
    connection.write_all(b"ping").unwrap();
    let mut buffer = [0; 4];
    remote.read_exact(&mut buffer).unwrap();
    assert_eq!(&buffer, b"ping");
    remote.write_all(b"pong").unwrap();
    connection.read_exact(&mut buffer).unwrap();
    assert_eq!(&buffer, b"pong");

    let connection = plugin.connect_udp(udp_peer, &purpose).unwrap();
    connection.send(b"ping").unwrap();
    let (size, sender) = udp.recv_from(&mut buffer).unwrap();
    assert_eq!(&buffer[..size], b"ping");
    assert_eq!(sender, connection.local_addr());
    unrelated.send_to(b"drop", sender).unwrap();
    udp.send_to(b"pong", sender).unwrap();
    let size = connection.recv(&mut buffer).unwrap();
    assert_eq!(&buffer[..size], b"pong");

    let events = audit.snapshot().unwrap();
    assert_eq!(events.len(), 2);
    for (event, operation) in events.iter().zip([
        PluginNetworkOperation::ConnectTcp { peer: tcp_peer },
        PluginNetworkOperation::ConnectUdp { peer: udp_peer },
    ]) {
        assert_eq!(event.origin, Origin::plugin("plugin network", "preview"));
        assert_eq!(event.condition.reason, ReasonCode::PluginNetworkAuthorized);
        assert_eq!(event.decision, Decision::Continue);
        assert_eq!(
            event.evidence,
            Evidence::Host(HostEvidence::PluginNetwork {
                operation,
                purpose: purpose.clone(),
                finding: PluginNetworkFinding::GrantMatched,
            })
        );
    }
}

fn rtsp_server(host: &NetworkHost, allowed: Ipv4Addr) -> Box<dyn RtspServer> {
    let bind = SocketAddr::from((LOOPBACK, 0));
    let mut grants = PluginNetworkGrants::default();
    grants.allow_rtsp(bind, [allowed.into()]);
    let plugin = host.plugin_network("preview", grants);
    plugin
        .serve_rtsp(bind, &Purpose::new("Serve preview controls").unwrap())
        .unwrap()
}

fn client(server: &dyn RtspServer) -> TcpStream {
    let client = TcpStream::connect(server.local_addr()).unwrap();
    client.set_read_timeout(Some(CLIENT_TIMEOUT)).unwrap();
    client.set_write_timeout(Some(CLIENT_TIMEOUT)).unwrap();
    client
}

fn assert_peer_closed(client: &mut TcpStream) {
    match client.read(&mut [0]) {
        Ok(0) => {}
        Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
        result => panic!("expected closed RTSP socket, got {result:?}"),
    }
}

#[test]
fn rtsp_serves_pipelined_requests_and_keeps_their_cseq_and_bodies() {
    let (host, audit) = harness();
    let server = rtsp_server(&host, LOOPBACK);
    assert!(server.try_accept().unwrap().is_none());
    let mut client = client(&*server);
    let mut connection = wait_for_peer(|| server.try_accept()).unwrap();
    assert_eq!(connection.peer_addr(), client.local_addr().unwrap());

    client.write_all(concat!(
        "OPTIONS * RTSP/1.0\r\ncseq: 7\r\n\r\n",
        "GET_PARAMETER rtsp://127.0.0.1/preview RTSP/1.0\r\nCSeq: 8\r\nContent-Length: 4\r\n\r\nping",
    ).as_bytes()).unwrap();
    let mut reply = |request: &RtspRequest| match request.method.as_str() {
        "OPTIONS" => RtspResponse::ok()
            .with_header("Public", "OPTIONS, GET_PARAMETER")
            .unwrap(),
        "GET_PARAMETER" => {
            assert_eq!(request.target, "rtsp://127.0.0.1/preview");
            assert_eq!(request.header("content-length"), Some("4"));
            assert_eq!(request.body, b"ping");
            RtspResponse::ok().with_body(b"pong".to_vec()).unwrap()
        }
        other => panic!("unexpected RTSP method {other}"),
    };
    assert!(connection.serve_next(&mut reply).unwrap());
    assert!(connection.serve_next(&mut reply).unwrap());
    let expected = concat!(
        "RTSP/1.0 200 OK\r\nCSeq: 7\r\nContent-Length: 0\r\nPublic: OPTIONS, GET_PARAMETER\r\n\r\n",
        "RTSP/1.0 200 OK\r\nCSeq: 8\r\nContent-Length: 4\r\n\r\npong",
    );
    let mut received = vec![0; expected.len()];
    client.read_exact(&mut received).unwrap();
    assert_eq!(received, expected.as_bytes());

    client.shutdown(Shutdown::Write).unwrap();
    assert!(!connection.serve_next(&mut reply).unwrap());
    assert_peer_closed(&mut client);
    let events = audit.snapshot().unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(
        events[0].condition.reason,
        ReasonCode::PluginNetworkAuthorized
    );
    assert_eq!(
        events[1].condition.reason,
        ReasonCode::PluginNetworkAuthorized
    );
    assert_eq!(events[2].condition.reason, ReasonCode::SessionEndedNormally);
    assert_eq!(events[2].target.kind(), TargetKind::Session);
    assert!(
        events
            .iter()
            .all(|event| event.decision == Decision::Continue)
    );
}

#[test]
fn rtsp_denies_ungranted_peers_and_closes_their_sockets() {
    let (host, audit) = harness();
    let server = rtsp_server(&host, Ipv4Addr::new(192, 0, 2, 1));
    let mut client = client(&*server);
    let peer = client.local_addr().unwrap();
    let audit_id = denied(
        wait_for_peer(|| server.try_accept()),
        ReasonCode::AuthorizationDenied,
    );
    assert_peer_closed(&mut client);

    let event = event(&audit, audit_id);
    assert_eq!(event.target.kind(), TargetKind::Request);
    assert_eq!(event.decision, Decision::Reject);
    assert_eq!(
        event.evidence,
        Evidence::Host(HostEvidence::PluginNetwork {
            operation: PluginNetworkOperation::AcceptRtsp {
                local: server.local_addr(),
                peer: Some(peer)
            },
            purpose: Purpose::new("Serve preview controls").unwrap(),
            finding: PluginNetworkFinding::GrantMissing,
        })
    );
}

#[test]
fn rtsp_malformed_frames_are_audited_and_terminate_only_the_affected_connection() {
    let (host, audit) = harness();
    check_malformed_frame(&host, &audit);
}

#[test]
fn a_panicking_recorder_cannot_preempt_the_rtsp_decision_or_the_emergency_audit() {
    use vibeshine::{AuditRecorder, EmergencyLogger, RecordError};

    struct Recorder(Arc<MemoryAuditRecorder>);
    impl AuditRecorder for Recorder {
        fn record(&self, event: &AuditEvent) -> Result<(), RecordError> {
            if event.decision == Decision::Terminate {
                panic!("recorder stopped");
            }
            self.0.record(event)
        }
    }
    impl EmergencyLogger for Recorder {
        fn record_failure(&self, event: &AuditEvent, error: &RecordError) {
            assert_eq!(error.to_string(), "The network audit recorder panicked");
            self.0.record(event).unwrap();
        }
    }
    let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(8).unwrap()));
    let recorder = Arc::new(Recorder(audit.clone()));
    let host = NetworkHost::new(recorder.clone(), recorder);
    check_malformed_frame(&host, &audit);
}

fn check_malformed_frame(host: &NetworkHost, audit: &MemoryAuditRecorder) {
    let server = rtsp_server(host, LOOPBACK);
    let mut bad_client = client(&*server);
    let mut bad_connection = wait_for_peer(|| server.try_accept()).unwrap();
    let mut good_client = client(&*server);
    let mut good_connection = wait_for_peer(|| server.try_accept()).unwrap();

    bad_client
        .write_all(
            b"OPTIONS * RTSP/1.0\r\nAuthorization: Bearer secret\r\nCSeq: 9\r\ncseq: 10\r\n\r\n",
        )
        .unwrap();
    let mut forbidden = |_: &RtspRequest| panic!("malformed frame reached plugin handler");
    let audit_id = denied(
        bad_connection.serve_next(&mut forbidden),
        ReasonCode::RtspInvalidFrame,
    );
    assert!(!bad_connection.serve_next(&mut forbidden).unwrap());
    assert_peer_closed(&mut bad_client);
    let event = event(audit, audit_id);
    assert_eq!(event.target.kind(), TargetKind::Session);
    assert_eq!(event.decision, Decision::Terminate);
    assert_eq!(
        event.condition.error.as_deref(),
        Some("invalid or repeated RTSP CSeq")
    );
    assert_eq!(audit.snapshot().unwrap().len(), 4);

    good_client
        .write_all(b"OPTIONS * RTSP/1.0\r\nCSeq: 11\r\n\r\n")
        .unwrap();
    assert!(
        good_connection
            .serve_next(&mut |_| RtspResponse::ok())
            .unwrap()
    );
    let expected = b"RTSP/1.0 200 OK\r\nCSeq: 11\r\nContent-Length: 0\r\n\r\n";
    let mut received = vec![0; expected.len()];
    good_client.read_exact(&mut received).unwrap();
    assert_eq!(received, expected);
}

#[test]
fn a_stalled_rtsp_frame_expires_through_session_enforcement() {
    let (host, audit) = harness();
    let server = rtsp_server(&host, LOOPBACK);
    let mut client = client(&*server);
    let mut connection = wait_for_peer(|| server.try_accept()).unwrap();
    client.write_all(b"OPTIONS * RTSP/1.0\r\nCSeq:").unwrap();

    let result = connection.serve_next(&mut |_| panic!("partial RTSP request reached the handler"));
    let audit_id = denied(result, ReasonCode::RtspDeadlineExceeded);
    assert_peer_closed(&mut client);
    let event = event(&audit, audit_id);
    assert_eq!(event.target.kind(), TargetKind::Session);
    assert_eq!(event.decision, Decision::Terminate);
    assert_eq!(event.origin, Origin::plugin("plugin network", "preview"));
}

struct Transaction {
    fail_seal: bool,
}

impl RtspExchangeCodec for Transaction {
    fn open(&mut self, wire: &mut dyn Read) -> std::io::Result<Option<Vec<u8>>> {
        let mut payload = Vec::new();
        wire.read_to_end(&mut payload)?;
        Ok(Some(payload))
    }
    fn seal(&mut self, response: &[u8]) -> std::io::Result<Vec<u8>> {
        if self.fail_seal {
            return Err(std::io::Error::new(
                ErrorKind::BrokenPipe,
                "private fixture detail",
            ));
        }
        Ok(response.to_vec())
    }
}

fn play_server(host: &NetworkHost) -> vibeshine::GovernedRtspServer {
    let bind = SocketAddr::from((LOOPBACK, 0));
    let mut grants = PluginNetworkGrants::default();
    grants.allow_rtsp(bind, [LOOPBACK.into()]);
    host.plugin_network("play fixture", grants)
        .serve_governed_rtsp(bind, &Purpose::new("Negotiate PLAY").unwrap())
        .unwrap()
}

fn play_peer(server: &dyn RtspServer) -> TcpStream {
    let mut wire = client(server);
    wire.write_all(b"PLAY / RTSP/1.0\r\nCSeq: 1\r\n\r\n")
        .unwrap();
    wire.shutdown(Shutdown::Write).unwrap();
    wire
}

#[test]
fn play_cleanup_cannot_hide_the_denial_or_block_the_next_client() {
    use streaming_host_sdk::logging::{Diagnostic, Logger};
    use vibeshine::RtspRefusal;
    let (host, audit) = harness();
    let (send, warnings) = std::sync::mpsc::channel();
    let logger = Logger::with_diagnostics(move |event| {
        if let Diagnostic::Warning(warning) = event {
            let _ = send.send(warning.clone());
        }
        Err(ErrorKind::BrokenPipe.into())
    });
    let server = play_server(&host).with_logger(&logger);
    let codec = |_| Ok(Box::new(Transaction { fail_seal: false }) as Box<dyn RtspExchangeCodec>);
    for stalled in [true, false] {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let mut wire = play_peer(&server);
        let started = std::time::Instant::now();
        let result = serve_pending(&server, codec, |_, _, _| {
            Ok(RtspExchangeReply::Refusal {
                failure: RtspRefusal::ApplicationResourceFenced,
                on_authorized: Box::new(move |_| {
                    if stalled {
                        let _ = held.recv_timeout(Duration::from_secs(3));
                    } else {
                        panic!("rollback failed");
                    }
                }),
            })
        });
        assert!(started.elapsed() < CLIENT_TIMEOUT);
        let id = denied(result, ReasonCode::StreamPrerequisiteUnavailable);
        let mut reply = String::new();
        wire.read_to_string(&mut reply).unwrap();
        assert!(reply.starts_with("RTSP/1.0 503"));
        assert!(
            !reply.contains("Retry-After:"),
            "an unconfirmed resource cannot be retried"
        );
        assert!(reply.contains(&format!("X-Vibeshine-Audit-ID: {id}\r\n")));
        assert_eq!(event(&audit, id).decision, Decision::Reject);
        let warning = warnings.recv_timeout(CLIENT_TIMEOUT).unwrap();
        assert_eq!(warning.audit_id, Some(id));
        assert_eq!(warning.operation, "rtsp.refusal");
        assert_eq!(warning.reason.contains("deadline"), stalled);
        let mut next = play_peer(&server);
        assert!(
            serve_pending(&server, codec, |_, _, _| Ok(RtspExchangeReply::Success(
                RtspResponse::ok()
            )))
            .unwrap()
        );
        let mut success = String::new();
        next.read_to_string(&mut success).unwrap();
        assert!(success.starts_with("RTSP/1.0 200"));
        drop(release);
    }

    let mut wire = play_peer(&server);
    let result = serve_pending(
        &server,
        |_| Ok(Box::new(Transaction { fail_seal: true })),
        |_, _, _| Err(RtspRefusal::LaunchEnded),
    );
    let id = denied(result, ReasonCode::StreamTargetUnavailable);
    assert_peer_closed(&mut wire);
    let warning = warnings.recv_timeout(CLIENT_TIMEOUT).unwrap();
    assert_eq!(warning.audit_id, Some(id));
    assert!(warning.reason.contains("deliver"));
    assert!(!warning.reason.contains("private fixture detail"));
    assert_eq!(event(&audit, id).decision, Decision::Reject);
}

#[test]
fn governed_play_preserves_the_request_and_commits_only_after_delivery() {
    let (host, audit) = harness();
    let server = play_server(&host);
    let connect = || play_peer(&server);
    let codec = |_| Ok(Box::new(Transaction { fail_seal: false }) as Box<dyn RtspExchangeCodec>);
    let reason = ReasonCode::CaptureNoViableBackend;
    let mut retired = None;

    use std::time::Instant;
    use vibeshine::RtspRefusal;
    assert!(RtspRefusal::preparation_deadline(Instant::now() + Duration::from_secs(60)).is_none());
    let timeout = ReasonCode::StreamPreparationDeadlineExceeded;
    let mut wire = connect();
    let denied_after_commands = serve_pending(&server, codec, |_, _, request| {
        request.begin_single_use_preparation("Starting the application");
        request.advance_exchange_preparation("Waiting for application readiness");
        assert!(
            request
                .begin_exchange_attempt("Replaying application setup")
                .is_none()
        );
        Err(RtspRefusal::preparation_deadline(Instant::now()).unwrap())
    });
    let id = denied(denied_after_commands, timeout);
    let mut denial = String::new();
    wire.read_to_string(&mut denial).unwrap();
    assert!(denial.contains(&format!("X-Vibeshine-Audit-ID: {id}\r\n")));
    assert!(!denial.contains("Retry-After:"));
    let initial_cause = "Waiting for capture to prepare";
    let pending_cause = "Waiting for the input provider";
    // A deadline is a distinct decision. An earlier observation can explain
    // what is pending only while the attempt is still at the same operation.
    for (advanced, retried) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut wire = connect();
        let mut original = None;
        let (signal, authorized) = std::sync::mpsc::channel();
        let rejected = serve_pending(&server, codec, |_, _, request| {
            let first = request.begin_exchange_attempt(initial_cause).unwrap();
            original = Some(first.target().assess(
                Origin::component("capture fixture"),
                Condition::new(reason),
                HostEvidence::Fallbacks(FallbackAssessment::Incomplete(vec![])),
            ));
            if advanced {
                first.target().advance_exchange_preparation(pending_cause);
            }
            first.retire();
            if retried {
                let _retry = request.begin_exchange_attempt(initial_cause).unwrap();
            }
            retired = Some(request);
            let records = audit.clone();
            Ok(RtspExchangeReply::Refusal {
                failure: RtspRefusal::preparation_deadline(Instant::now()).unwrap(),
                on_authorized: Box::new(move |action| {
                    let recorded = event(&records, action.audit_id().get());
                    assert_eq!(recorded.decision, Decision::Reject);
                    assert_eq!(recorded.target, action.target());
                    signal.send(action).unwrap();
                }),
            })
        });
        let id = denied(rejected, timeout);
        let action = authorized.try_recv().unwrap();
        assert_eq!(action.reason(), timeout);
        assert_eq!(action.audit_id().get(), id);
        assert!(authorized.try_recv().is_err());
        let mut reply = String::new();
        wire.read_to_string(&mut reply).unwrap();
        assert!(reply.starts_with("RTSP/1.0 503"));
        assert!(reply.contains("Retry-After: 1\r\n"));
        assert!(reply.contains(&format!("X-Vibeshine-Reason: {}\r\n", timeout.as_str())));
        assert!(reply.contains(&format!("X-Vibeshine-Audit-ID: {id}\r\n")));
        let original = original.unwrap();
        assert_eq!(original.decision, Decision::NeedsEvidence);
        assert_ne!(original.audit_id.get(), id);
        let pending = event(&audit, id);
        assert_eq!(
            pending.target,
            event(&audit, original.audit_id.get()).target
        );
        assert_eq!(pending.target, retired.as_ref().unwrap().id());
        assert_eq!(
            pending.condition.error.as_deref(),
            Some(if advanced && !retried {
                pending_cause
            } else {
                initial_cause
            })
        );
        let Evidence::Host(HostEvidence::PreparationDeadline { pending, .. }) = pending.evidence
        else {
            panic!("missing host deadline evidence")
        };
        assert_eq!(pending, (!advanced).then_some((reason, original.audit_id)));
        let late = retired.take().unwrap().assess(
            Origin::component("late capture result"),
            Condition::new(reason),
            HostEvidence::Fallbacks(FallbackAssessment::Complete(vec![])),
        );
        assert_eq!(late.decision, Decision::NeedsEvidence);
    }

    // A verified replacement resolves the matching report, even if the
    // enclosing preparation operation has not yet advanced to the next stage.
    for replacement in [reason, ReasonCode::EncoderNoViableBackend] {
        let mut wire = connect();
        let mut pending_id = None;
        let result = serve_pending(&server, codec, |_, _, request| {
            let attempt = request.begin_exchange_attempt(initial_cause).unwrap();
            let mut target = attempt.target();
            pending_id = Some(
                target
                    .assess(
                        Origin::component("pending source"),
                        Condition::new(reason),
                        HostEvidence::Fallbacks(FallbackAssessment::Incomplete(vec![])),
                    )
                    .audit_id,
            );
            let receipt = target.assess(
                Origin::component("verified replacement"),
                Condition::new(replacement),
                HostEvidence::Fallbacks(FallbackAssessment::Complete(vec![FallbackCandidate {
                    name: "compatible input".into(),
                    status: FallbackStatus::Available,
                }])),
            );
            assert!(matches!(receipt.decision, Decision::UseFallback { .. }));
            Err(RtspRefusal::preparation_deadline(Instant::now()).unwrap())
        });
        let id = denied(result, timeout);
        let Evidence::Host(HostEvidence::PreparationDeadline { pending, .. }) =
            event(&audit, id).evidence
        else {
            panic!("missing deadline evidence");
        };
        assert_eq!(
            pending,
            (replacement != reason).then_some((reason, pending_id.unwrap()))
        );
        let mut reply = String::new();
        wire.read_to_string(&mut reply).unwrap();
        assert!(reply.contains(&format!("X-Vibeshine-Audit-ID: {id}\r\n")));
    }

    let mut wire = connect();
    let mut original = None;
    let rejected = serve_pending(&server, codec, |_, _, request| {
        let attempt = request.begin_exchange_attempt("Starting capture").unwrap();
        original = Some(attempt.target().assess(
            Origin::component("capture fixture"),
            Condition::new(reason),
            HostEvidence::Fallbacks(FallbackAssessment::Complete(vec![])),
        ));
        attempt.retire();
        assert!(request.begin_exchange_attempt(pending_cause).is_none());
        Ok(RtspExchangeReply::AfterWrite(
            RtspResponse::ok(),
            Box::new(|| panic!("a rejected PLAY committed")),
        ))
    });
    let original = original.unwrap();
    assert_eq!(denied(rejected, reason), original.audit_id.get());
    let mut reply = String::new();
    wire.read_to_string(&mut reply).unwrap();
    assert!(reply.contains(&format!(
        "X-Vibeshine-Audit-ID: {}\r\n",
        original.audit_id.get()
    )));
    assert!(!reply.contains("Retry-After:"));

    let mut wire = connect();
    let result = serve_pending(
        &server,
        |_| Ok(Box::new(Transaction { fail_seal: true })),
        |_, _, _| {
            Ok(RtspExchangeReply::AfterWrite(
                RtspResponse::ok(),
                Box::new(|| panic!("an undelivered PLAY committed")),
            ))
        },
    );
    let Err(NetworkError::Io { source, audit_id }) = result else {
        panic!("a failed response write must remain an I/O error");
    };
    assert_eq!(source.kind(), ErrorKind::BrokenPipe);
    assert_eq!(source.to_string(), "private fixture detail");
    let recorded = event(&audit, audit_id);
    assert_eq!(recorded.condition.reason, ReasonCode::PluginNetworkIoFailed);
    assert!(
        !recorded
            .condition
            .error
            .unwrap()
            .contains("private fixture detail")
    );
    assert_peer_closed(&mut wire);

    let mut wire = connect();
    let committed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = committed.clone();
    assert!(
        serve_pending(&server, codec, |_, _, _| Ok(RtspExchangeReply::AfterWrite(
            RtspResponse::ok(),
            Box::new(move || {
                // Observe the response while the connection is still in the callback.
                let expected = b"RTSP/1.0 200 OK\r\nCSeq: 1\r\nContent-Length: 0\r\n\r\n";
                let mut header = vec![0; expected.len()];
                wire.read_exact(&mut header).unwrap();
                assert_eq!(header, expected);
                observed.store(true, std::sync::atomic::Ordering::Release);
            })
        )))
        .unwrap()
    );
    assert!(committed.load(std::sync::atomic::Ordering::Acquire));
}

#[test]
fn an_os_bind_failure_is_audited_against_its_authorized_attempt() {
    let occupied = TcpListener::bind((LOOPBACK, 0)).unwrap();
    let bind = occupied.local_addr().unwrap();
    let (host, audit) = harness();
    let mut grants = PluginNetworkGrants::default();
    grants.allow_rtsp(bind, [LOOPBACK.into()]);
    let plugin = host.plugin_network("preview", grants);
    let result = plugin.serve_rtsp(bind, &Purpose::new("Serve preview controls").unwrap());
    let Err(NetworkError::Io { source, audit_id }) = result else {
        panic!("expected audited I/O error on occupied address");
    };
    assert_eq!(source.kind(), ErrorKind::AddrInUse);
    let events = audit.snapshot().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[0].condition.reason,
        ReasonCode::PluginNetworkAuthorized
    );
    assert_eq!(
        events[1].condition.reason,
        ReasonCode::PluginNetworkIoFailed
    );
    assert_eq!(events[1].target, events[0].target);
    assert_eq!(events[1].id.get(), audit_id);
    assert_eq!(events[1].decision, Decision::Continue);
}

#[test]
fn tcp_service_requires_a_separate_bind_and_peer_grant() {
    use streaming_host_sdk::network::TcpServiceNetwork;
    let (host, audit) = harness();
    let bind = SocketAddr::from((LOOPBACK, 0));
    let purpose = Purpose::new("Test Moonlight pairing").unwrap();
    let mut grants = PluginNetworkGrants::default();
    grants.allow_rtsp(bind, [LOOPBACK.into()]);
    let rtsp_only = host.plugin_network("pairing", grants);
    denied(
        rtsp_only.listen_tcp(bind, &purpose),
        ReasonCode::AuthorizationDenied,
    );

    let mut grants = PluginNetworkGrants::default();
    grants.allow_tcp_listen(bind, []);
    let listener = host
        .plugin_network("pairing", grants)
        .listen_tcp(bind, &purpose)
        .unwrap();
    let mut wire = TcpStream::connect(listener.local_addr()).unwrap();
    wire.set_read_timeout(Some(CLIENT_TIMEOUT)).unwrap();
    let id = denied(listener.accept(), ReasonCode::AuthorizationDenied);
    assert_eq!(wire.read(&mut [0]).unwrap(), 0);
    let entry = event(&audit, id);
    assert_eq!(entry.target.kind(), TargetKind::Request);
    assert_eq!(entry.decision, Decision::Reject);
    assert!(matches!(
        entry.evidence,
        Evidence::Host(HostEvidence::PluginNetwork {
            operation: PluginNetworkOperation::AcceptTcp { peer: Some(_), .. },
            finding: PluginNetworkFinding::GrantMissing,
            ..
        })
    ));
}

#[test]
fn lan_grants_do_not_inherit_loopback_or_grant_other_ports() {
    use streaming_host_sdk::network::TcpServiceNetwork;
    let (host, audit) = harness();
    let bind = SocketAddr::from((LOOPBACK, 0));
    let mut grants = PluginNetworkGrants::default();
    grants.allow_tcp_lan(bind, |_| Some(Ipv4Addr::new(255, 255, 255, 0)), None);
    grants.allow_rtsp_lan(bind, |_| Some(Ipv4Addr::new(255, 255, 255, 0)));
    let network = host.plugin_network("local-pairing", grants);
    let purpose = Purpose::new("LAN admission test").unwrap();
    denied(
        network.listen_tcp(SocketAddr::from((LOOPBACK, 1)), &purpose),
        ReasonCode::AuthorizationDenied,
    );
    let server = network.listen_tcp(bind, &purpose).unwrap();
    let mut wire = TcpStream::connect(server.local_addr()).unwrap();
    wire.set_read_timeout(Some(CLIENT_TIMEOUT)).unwrap();
    let id = denied(server.accept(), ReasonCode::AuthorizationDenied);
    assert_eq!(event(&audit, id).decision, Decision::Reject);
    assert_eq!(wire.read(&mut [0]).unwrap(), 0);
    let rtsp = network.serve_rtsp(bind, &purpose).unwrap();
    let mut wire = TcpStream::connect(rtsp.local_addr()).unwrap();
    wire.set_read_timeout(Some(CLIENT_TIMEOUT)).unwrap();
    let id = denied(rtsp.try_accept(), ReasonCode::AuthorizationDenied);
    assert_eq!(event(&audit, id).decision, Decision::Reject);
    assert_eq!(wire.read(&mut [0]).unwrap(), 0);
}

#[test]
fn polling_tcp_idle_is_silent_and_peer_denial_keeps_its_audit_receipt() {
    use streaming_host_sdk::network::TcpServiceNetwork;
    let (host, audit) = harness();
    let bind = SocketAddr::from((LOOPBACK, 0));
    let mut grants = PluginNetworkGrants::default();
    grants.allow_tcp_listen(bind, []);
    let listener = host
        .plugin_network("pairing", grants)
        .listen_tcp(bind, &Purpose::new("Serve discovery").unwrap())
        .unwrap();
    let addr = listener.local_addr();
    let mut server = listener.into_polling().unwrap();
    let count = audit.snapshot().unwrap().len();
    assert!(server.try_accept().unwrap().is_none());
    assert_eq!(audit.snapshot().unwrap().len(), count);
    let mut peer = TcpStream::connect(addr).unwrap();
    peer.set_read_timeout(Some(CLIENT_TIMEOUT)).unwrap();
    let id = denied(
        wait_for_peer(|| server.try_accept()),
        ReasonCode::AuthorizationDenied,
    );
    assert_eq!(event(&audit, id).decision, Decision::Reject);
    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    assert!(server.try_accept().unwrap().is_none());
}

#[test]
fn persistent_tcp_rechecks_peer_grant_and_bounds_each_idle_read() {
    let (host, audit) = harness();
    let bind = SocketAddr::from((LOOPBACK, 0));
    let purpose = Purpose::new("Import local USB device").unwrap();
    let mut grants = PluginNetworkGrants::default();
    denied(
        host.plugin_network("device", PluginNetworkGrants::default())
            .listen_persistent_tcp(bind, &purpose),
        ReasonCode::AuthorizationDenied,
    );
    grants.allow_tcp_listen(bind, []);
    let listener = host
        .plugin_network("device", grants)
        .listen_persistent_tcp(bind, &purpose)
        .unwrap();
    let _client = TcpStream::connect(listener.local_addr()).unwrap();
    let id = denied(listener.accept(), ReasonCode::AuthorizationDenied);
    assert_eq!(event(&audit, id).decision, Decision::Reject);

    let mut grants = PluginNetworkGrants::default();
    grants.allow_tcp_listen(bind, [LOOPBACK.into()]);
    let listener = host
        .plugin_network("device", grants)
        .listen_persistent_tcp(bind, &purpose)
        .unwrap();
    let mut client = TcpStream::connect(listener.local_addr()).unwrap();
    let (_, mut server) = listener.accept().unwrap();
    let mut data = [0];
    assert!(matches!(
        server.read(&mut data).unwrap_err().kind(),
        ErrorKind::TimedOut | ErrorKind::WouldBlock
    ));
    client.write_all(&[42]).unwrap();
    server.read_exact(&mut data).unwrap();
    assert_eq!(data, [42]);
}
