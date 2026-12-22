//! Exercise calibration over the same paired TLS and UDP interfaces as Moonlight.
use super::*;
use std::net::UdpSocket;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

fn drain(socket: &UdpSocket) {
    socket.set_nonblocking(true).unwrap();
    let mut packet = [0; 2048];
    while socket.recv_from(&mut packet).is_ok() {}
    socket.set_nonblocking(false).unwrap();
}

fn client_wire(
    addr: SocketAddr,
    pin: &CertificateDer<'static>,
    device: &Device,
) -> StreamOwned<ClientConnection, TcpStream> {
    let builder = ClientConfig::builder_with_provider(Arc::new(default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pin(pin.clone())));
    let config = builder
        .with_client_auth_cert(vec![device.cert.clone()], device.key.clone_key().into())
        .unwrap();
    let tls = ClientConnection::new(Arc::new(config), "localhost".try_into().unwrap()).unwrap();
    let socket = socket(addr);
    socket
        .set_read_timeout(Some(Duration::from_secs(6)))
        .unwrap();
    StreamOwned::new(tls, socket)
}

fn start_handshake(
    addr: SocketAddr,
    pin: &CertificateDer<'static>,
    device: &Device,
    udp_port: u16,
) -> (StreamOwned<ClientConnection, TcpStream>, u16) {
    let mut wire = client_wire(addr, pin, device);
    write!(wire, "GET /pyrowave-udp-probe?kbps=5000&port={udp_port}&packetsize=1392&token={TOKEN}&handshake=1 HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
    wire.flush().unwrap();
    // The server must flush the port before waiting for our UDP handshake.
    let mut headers = Vec::new();
    while !headers.ends_with(b"\r\n\r\n") {
        let mut next = [0];
        wire.read_exact(&mut next).unwrap();
        headers.push(next[0]);
        assert!(headers.len() <= 8192, "unbounded HTTP response headers");
    }
    let headers = std::str::from_utf8(&headers).unwrap();
    assert!(headers.starts_with("HTTP/1.1 200"), "{headers}");
    let port = headers
        .lines()
        .find_map(|line| {
            line.split_once(':')
                .filter(|(name, _)| name.eq_ignore_ascii_case("X-PyroWave-Udp-Port"))
        })
        .map(|(_, value)| value.trim().parse().unwrap())
        .expect("the handshake port was not sent before the body");
    (wire, port)
}

#[test]
fn paired_udp_probe_rejects_wrong_token_and_recovers_for_a_healthy_peer() {
    let db = Database::new();
    let s = Service::open(&db);
    let device = Device::new();
    let impostor = Device::new();
    let (pin, proof, matched) = transcript(&s, &device, PIN);
    assert!(matched);
    assert_eq!(
        field(
            &pair_command(&s.server, "clientpairingsecret", &proof),
            "paired"
        ),
        "1"
    );
    assert_eq!(
        field(&https(&s.server, &pin, Some(&device), CONFIRM), "paired"),
        "1"
    );

    let host = NetworkHost::new(s.audit.clone(), Arc::new(StderrEmergencyLog));
    let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    let mut grants = PluginNetworkGrants::default();
    grants.allow_tcp_listen(bind, [bind.ip()]);
    grants.allow_rtsp(bind, [bind.ip()]);
    let network = host.plugin_network("calibration-wire-test", grants);
    let mut server = PairingService::bind(s.pairing.clone(), host, &network, bind, bind).unwrap();
    server
        .enable_virtual_screen_streaming(&network, bind)
        .unwrap();
    let service = server.start().unwrap();
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    udp.set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    let port = udp.local_addr().unwrap().port();
    assert!(port >= 1024);
    let url = format!(
        "/pyrowave-udp-probe?kbps=5000&port={port}&packetsize=1392&token={TOKEN}&handshake=1"
    );

    // An unpaired certificate cannot cause packets to be sent to its socket.
    let denied = exchange_tls(service.https_addr(), &pin, Some(&impostor), &url);
    s.assert_denial(&denied, ReasonCode::AuthInvalid);
    let mut packet = [0; 2048];
    assert!(udp.recv_from(&mut packet).is_err());

    // A correctly authenticated client still cannot establish the UDP return
    // route with a different token. Failure closes the affected request only.
    let (mut failed, announced) = start_handshake(service.https_addr(), &pin, &device, port);
    let warmup = udp.recv_from(&mut packet).unwrap();
    assert_eq!(&packet[..warmup.0], TOKEN.as_bytes());
    udp.send_to(
        b"ffffffffffffffffffffffffffffffff",
        (Ipv4Addr::LOCALHOST, announced),
    )
    .unwrap();
    let mut failed_body = String::new();
    failed.read_to_string(&mut failed_body).unwrap();
    assert!(failed_body.contains("status_code=\"500\""), "{failed_body}");
    drain(&udp);

    // A pending stream owns the same capacity as a calibration, so a probe
    // must not inject burst traffic into that stream's network path.
    let launch = exchange_tls(
        service.https_addr(),
        &pin,
        Some(&device),
        "/launch?appid=1&mode=1280x720x60&rikey=00000000000000000000000000000000&rikeyid=7",
    );
    assert_eq!(field(&launch, "gamesession"), "1");
    let busy = exchange_tls(service.https_addr(), &pin, Some(&device), &url);
    assert!(busy.starts_with("HTTP/1.1 400"), "{busy}");
    assert!(udp.recv_from(&mut packet).is_err());
    let cancel = exchange_tls(service.https_addr(), &pin, Some(&device), "/cancel");
    assert_eq!(field(&cancel, "cancel"), "1");

    // A launch that arrives during a probe cancels that probe before
    // reserving the stream. It must not inherit the probe's pending work.
    let (mut interrupted, announced) = start_handshake(service.https_addr(), &pin, &device, port);
    udp.send_to(TOKEN.as_bytes(), (Ipv4Addr::LOCALHOST, announced))
        .unwrap();
    // A malformed launch cannot acquire the stream slot, so it must not
    // preempt the already authorized calibration. Drain old packets after
    // the response and require a newly received measured datagram.
    let invalid = exchange_tls(
        service.https_addr(),
        &pin,
        Some(&device),
        "/launch?appid=1&mode=invalid&rikey=00000000000000000000000000000000&rikeyid=7",
    );
    assert!(invalid.contains("status_code=\"400\""), "{invalid}");
    drain(&udp);
    let deadline = Instant::now() + Duration::from_millis(500);
    let mut probe_continues = false;
    while Instant::now() < deadline {
        if let Ok((len, source)) = udp.recv_from(&mut packet)
            && len == 1440
            && source.port() == announced
            && &packet[..32] == TOKEN.as_bytes()
        {
            probe_continues = true;
            break;
        }
    }
    assert!(probe_continues, "invalid launch interrupted calibration");
    let launch = exchange_tls(
        service.https_addr(),
        &pin,
        Some(&device),
        "/launch?appid=1&mode=1280x720x60&rikey=00000000000000000000000000000000&rikeyid=7",
    );
    assert_eq!(field(&launch, "gamesession"), "1");
    let mut interrupted_body = String::new();
    interrupted.read_to_string(&mut interrupted_body).unwrap();
    assert!(
        interrupted_body.contains("status_code=\"500\""),
        "{interrupted_body}"
    );
    let cancel = exchange_tls(service.https_addr(), &pin, Some(&device), "/cancel");
    assert_eq!(field(&cancel, "cancel"), "1");
    drain(&udp);

    // A subsequent request with the exact token receives measured datagrams
    // from the announced socket and an independently verifiable final receipt.
    let (mut healthy, announced) = start_handshake(service.https_addr(), &pin, &device, port);
    udp.send_to(TOKEN.as_bytes(), (Ipv4Addr::LOCALHOST, announced))
        .unwrap();
    let mut received = 0usize;
    let until = Instant::now() + Duration::from_millis(2300);
    while Instant::now() < until {
        match udp.recv_from(&mut packet) {
            Ok((len, source)) if len == 1440 && source.port() == announced => {
                assert_eq!(&packet[..32], TOKEN.as_bytes());
                received += 1;
            }
            Ok(_) => {} // Unmeasured warmups from either handshake.
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(error) => panic!("UDP probe receive failed: {error}"),
        }
    }
    let mut body = String::new();
    healthy.read_to_string(&mut body).unwrap();
    assert!(body.contains("status_code=\"200\""), "{body}");
    let expected = field(&body, "expected").parse::<usize>().unwrap();
    let sent = field(&body, "sent").parse::<usize>().unwrap();
    assert_eq!(expected, 5_000_000usize * 2 / (8 * (1392 + 134)));
    assert!(received > 0 && received <= sent && sent <= expected);

    // The legacy client path is a bounded HTTPS sample. Verify the complete
    // wire body independently rather than trusting the Content-Length alone.
    let legacy = exchange_tls_bytes(
        service.https_addr(),
        &pin,
        Some(&device),
        "/pyrowave-bandwidth-probe",
    );
    let split = legacy
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap();
    let headers = std::str::from_utf8(&legacy[..split]).unwrap();
    assert!(headers.starts_with("HTTP/1.1 200"), "{headers}");
    let bytes = &legacy[split + 4..];
    assert_eq!(bytes.len(), 32 * 1024 * 1024);
    assert!(bytes.iter().all(|byte| *byte == 0x5a));
}
