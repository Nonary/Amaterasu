//! One unchanged SDK example is exercised natively and as an isolated worker.
use super::*;
use api::Protocol;

pub(super) fn exchange(s: &Service, device: &Device, request: &str) -> String {
    String::from_utf8(exchange_bytes(s, device, request)).unwrap()
}

fn exchange_bytes(s: &Service, device: &Device, request: &str) -> Vec<u8> {
    raw(s, device, request.as_bytes())
}

fn raw(s: &Service, device: &Device, request: &[u8]) -> Vec<u8> {
    let api = &s.server;
    thread::scope(|scope| {
        let serving = scope.spawn(|| api.serve_https().unwrap());
        let bytes = request_tls(
            s.server.https_addr(),
            &s.pairing.host.cert,
            Some(device),
            request,
        );
        serving.join().unwrap();
        bytes
    })
}

#[test]
fn native_dialect_uses_the_normal_console_and_paired_api() {
    exercise(|p| {
        p.with_client_dialect("example.workshop", workshop::Workshop::default())
            .unwrap()
    });
}

pub(super) fn exercise(install: impl FnOnce(Pairing) -> Pairing) {
    const ITEM: &str = "/workshop/v1/profiles/steam%3A52";
    let db = Database::new();
    let mut server = Service::configure(&db, |p| install(apollo::install(p)));
    server.enable_streaming();
    let a = Device::new();
    let b = Device::new();
    for d in [&a, &b] {
        server.pairing.host.trust(&d.cert, None).unwrap();
    }
    let console = server.pairing.protocol.console();
    assert_eq!(console["applications"].as_array().unwrap().len(), 1);
    let owner = console["applications"][0]["id"].as_str().unwrap();
    let key = format!("plugins.{owner}.quiet_pad");
    assert_eq!(console["applications"][0]["keys"]["quiet_pad"], key);
    assert!(
        server
            .pairing
            .protocol
            .validate_application(&json!({&key:true}))
    );
    assert!(
        !server
            .pairing
            .protocol
            .validate_application(&json!({&key:7}))
    );
    assert_eq!(
        field(&http(&server.server, "/serverinfo"), "WorkshopVersion"),
        "1"
    );
    assert!(!get(&server, &b, "/serverinfo").contains("<WorkshopTiming>"));
    let info = get(&server, &a, "/serverinfo?workshop=1");
    assert_eq!(field(&info, "WorkshopTiming"), "0");
    assert_eq!(field(&info, "uniqueid"), server.pairing.host.id);
    assert!(!get(&server, &a, "/applist?pane=1").contains("Second pane"));
    assert_raw_denial(
        &server,
        &get(&server, &a, ITEM),
        ReasonCode::AuthorizationDenied,
    );
    save(
        &server,
        &a,
        json!({"panes":true,"feedback":true,"profiles":true}),
    );
    assert_eq!(
        field(&get(&server, &a, "/serverinfo"), "WorkshopTiming"),
        "1"
    );
    assert!(!get(&server, &a, "/applist").contains("Second pane"));
    assert!(get(&server, &a, "/applist?pane=1").contains("Second pane"));
    assert!(!get(&server, &b, "/applist?pane=1").contains("Second pane"));
    let prepare = exchange(
        &server,
        &a,
        "PUT /workshop/v1/profiles/pane HTTP/1.1\r\nContent-Length: 4\r\n\r\ntrue",
    );
    assert!(prepare.ends_with("\r\n\r\ntrue"));
    assert!(get(&server, &a, "/applist").contains("Second pane"));
    assert!(!get(&server, &b, "/applist").contains("Second pane"));
    let write = |body: &str| {
        exchange(
            &server,
            &a,
            &format!(
                "PUT {ITEM} HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        )
    };
    assert!(write("wrong").starts_with("HTTP/1.1 400"));
    assert!(write("true").ends_with("\r\n\r\ntrue"));
    let read = get(&server, &a, ITEM);
    assert!(
        read.contains("Content-Type: application/json\r\n"),
        "{read}"
    );
    assert!(read.contains("ETag: \"enabled-1\""), "{read}");
    assert_eq!(
        serde_json::from_str::<Value>(read.split_once("\r\n\r\n").unwrap().1).unwrap(),
        json!({"profile":"steam:52","enabled":true})
    );
    let cached = exchange(
        &server,
        &a,
        &format!("GET {ITEM} HTTP/1.1\r\nIf-None-Match: \"enabled-1\"\r\n\r\n"),
    );
    assert!(cached.starts_with("HTTP/1.1 304") && cached.ends_with("\r\n\r\n"));
    save(&server, &b, json!({"profiles":true}));
    assert!(get(&server, &b, ITEM).contains("\"enabled\":false"));
    let deleted = exchange(&server, &a, &format!("DELETE {ITEM} HTTP/1.1\r\n\r\n"));
    assert!(deleted.starts_with("HTTP/1.1 204") && deleted.ends_with("\r\n\r\n"));
    assert!(get(&server, &a, ITEM).contains("\"enabled\":false"));
    save(&server, &a, json!({"panes":true}));
    assert!(!get(&server, &a, "/applist").contains("Second pane"));
    assert_raw_denial(&server, &write("true"), ReasonCode::AuthorizationDenied);
    // The non-default protocol's alternate identifier must not fall back
    // to Desktop. Check conflicting aliases and a stale target separately.
    for suffix in [
        format!("&pane=1&appKey={}", workshop::DESK_UUID),
        format!(
            "&appuuid={}&appKey=ed36977a-a15f-4470-bc14-4c30a7503502",
            workshop::DESK_UUID
        ),
        "&appKey=ed36977a-a15f-4470-bc14-4c30a7503502".to_owned(),
    ] {
        let result = get(&server, &a, &format!("{START}{suffix}"));
        assert!(!result.contains("<gamesession>1</gamesession>"), "{result}");
    }
    check_library(&server, &a, &b);
    check_objects(&server, &a, &b);
    save(&server, &a, json!({"panes":true, "adjust":true}));
    let start = START.replace("appid=1", &format!("appid={}", workshop::DESK));
    let result = get(
        &server,
        &a,
        &format!("{start}&appKey={}&pane=1&deskMode=0", workshop::DESK_UUID),
    );
    assert_eq!(field(&result, "gamesession"), "1", "{result}");
    #[cfg(moonlight_host)]
    check_receipts(&server, &a, &b);
}

const STREAMS: &str = "/workshop/v1/streams";

fn stream_report(server: &Service, device: &Device) -> Value {
    let reply = get(server, device, STREAMS);
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    serde_json::from_str(reply.split_once("\r\n\r\n").unwrap().1).unwrap()
}

fn empty_report() -> Value {
    json!({"active":0, "streams":{}})
}

fn prepared_video(rate: u32, hdr: bool) -> api::LiveVideo {
    api::LiveVideo {
        hdr,
        format: api::StreamFormat {
            mode: api::DisplayMode {
                width: 1280,
                height: 720,
                refresh_millihz: 60_000,
            },
            encoding_millihz: rate,
            codec: vibeshine_sdk::encoder::Codec::Hevc,
            bit_depth: vibeshine_sdk::encoder::BitDepth::Ten,
            chroma: vibeshine_sdk::encoder::Chroma::Yuv420,
        },
    }
}

#[cfg(moonlight_host)]
fn check_receipts(server: &Service, client: &Device, other: &Device) {
    let sessions = server.server.handler.sessions.as_ref().unwrap();
    assert_raw_denial(
        server,
        &get(server, client, STREAMS),
        ReasonCode::AuthorizationDenied,
    );
    save(
        server,
        client,
        json!({"panes":true, "adjust":true, "inspect_play":true}),
    );
    save(server, other, json!({"inspect_play":true}));
    // Pending launches and a different certificate both have an empty list.
    assert_eq!(stream_report(server, client), empty_report());
    let connected = sessions.connect_fixture();
    let session = connected.session();
    let video = prepared_video(59_940, false);
    session.video.set(video).unwrap();
    session.tuning.initialize(8_000_000, Some(10));
    let status = get(server, client, "/workshop/v1/live");
    let status: Value = serde_json::from_str(status.split_once("\r\n\r\n").unwrap().1).unwrap();
    let play = status["play"].as_str().unwrap();
    assert!(status.get("streams").is_none());
    assert_eq!(
        stream_report(server, client),
        json!({"active":1,"streams":{(play):video}})
    );
    assert_eq!(stream_report(server, other), empty_report());
    let change = |key: &str| {
        exchange(
            server,
            client,
            &format!(
                "PATCH /workshop/v1/live/bitrate?ifPlay={key} HTTP/1.1\r\nContent-Length: 7\r\n\r\n2000000"
            ),
        )
    };
    let stale = change("old");
    assert!(
        stale.starts_with("HTTP/1.1 409") && stale.contains("play_changed"),
        "{stale}"
    );
    assert!(session.tuning.take().is_none());

    let unchanged = exchange(
        server,
        client,
        &format!(
            "PATCH /workshop/v1/live/fec?ifPlay={play} HTTP/1.1\r\nContent-Length: 2\r\n\r\n10"
        ),
    );
    assert!(
        unchanged.starts_with("HTTP/1.1 200") && unchanged.ends_with(r#"{"changed":false}"#),
        "{unchanged}"
    );
    assert!(session.tuning.take().is_none());

    // Observe the actual peer status on both sides of an adapter receipt.
    let timed_out = change(play);
    assert!(timed_out.starts_with("HTTP/1.1 503") && !timed_out.contains("applied"));
    let late = session.tuning.take().unwrap();
    assert!(std::time::Instant::now() >= late.deadline);
    // A late acknowledgement may update the displayed setting. It may
    // never settle a subsequent request, even one for the same value.
    session
        .tuning
        .complete(late, Some(api::Adjustment::Bitrate(2_000_000)));
    let confirm = |actual, invalidate| {
        thread::scope(|scope| {
            scope.spawn(|| {
                let until = std::time::Instant::now() + Duration::from_secs(3);
                let request = loop {
                    if let Some(request) = session.tuning.take() {
                        break request;
                    }
                    assert!(
                        std::time::Instant::now() < until,
                        "Missing adjustment request"
                    );
                    thread::sleep(Duration::from_millis(1));
                };
                assert_eq!(request.adjustment, api::Adjustment::Bitrate(2_000_000));
                if invalidate {
                    session.update(session.grants());
                }
                session
                    .tuning
                    .complete(request, Some(api::Adjustment::Bitrate(actual)));
            });
            change(play)
        })
    };
    let clamped = confirm(1_999_000, false);
    assert!(
        clamped.starts_with("HTTP/1.1 503") && !clamped.contains("applied"),
        "{clamped}"
    );
    thread::sleep(Duration::from_millis(255));
    let revoked = confirm(2_000_000, true);
    assert!(
        revoked.starts_with("HTTP/1.1 503") && !revoked.contains("applied"),
        "{revoked}"
    );
    thread::sleep(Duration::from_millis(255));
    let applied = confirm(2_000_000, false);
    assert!(applied.starts_with("HTTP/1.1 200"), "{applied}");
    assert_eq!(
        serde_json::from_str::<Value>(applied.split_once("\r\n\r\n").unwrap().1).unwrap(),
        json!({"applied":api::Adjustment::Bitrate(2_000_000)})
    );
    thread::sleep(Duration::from_millis(255));
    let queued = exchange(
        server,
        client,
        &format!(
            "PATCH /workshop/v1/live/fec?ifPlay={play} HTTP/1.1\r\nContent-Length: 2\r\n\r\n25"
        ),
    );
    assert!(queued.starts_with("HTTP/1.1 202"), "{queued}");
    assert_eq!(
        serde_json::from_str::<Value>(queued.split_once("\r\n\r\n").unwrap().1).unwrap(),
        json!({"queued":api::Adjustment::Fec(25)})
    );
    let request = session.tuning.take().unwrap();
    assert_eq!(request.adjustment, api::Adjustment::Fec(25));
    session.tuning.complete(request, None);
    assert!(session.live());
    connected.pause();
    assert_eq!(stream_report(server, client), empty_report());
}

#[cfg(moonlight_host)]
#[test]
fn adjustment_rechecks_tuning_after_callback() {
    use crate::client::{routes::Connection, stream::Session};
    use std::sync::{OnceLock, Weak};

    struct Controller(Arc<OnceLock<Weak<Session>>>);
    impl Protocol for Controller {
        fn manifest(&self) -> api::Manifest {
            workshop::Workshop::default().manifest()
        }
        fn interpret(&self, r: &api::Request, log: &Logger, d: &mut Reply) -> api::Profile {
            workshop::Workshop::default().interpret(r, log, d)
        }
        fn action(&self, r: &api::ActionRequest, log: &Logger, d: &mut Reply) -> api::Action {
            let action = workshop::Workshop::default().action(r, log, d);
            if r.tuning.unwrap().last_change == api::ChangeStatus::Pending {
                // Deliver the prior media receipt after the proposal was
                // computed but before the host can reserve the slot again.
                let session = self.0.get().unwrap().upgrade().unwrap();
                let prior = session.tuning.take().unwrap();
                let applied = prior.adjustment;
                session.tuning.complete(prior, Some(applied));
            }
            action
        }
    }
    let db = Database::new();
    let active = Arc::new(OnceLock::new());
    let mut s = Service::minimal(&db, |p| {
        p.with_client_dialect("example.controller", Controller(active.clone()))
            .unwrap()
    });
    s.enable_streaming();
    let a = Device::new();
    s.pairing.host.trust(&a.cert, None).unwrap();
    save(&s, &a, json!({"adjust":true}));
    let start = get(&s, &a, &format!("{START}&workshop=1"));
    assert_eq!(field(&start, "gamesession"), "1", "{start}");
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let play = sessions.connect_fixture();
    let session = play.session();
    active.set(Arc::downgrade(&session)).unwrap();
    session.tuning.initialize(8_000_000, Some(10));
    let change = |query: &str, rate| {
        exchange(
            &s,
            &a,
            &format!(
                "PATCH /workshop/v1/live/bitrate{query} HTTP/1.1\r\nContent-Length: 7\r\n\r\n{rate}"
            ),
        )
    };
    assert!(change("", 2_000_000).starts_with("HTTP/1.1 202"));
    // Exercise both Adjust and AdjustAndRespond outside the submission
    // cooldown. The rejected proposal must leave the next slot available.
    let with_reply = format!("?ifPlay={}", session.handle());
    for (query, prior, next) in [
        ("", 2_000_000, 3_000_000),
        (with_reply.as_str(), 3_000_000, 4_000_000),
    ] {
        thread::sleep(Duration::from_millis(255));
        let stale = change(query, 8_000_000);
        assert!(
            stale.starts_with("HTTP/1.1 503") && !stale.contains("applied"),
            "{stale}"
        );
        assert!(session.live() && session.tuning.take().is_none());
        assert_eq!(session.tuning().unwrap().applied_bps, Some(prior));
        assert!(change("", next).starts_with("HTTP/1.1 202"));
    }
    let request = session.tuning.take().unwrap();
    assert_eq!(request.adjustment, api::Adjustment::Bitrate(4_000_000));
    session
        .tuning
        .complete(request, Some(api::Adjustment::Bitrate(4_000_000)));
    assert_eq!(session.tuning().unwrap().applied_bps, Some(4_000_000));
}

fn check_objects(s: &Service, a: &Device, b: &Device) {
    const GET: &str = "GET /workshop/v1/layout HTTP/1.1\r\n\r\n";
    let read = |d: &Device| exchange_bytes(s, d, GET);
    assert_raw_denial(
        s,
        std::str::from_utf8(&read(a)).unwrap(),
        ReasonCode::AuthorizationDenied,
    );
    for device in [a, b] {
        save(s, device, json!({"layout":true}));
    }
    let data: Vec<u8> = (0..api::MAX_BODY).map(|n| (n ^ (n >> 12)) as u8).collect();
    // SHA-256 test vectors calculated independently with Python hashlib.
    const DIGEST: &str = "caa904645e88bc0053869dafaed32ebe9bbe6ed3020ad00b4aaab0b22550ea8f";
    let mut request = format!(
        "PUT /workshop/v1/layout HTTP/1.1\r\nContent-Length: {}\r\nx-Workshop-SHA256: {DIGEST}\r\nX-Workshop-Origin: 42\r\n\r\n",
        data.len()
    )
    .into_bytes();
    request.extend_from_slice(&data);
    let check = |reply: Vec<u8>| {
        let Some(i) = reply.windows(4).position(|w| w == b"\r\n\r\n") else {
            panic!("no HTTP headers")
        };
        let head = std::str::from_utf8(&reply[..i]).unwrap();
        assert!(
            head.starts_with("HTTP/1.1 200") && head.contains("application/octet-stream"),
            "{head}"
        );
        assert!(head.contains(&format!("X-Workshop-SHA256: {DIGEST}")));
        assert_eq!(reply.len() - i - 4, data.len());
        assert!(reply[i + 4..] == data);
    };
    let uploaded = raw(s, a, &request);
    assert!(uploaded.starts_with(b"HTTP/1.1 200"));
    check(uploaded);
    check_range_reads(s, a, &data);
    // A malformed digest or ambiguous number must fail before a write.
    for headers in [
        "X-Workshop-Origin: 5",
        "X-Workshop-Origin: 12\r\nX-Workshop-SHA256: bad",
        "X-Workshop-Origin: 5\r\nX-Workshop-SHA256: 0000000000000000000000000000000000000000000000000000000000000000",
        "X-Workshop-Origin: 5\r\nx-workshop-origin: 6\r\nX-Workshop-SHA256: ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    ] {
        assert!(
            exchange_bytes(
                s,
                a,
                &format!(
                    "PUT /workshop/v1/layout HTTP/1.1\r\nContent-Length: 3\r\n{headers}\r\n\r\nabc"
                )
            )
            .starts_with(b"HTTP/1.1 400")
        );
    }
    let part = |id: &str| {
        exchange_bytes(
            s,
            a,
            &format!(
                "GET /workshop/v1/layout/part?from=413&length=11734 HTTP/1.1\r\nX-WORKSHOP-ORIGIN: {id}\r\nX-Other-Value: 89\r\n\r\n"
            ),
        )
    };
    for invalid in ["-1", "+1", "18446744073709551616", "3a"] {
        assert!(part(invalid).starts_with(b"HTTP/1.1 400"));
    }
    let reply = part("18446744073709551615");
    let split = reply.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = std::str::from_utf8(&reply[..split]).unwrap();
    assert!(head.contains("X-Workshop-Origin: 18446744073709551615")&&head.contains("X-Workshop-Offset: 413")&&head.contains("X-Workshop-SHA256: 5822c0b54c26a8b79c3f0f02f025f1817347fdeacd17069df1c7f0d131ae5947")&&!head.contains("X-Other-Value"),"{head}");
    assert!(reply[split + 4..] == data[413..413 + 11734]);
    assert!(read(b).starts_with(b"HTTP/1.1 204"));
    save(s, a, json!({"layout":false}));
    assert_raw_denial(
        s,
        std::str::from_utf8(&read(a)).unwrap(),
        ReasonCode::AuthorizationDenied,
    );
    save(s, a, json!({"layout":true}));
    check(read(a));
}

fn check_range_reads(s: &Service, client: &Device, data: &[u8]) {
    let read = |value: &str| {
        let response = exchange_bytes(
            s,
            client,
            &format!("GET /workshop/v1/layout HTTP/1.1\r\nrAnGe: {value}\r\n\r\n"),
        );
        let i = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (
            String::from_utf8(response[..i].to_vec()).unwrap(),
            response[i + 4..].to_vec(),
        )
    };
    // The peer asks for up to 4 MiB and advances by actual bytes received.
    // The independent provider limits each response to a smaller window.
    let mut assembled = Vec::new();
    while assembled.len() < data.len() {
        let first = assembled.len();
        let (head, body) = read(&format!("bytes={first}-4194303"));
        assert!(head.starts_with("HTTP/1.1 206 Partial Content"), "{head}");
        assert!(head.contains("Accept-Ranges: bytes"));
        assert_eq!(body.len(), 256 * 1024);
        let end = first + body.len();
        assert!(head.contains(&format!(
            "Content-Range: bytes {first}-{}/{}",
            end - 1,
            data.len()
        )));
        assert!(head.contains(&format!("Content-Length: {}", body.len())));
        let digest = HEXLOWER.encode(&crate::identity::hash(&[&data[first..end]]));
        assert!(head.contains(&format!("X-Workshop-SHA256: {digest}")));
        assembled.extend_from_slice(&body);
    }
    assert_eq!(assembled.len(), data.len());
    assert!(assembled == data);
    for invalid in [
        "bytes=1-0",
        "bytes=+2-4",
        "bytes=-",
        "bytes=0-1,3-5",
        "bytes=18446744073709551616-",
        "bytes=1-2\r\nRange: bytes=2-3",
    ] {
        assert!(read(invalid).0.starts_with("HTTP/1.1 400"), "{invalid}");
    }
    for miss in ["bytes=-0", "bytes=1048576-"] {
        let (head, body) = read(miss);
        assert!(
            head.starts_with("HTTP/1.1 416 Range Not Satisfiable"),
            "{head}"
        );
        assert!(head.contains("Content-Range: bytes */1048576"));
        assert!(!head.contains("X-Workshop-SHA256"));
        assert_eq!(body, br#"{"error":"outside_layout"}"#);
    }
    for tail in [
        "BYTES=-7",
        "bytes=1048569-",
        "bytes=1048569-18446744073709551615",
    ] {
        let (head, body) = read(tail);
        assert!(
            head.contains("Content-Range: bytes 1048569-1048575/1048576"),
            "{head}"
        );
        assert_eq!(body, &data[data.len() - 7..]);
    }
}

pub(super) struct Declaration(pub(super) api::Manifest);
impl api::Protocol for Declaration {
    fn manifest(&self) -> api::Manifest {
        self.0.clone()
    }
}

#[test]
fn selectors_and_route_ownership_are_validated_before_admission() {
    let try_install = |manifest| {
        let db = Database::new();
        let pairing = Pairing::open_with_protected(&db.0, &db.1, |_| {}).unwrap();
        pairing
            .with_client_dialect("example.workshop", Declaration(manifest))
            .is_ok()
    };
    let declared = || workshop::Workshop::default().manifest();
    assert!(try_install(declared()));
    // Isolate this grant from every other protocol-only feature.
    let mut m = declared();
    m.device.rules.retain(|r| r.operation == "workshop.streams");
    m.routes
        .retain(|r| matches!(r.target, api::Target::LiveStreams));
    let read = api::Manifest {
        device: m.device,
        routes: m.routes,
        ..Default::default()
    };
    let db = Database::new();
    let pairing = || Pairing::open_with_protected(&db.0, &db.1, |_| {}).unwrap();
    assert!(
        pairing()
            .with_client_protocol("example.reader", Declaration(read.clone()))
            .is_ok()
    );
    assert!(
        pairing()
            .with_client_extension("example.reader", Declaration(read))
            .is_err()
    );
    for (source, scope) in [
        (api::Source::Post(STREAMS.into()), api::Scope::Paired),
        (api::Source::Get(STREAMS.into()), api::Scope::Connected),
    ] {
        let mut m = declared();
        let route = m
            .routes
            .iter_mut()
            .find(|r| matches!(r.target, api::Target::LiveStreams))
            .unwrap();
        route.source = source;
        route.scope = scope;
        assert!(!try_install(m));
    }
    let mut m = declared();
    m.device.rules.retain(|r| r.operation != "workshop.streams");
    assert!(!try_install(m));
    let mut m = declared();
    m.routes[0].target = api::Target::Datagrams;
    assert!(!try_install(m));
    let mut m = declared();
    m.device
        .rules
        .retain(|rule| rule.operation != "workshop.frame");
    assert!(!try_install(m));
    for (scope, size, target) in [
        (api::Scope::Paired, 0, api::Target::Handler),
        (api::Scope::Connected, 1, api::Target::Handler),
        (
            api::Scope::Connected,
            0,
            api::Target::Adjust(api::AdjustmentKind::Bitrate),
        ),
    ] {
        let mut m = declared();
        let r = m
            .routes
            .iter_mut()
            .find(|r| r.source == api::Source::FrameSent)
            .unwrap();
        r.scope = scope;
        r.max_body = size;
        r.target = target;
        assert!(!try_install(m));
    }
    for limit in [0, api::MAX_BODY + 1] {
        let mut m = declared();
        m.routes[0].target = api::Target::Object {
            max_reply: limit,
            headers: None,
        };
        assert!(!try_install(m));
    }
    let mut m = declared();
    let mut illegal = declared();
    let upload = illegal
        .routes
        .iter_mut()
        .find(|r| r.operation == "layout.write")
        .unwrap();
    let api::Target::Object {
        headers: Some(h), ..
    } = &mut upload.target
    else {
        unreachable!()
    };
    h.byte_ranges = true;
    assert!(!try_install(illegal));
    m.device.rules.retain(|r| r.operation != "layout.write");
    assert!(!try_install(m));
    for path in [
        "/serverinfo",
        "/launch",
        "/{id}",
        "/a/{b}/{b}",
        "/workshop/v1/profiles/default",
    ] {
        let mut m = declared();
        let mut conflicting = m.routes[0].clone();
        conflicting.source = api::Source::Get(path.into());
        m.routes.push(conflicting);
        assert!(!try_install(m), "{path}");
    }
    let mut m = declared();
    m.announcements.push(("PairStatus".into(), "1".into()));
    assert!(!try_install(m));
    let mut m = declared();
    m.selectors[0].field = "uuid".into();
    m.query.push("uuid".into());
    assert!(!try_install(m.clone()));
    m.selectors[0].field = "rikey".into();
    assert!(!try_install(m));
    let mut m = declared();
    m.routes[3].source = api::Source::Negotiated {
        kind: 0x0206,
        channel: "keyboard".into(),
        exact_size: None,
    };
    assert!(!try_install(m));
}

#[test]
fn picture_observation_is_read_only_and_recovers_after_invalid_outcomes() {
    use crate::client::{routes::Request, stream::Session};
    struct Observer(Arc<AtomicUsize>);
    impl Protocol for Observer {
        fn manifest(&self) -> api::Manifest {
            let mut m = workshop::Workshop::default().manifest();
            m.routes
                .retain(|r| matches!(r.source, api::Source::FrameSent));
            m.routes[0].target = api::Target::Handler;
            m.device
                .rules
                .retain(|rule| rule.operation == "workshop.frame");
            m.remember_on.clear();
            m
        }
        fn interpret(&self, _: &api::Request, _: &Logger, d: &mut Reply) -> api::Profile {
            d.fulfill(api::Profile {
                active: true,
                ..Default::default()
            })
        }
        fn action(&self, r: &api::ActionRequest, _: &Logger, d: &mut Reply) -> api::Action {
            assert!(r.body.is_empty() && r.frame.is_some() && r.connection.is_some());
            assert!(r.datagrams.is_empty() && r.received_ns.is_none());
            match self.0.fetch_add(1, Ordering::Relaxed) {
                0 => api::Action::Idle, // missing outcome
                1 => d.fulfill(api::Action::Reply("unexpected effect".into())),
                _ => d.fulfill(api::Action::Idle),
            }
        }
    }
    let db = Database::new();
    let seen = Arc::new(AtomicUsize::new(0));
    let s = Service::minimal(&db, |p| {
        p.with_client_dialect("example.observer", Observer(seen.clone()))
            .unwrap()
    });
    let device = Device::new();
    let cert = &device.cert;
    let p = &s.pairing;
    p.host.trust(cert, None).unwrap();
    let open = || {
        let client = p
            .request_client(Some(cert), "/launch", |k| (k == "workshop").then_some("1"))
            .unwrap();
        let session = Session::new(client, Arc::new(AtomicBool::new(false)));
        session.connected.store(true, Ordering::Release);
        session
    };
    assert!(open().frame_epoch().is_none());
    save(&s, &device, json!({"metrics":true}));
    let session = open();
    let frame = api::FrameSent {
        index: u32::MAX,
        rtp_timestamp: 0,
        first_sequence: u16::MAX,
        last_sequence: 0,
    };
    let observe = || {
        p.action(Request {
            context: &crate::client::hooks::RequestContext::new(),
            cert,
            source: api::Source::FrameSent,
            metadata: Default::default(),
            body: &[],
            fields: Default::default(),
            queued: Some(crate::client::routes::Queued::Frame {
                epoch: session.frame_epoch().unwrap(),
                frame,
            }),
            session: Some(&session),
        })
    };
    assert!(observe().is_err());
    assert!(observe().is_err());
    assert!(observe().is_ok_and(|(response, _)| response.body.is_empty()));
    assert_eq!(seen.load(Ordering::Relaxed), 3);
    assert!(session.live());
    session.connected.store(false, Ordering::Release);
    assert!(session.frame_epoch().is_none());
}

#[test]
fn only_an_on_time_negotiated_timer_can_propose_its_declared_change() {
    use crate::client::{
        channels::Channels,
        routes::{Queued, Request},
        stream::Session,
    };
    use api::{Action, Adjustment};
    use std::time::Instant;
    struct Timer(Arc<AtomicUsize>);
    impl Protocol for Timer {
        fn manifest(&self) -> api::Manifest {
            let mut m = workshop::Workshop::default().manifest();
            m.routes
                .retain(|r| matches!(r.operation.as_str(), "workshop.protect" | "workshop.fec"));
            m.device
                .rules
                .retain(|r| matches!(r.operation.as_str(), "workshop.protect" | "workshop.fec"));
            m.remember_on.clear();
            m
        }
        fn interpret(&self, _: &api::Request, _: &Logger, d: &mut Reply) -> api::Profile {
            d.fulfill(api::Profile {
                active: true,
                ..Default::default()
            })
        }
        fn action(&self, r: &api::ActionRequest, _: &Logger, d: &mut Reply) -> Action {
            let adjust = Adjustment::Fec(25);
            let index = self.0.fetch_add(1, Ordering::Relaxed);
            assert!(r.datagrams.is_empty() && r.frame.is_none() && r.received_ns.is_none());
            if !r.control {
                return d.fulfill(Action::AdjustAndRespond {
                    adjustment: adjust,
                    response: api::Response::new(api::Content::Json, b"{".to_vec()),
                });
            }
            match index {
                1 => Action::Adjust(adjust), // no outcome
                2 => d.fulfill(Action::Adjust(Adjustment::Bitrate(1_000_000))),
                3 => d.fulfill(Action::AdjustAndRespond {
                    adjustment: adjust,
                    response: api::Response::text("ok"),
                }),
                4 => {
                    thread::sleep(Duration::from_millis(275));
                    d.fulfill(Action::Adjust(adjust))
                }
                _ => d.fulfill(Action::Adjust(adjust)),
            }
        }
    }
    let db = Database::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let s = Service::minimal(&db, |p| {
        p.with_client_dialect("example.timer", Timer(calls.clone()))
            .unwrap()
    });
    let p = &s.pairing;
    let device = Device::new();
    let cert = &device.cert;
    p.host.trust(cert, None).unwrap();
    save(&s, &device, json!({"adjust":true, "protection":true}));
    let client = p
        .request_client(Some(cert), "/launch", |k| (k == "workshop").then_some("1"))
        .unwrap();
    let mut session = Session::new(client, Arc::new(AtomicBool::new(false)));
    let channel = api::Channel {
        name: workshop::CHANNEL.into(),
        require: vec![api::Agreement::Exact(api::Attribute {
            key: "x-workshop.report".into(),
            value: "1".into(),
        })],
        ..Default::default()
    };
    let mut invalid = channel.clone();
    invalid.outputs.push(api::Output {
        operation: "workshop.protect".into(),
        kind: 0x3011,
        max_body: 4,
        delivery: api::ControlDelivery::Unsequenced,
    });
    assert!(Channels::compile(&session.client.profile, vec![invalid]).is_none());
    session.channels = Arc::new(Channels::compile(&session.client.profile, vec![channel]).unwrap());
    session.connected.store(true, Ordering::Release);
    session.tuning.initialize(8_000_000, Some(10));
    let invoke = |source, queued| {
        p.action(Request {
            context: &crate::client::hooks::RequestContext::new(),
            cert,
            source,
            metadata: Default::default(),
            body: &[],
            fields: Default::default(),
            queued,
            session: Some(&session),
        })
    };
    let tick = |ms| {
        invoke(
            api::Source::Interval {
                channel: workshop::CHANNEL.into(),
                milliseconds: 500,
            },
            Some(Queued::Interval {
                epoch: session.channels.epoch(),
                deadline: Instant::now() + Duration::from_millis(ms),
            }),
        )
    };
    assert!(tick(500).is_err());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    session.channels.accept(
        &[("x-workshop.report", Some("1"))].into(),
        false,
        &Logger::stderr("timer-test"),
    );
    assert!(invoke(api::Source::Patch("/workshop/v1/live/fec".into()), None).is_err());
    assert!(
        session.tuning.take().is_none(),
        "An invalid reply must not submit a change"
    );
    for ms in [500, 500, 500, 250] {
        assert!(tick(ms).is_err());
        assert!(session.tuning.take().is_none());
    }
    assert!(tick(500).is_ok());
    assert_eq!(
        session.tuning.take().unwrap().adjustment,
        Adjustment::Fec(25)
    );
    assert_eq!(calls.load(Ordering::Relaxed), 6);
    assert!(session.live());
}

const GAMES: &str = "/workshop/v1/games";

fn check_library(s: &Service, a: &Device, b: &Device) {
    let key = format!("library/covers/{}", "e".repeat(64));
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(17, 11)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    s.pairing.host.records.put(&key, &png.into_inner()).unwrap();
    let uuid = |n: u32| format!("0000361a-efe1-4de8-96fb-{n:012x}");
    let store = crate::catalog_store::CatalogStore::new(s.pairing.host.database.clone());
    store.update(None, |_| {
        let mut games: Vec<_> = (0..25).map(|i|json!({"uuid":uuid(i),"name":format!("Library {i}"),"cmd":"host-only","image-path":key})).collect();
        games.push(json!({"uuid":uuid(26),"name":"Excluded","cmd":"host-only","elevated":true}));
        games.push(json!({"uuid":uuid(27),"name":"Private profile","remote-monitor-profile":true}));
        Ok(games)
    }).unwrap();
    let id = crate::catalog_store::moonlight_app_id(&uuid(0));
    let cover = format!("{GAMES}/{id}/cover");
    for path in [GAMES, &cover] {
        assert_raw_denial(s, &get(s, b, path), ReasonCode::AuthorizationDenied);
    }
    save(s, a, json!({"library":true}));
    let read = |from| {
        let reply = get(s, a, &format!("{GAMES}?from={from}"));
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        assert!(!reply.contains("host-only") && !reply.contains("covers/"));
        serde_json::from_str::<api::LibraryPage>(reply.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    let first = read(0);
    assert_eq!(first.total, 25);
    assert_eq!(first.entries.len(), 24);
    assert_eq!(first.entries[0].id, id);
    assert_eq!(read(24).entries[0].name, "Library 24");
    assert!(read(25).entries.is_empty());
    assert!(get(s, a, &format!("{GAMES}?from=-1")).starts_with("HTTP/1.1 400"));
    let reply = exchange_bytes(s, a, &format!("GET {cover} HTTP/1.1\r\n\r\n"));
    let split = reply.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    assert!(String::from_utf8_lossy(&reply[..split]).contains("image/png"));
    let image = image::load_from_memory(&reply[split + 4..]).unwrap();
    assert_eq!((image.width(), image.height()), (17, 11));
    assert!(get(s, a, &format!("{GAMES}/1/cover")).starts_with("HTTP/1.1 404"));
    save(s, a, json!({"library":true, "perm":0}));
    for path in [GAMES, &cover] {
        assert_raw_denial(s, &get(s, a, path), ReasonCode::AuthorizationDenied);
    }
    save(s, a, json!({"library":true}));
    assert_eq!(read(24).total, 25);
}

#[test]
fn a_catalog_guard_also_protects_protocol_pages_and_covers() {
    let db = Database::new();
    let mut s = Service::configure(&db, |p| {
        let mut checks = api::Manifest::default();
        for operation in [api::operations::CATALOG, api::operations::ASSET] {
            checks.guards.push(api::hooks::Guard {
                stage: Stage::BeforeCatalog,
                operation: Some(operation.into()),
                app_id: None,
                require: api::hooks::Requirement::Connected,
            });
        }
        checks.guards.push(api::hooks::Guard {
            stage: Stage::BeforeDiscovery,
            operation: Some(api::operations::DISCOVER.into()),
            app_id: None,
            require: api::hooks::Requirement::Connected,
        });
        p.with_client_dialect("example.workshop", workshop::Workshop::default())
            .unwrap()
            .with_client_extension("example.guard", Declaration(checks))
            .unwrap()
    });
    s.enable_streaming();
    let a = Device::new();
    s.pairing.host.trust(&a.cert, None).unwrap();
    save(
        &s,
        &a,
        json!({"library":true,"profiles":true,"inspect_play":true}),
    );
    for path in [GAMES, "/workshop/v1/games/10/cover", STREAMS] {
        assert_raw_denial(&s, &get(&s, &a, path), ReasonCode::AuthorizationDenied);
    }
    assert!(get(&s, &a, "/workshop/v1/profiles/demo").starts_with("HTTP/1.1 200"));
}

#[cfg(moonlight_host)]
#[test]
fn live_streams_reconcile_concurrent_channels_and_exclude_other_callers() {
    use crate::client::routes::{Connection, Queued, Request, SessionView};
    use vibeshine_remote_sessions::Control;

    let db = Database::new();
    let mut s = Service::configure(&db, install_workshop);
    s.enable_streaming();
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let (a, b) = (Device::new(), Device::new());
    for device in [&a, &b] {
        s.pairing.host.trust(&device.cert, None).unwrap();
        save(&s, device, json!({"inspect_play":true}));
    }

    save(
        &s,
        &a,
        json!({"inspect_play":true,"feedback":true,"protection":true,"adjust":true}),
    );
    let launch = |device: &Device, _desktop: bool| {
        let url = START.replace("appid=1", &format!("appid={}", Control::Monitor.id()));
        let reply = get(&s, device, &format!("{url}&workshop=1"));
        #[cfg(target_os = "macos")]
        let reply = {
            // A remote monitor must never silently substitute the real screen.
            assert!(reply.contains("STREAM_TARGET_UNAVAILABLE"), "{reply}");
            let url = if _desktop {
                START.to_owned()
            } else {
                START.replace("appid=1", &format!("appid={}", Control::Input.id()))
            };
            get(&s, device, &format!("{url}&workshop=1"))
        };
        assert_eq!(field(&reply, "gamesession"), "1", "{reply}");
        sessions.connect_fixture()
    };
    let first = launch(&a, true);
    let one = first.session();
    // Missing format information cannot be mistaken for an empty snapshot.
    assert!(get(&s, &a, STREAMS).starts_with("HTTP/1.1 503"));
    let video = prepared_video(60_000, false);
    one.video.set(video).unwrap();
    let second = launch(&a, false);
    let two = second.session();
    let other = launch(&b, false);
    let third = other.session();
    // Identical 10-bit formats can have different effective HDR choices.
    let hdr = api::LiveVideo { hdr: true, ..video };
    two.video.set(hdr).unwrap();
    third.video.set(video).unwrap();
    let both = json!({"active":2,"streams":{(one.handle()):video, (two.handle()):hdr}});
    assert_eq!(stream_report(&s, &a), both);
    assert_eq!(
        sessions.live_streams(&a.cert, "different.provider"),
        Some(Default::default())
    );
    assert_eq!(
        stream_report(&s, &b),
        json!({"active":1,"streams":{(third.handle()):video}})
    );

    // Reading the second PLAY never retargets an ordinary HTTP write.
    // A separately negotiated timer already runs on each exact PLAY.
    let (selected, other_play) = if sessions.connected(&a.cert).unwrap().handle() == one.handle() {
        (&one, &two)
    } else {
        (&two, &one)
    };
    let wrong = exchange(
        &s,
        &a,
        &format!(
            "PATCH /workshop/v1/live/fec?ifPlay={} HTTP/1.1\r\nContent-Length: 2\r\n\r\n25",
            other_play.handle()
        ),
    );
    assert!(
        wrong.starts_with("HTTP/1.1 409") && wrong.contains("play_changed"),
        "{wrong}"
    );
    // The Mac's second stream is native Remote Input. It may be inspected
    // but has no negotiated workshop timer. Test the grant on the desktop.
    let (unchanged, adjusted) = if cfg!(target_os = "macos") {
        (&two, &one)
    } else {
        (selected, other_play)
    };
    for (play, repair) in [(unchanged, 30), (adjusted, 10)] {
        assert!(play.tuning.take().is_none());
        play.tuning.initialize(8_000_000, Some(repair));
        play.channels.accept(
            &[("x-workshop.report", Some("1"))].into(),
            false,
            &Logger::stderr("interval"),
        );
        let result = s.pairing.action(Request {
            context: &crate::client::hooks::RequestContext::new(),
            cert: &a.cert,
            source: api::Source::Interval {
                channel: workshop::CHANNEL.into(),
                milliseconds: 500,
            },
            metadata: Default::default(),
            body: &[],
            fields: Default::default(),
            queued: Some(Queued::Interval {
                epoch: play.channels.epoch(),
                deadline: std::time::Instant::now() + Duration::from_secs(1),
            }),
            session: Some(play.as_ref()),
        });
        if cfg!(target_os = "macos") && play.handle() == two.handle() {
            assert!(matches!(
                result,
                Err(crate::client::routes::ActionError::Disabled)
            ));
        } else {
            result.unwrap_or_else(|_| panic!("granted per-PLAY timer failed"));
        }
    }
    assert!(unchanged.tuning.take().is_none());
    assert_eq!(
        adjusted.tuning.take().unwrap().adjustment,
        api::Adjustment::Fec(20)
    );
    assert!(third.tuning.take().is_none());

    save(&s, &a, json!({}));
    assert_raw_denial(&s, &get(&s, &a, STREAMS), ReasonCode::AuthorizationDenied);
    assert!(one.live() && two.live() && third.live());
    save(&s, &a, json!({"inspect_play":true}));
    assert_eq!(stream_report(&s, &a), both);

    first.pause();
    assert_eq!(
        stream_report(&s, &a),
        json!({"active":1,"streams":{(two.handle()):hdr}})
    );
    let replacement = launch(&a, true);
    let next = replacement.session();
    next.video.set(video).unwrap();
    assert_ne!(next.handle(), one.handle());
    assert_eq!(
        stream_report(&s, &a),
        json!({"active":2,"streams":{(next.handle()):video, (two.handle()):hdr}})
    );
    second.pause();
    replacement.pause();
    assert_eq!(stream_report(&s, &a), empty_report());
    assert!(third.live());
}

#[cfg(moonlight_host)]
#[test]
fn live_streams_recheck_permissions_and_membership_after_callback() {
    // Pause a reader after intake. No host session lock may be held here.
    struct Read {
        entered: mpsc::Sender<()>,
        resume: Mutex<mpsc::Receiver<Option<api::Action>>>,
    }
    impl Protocol for Read {
        fn manifest(&self) -> api::Manifest {
            let mut m = workshop::Workshop::default().manifest();
            for (op, field) in [
                (api::operations::VIEW, "panes"),
                (api::operations::DISCOVER, "profiles"),
            ] {
                m.device.rules.push(api::Rule {
                    operation: op.into(),
                    field: field.into(),
                    require: api::Check::Equals(true.into()),
                });
            }
            m
        }
        fn interpret(&self, _: &api::Request, _: &Logger, d: &mut Reply) -> api::Profile {
            d.fulfill(api::Profile {
                active: true,
                ..Default::default()
            })
        }
        fn action(&self, r: &api::ActionRequest, _: &Logger, d: &mut Reply) -> api::Action {
            assert!(r.connection.is_none() && r.tuning.is_none() && r.channels.is_empty());
            if r.streams.is_empty() {
                return d.fulfill(api::Action::Reply("visible=0".into()));
            }
            self.entered.send(()).unwrap();
            match self
                .resume
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
            {
                Some(action) => d.fulfill(action),
                None => api::Action::Unavailable, // deliberate missing outcome
            }
        }
    }
    let db = Database::new();
    let (enter, entered) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    let mut s = Service::minimal(&db, |p| {
        p.with_client_dialect(
            "example.read",
            Read {
                entered: enter,
                resume: Mutex::new(wait),
            },
        )
        .unwrap()
    });
    s.enable_streaming();
    let a = Device::new();
    s.pairing.host.trust(&a.cert, None).unwrap();
    let read = || https(&s.server, &s.pairing.host.cert, Some(&a), STREAMS);
    for flag in ["panes", "profiles"] {
        save(&s, &a, json!({"inspect_play":true, (flag):true}));
        assert_raw_denial(&s, &read(), ReasonCode::AuthorizationDenied);
    }
    let grant = || {
        save(
            &s,
            &a,
            json!({"inspect_play":true, "profiles":true, "panes":true}),
        )
    };
    grant();
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let start = get(&s, &a, &format!("{START}&workshop=1"));
    assert_eq!(field(&start, "gamesession"), "1", "{start}");
    let play = sessions.connect_fixture();
    let session = play.session();
    session.video.set(prepared_video(60_000, false)).unwrap();
    session.tuning.initialize(8_000_000, Some(10));
    thread::scope(|scope| {
        let response = || Some(api::Action::Reply("visible=1".into()));
        for invalid in [None, Some(api::Action::Adjust(api::Adjustment::Fec(25)))] {
            let attempt = scope.spawn(read);
            entered.recv_timeout(Duration::from_secs(3)).unwrap();
            resume.send(invalid).unwrap();
            let reply = attempt.join().unwrap();
            assert!(
                reply.starts_with("HTTP/1.1 500") && !reply.contains("visible="),
                "{reply}"
            );
            assert!(session.live() && session.tuning.take().is_none());
        }
        let healthy = scope.spawn(read);
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        resume.send(response()).unwrap();
        assert!(healthy.join().unwrap().ends_with("visible=1"));

        let revoked = scope.spawn(read);
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        save(&s, &a, json!({"panes":true, "profiles":true}));
        resume.send(response()).unwrap();
        let reply = revoked.join().unwrap();
        assert_raw_denial(&s, &reply, ReasonCode::AuthorizationDenied);
        assert!(!reply.contains("visible="));
        grant();
        assert!(session.live());
        let changed = scope.spawn(read);
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        play.pause();
        resume.send(response()).unwrap();
        let reply = changed.join().unwrap();
        assert!(
            reply.starts_with("HTTP/1.1 503") && !reply.contains("visible="),
            "{reply}"
        );
    });
    assert!(read().ends_with("visible=0"));
}
