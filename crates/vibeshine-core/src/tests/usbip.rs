use super::*;

const TARGET: &str = "/usbip/v1?vid=054c&pid=0ce6";

fn request(service: &Service, device: Option<&Device>, target: &str) -> String {
    let server = &service.server;
    let bytes = format!(
        "GET {target} HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: sdk-usbip/1\r\n\r\n"
    );
    thread::scope(|scope| {
        let listener = scope.spawn(|| server.serve_https().unwrap());
        let reply = request_tls(
            server.https_addr(),
            &service.pairing.host.cert,
            device,
            bytes.as_bytes(),
        );
        listener.join().unwrap();
        String::from_utf8(reply).unwrap()
    })
}

#[test]
fn usbip_upgrade_requires_pairing_and_a_live_stream_for_the_same_leaf() {
    let db = Database::new();
    let mut s = Service::open(&db);
    s.enable_streaming();
    let owner = Device::new();
    let other = Device::new();
    assert_audited(&s, &request(&s, None, TARGET), 401, ReasonCode::AuthInvalid);
    assert_audited(
        &s,
        &request(&s, Some(&owner), TARGET),
        401,
        ReasonCode::AuthInvalid,
    );
    for client in [&owner, &other] {
        s.pairing.host.trust(&client.cert, None).unwrap();
    }
    let get = |path| https(&s.server, &s.pairing.host.cert, Some(&owner), path);
    assert_audited(&s, &get(TARGET), 400, ReasonCode::HttpInvalidRequest);
    let bad_id = request(&s, Some(&owner), "/usbip/v1?vid=054c&pid=0ce6&pid=0ce6");
    assert!(bad_id.starts_with("HTTP/1.1 400 "), "{bad_id}");
    let launch = get(
        "/launch?appid=1&mode=1280x720x60&rikey=81818181818181818181818181818181&rikeyid=7&localAudioPlayMode=0",
    );
    assert_eq!(field(&launch, "gamesession"), "1");
    assert_audited(
        &s,
        &request(&s, Some(&owner), TARGET),
        403,
        ReasonCode::AuthorizationDenied,
    );
    let playing = s
        .server
        .handler
        .sessions
        .as_ref()
        .unwrap()
        .connect_fixture();
    assert!(playing.session().live());
    assert_audited(
        &s,
        &request(&s, Some(&other), TARGET),
        403,
        ReasonCode::AuthorizationDenied,
    );
    assert!(playing.session().live());
}
