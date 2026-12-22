//! Install a third-party primary with no other client implementation present.
use super::*;

pub(crate) struct Peers {
    first: Device,
    second: Device,
    server: Service,
    _db: Database,
}

#[test]
fn launch_authority_is_explicit_and_cannot_be_an_action_route() {
    use api::Protocol;
    let mut m = probe_worker::Probe::default().manifest();
    m.device
        .rules
        .iter_mut()
        .find(|r| r.operation == api::operations::VIDEO_PLAN)
        .unwrap()
        .require = api::Check::Equals(false.into());
    assert!(crate::client::validation::manifest(&m).is_err());
    let mut m = probe_worker::Probe::default().manifest();
    m.routes[0].operation = api::operations::VIDEO_PLAN.into();
    assert!(crate::client::validation::manifest(&m).is_err());
}

impl Peers {
    pub(crate) fn new() -> Self {
        Self::with(|p| p)
    }
    fn with(extend: impl FnOnce(Pairing) -> Pairing) -> Self {
        let db = Database::new();
        let mut server = Service::minimal(&db, |p| {
            let primary = if let Some(worker) = std::env::var_os("VIBESHINE_TEST_CLIENT_PROBE") {
                signed::install_role(p, &worker, "example.probe", Some(false)).0
            } else {
                p.with_client_protocol("example.probe", probe_worker::Probe::default())
                    .unwrap()
            };
            extend(primary)
        });
        server.enable_streaming();
        let first = Device::new();
        let second = Device::new();
        for device in [&first, &second] {
            server.pairing.host.trust(&device.cert, None).unwrap();
        }
        Self {
            first,
            second,
            server,
            _db: db,
        }
    }
    pub(crate) fn pairing(&self) -> &Arc<Pairing> {
        &self.server.pairing
    }
    pub(crate) fn cert(&self) -> &[u8] {
        &self.first.cert
    }
    pub(crate) fn allow_plan(&self) {
        save(&self.server, &self.first, json!({"initial":true}));
    }
    pub(crate) fn launch_repair(&self) -> &Arc<crate::moonlight::Sessions> {
        let response = get(
            &self.server,
            &self.first,
            &format!("{START}&sampleRepair=1"),
        );
        assert_eq!(field(&response, "gamesession"), "1", "{response}");
        self.server.server.handler.sessions.as_ref().unwrap()
    }
}

#[test]
fn availability_requires_a_paired_get_and_an_explicit_grant() {
    use api::Protocol;
    let manifest = || probe_worker::Probe::default().manifest();
    let mut m = manifest();
    m.device.rules.retain(|r| r.operation != "probe.access");
    assert!(crate::client::validation::manifest(&m).is_err());
    for (method, scope) in [
        (
            api::Source::Post("/example/access".into()),
            api::Scope::Paired,
        ),
        (
            api::Source::Get("/example/access".into()),
            api::Scope::Connected,
        ),
    ] {
        let mut m = manifest();
        let r = m
            .routes
            .iter_mut()
            .find(|r| r.operation == "probe.access")
            .unwrap();
        r.source = method;
        r.scope = scope;
        assert!(crate::client::validation::manifest(&m).is_err());
    }
}

#[test]
fn availability_is_fresh_scoped_and_subject_to_other_device_policies() {
    use api::operations::{CATALOG, DISCOVER, KEYBOARD};
    use vibeshine_sdk::settings::{Field, FieldKind, Schema};
    let peers = Peers::with(|p| {
        let mut other = api::Manifest::default();
        let mut fields = Vec::new();
        for (name, operation) in [("no_keys", KEYBOARD), ("no_discovery", DISCOVER)] {
            fields.push(Field::new(
                name,
                name,
                FieldKind::Boolean { default: false },
            ));
            other.device.rules.push(api::Rule {
                operation: operation.into(),
                field: name.into(),
                require: api::Check::Equals(false.into()),
            });
        }
        other.device.schema = Some(Schema::from_fields("Additional controls", fields).unwrap());
        other.routes.push(api::Route {
            source: api::Source::Get("/other/item".into()),
            operation: "other.read".into(),
            scope: api::Scope::Paired,
            max_body: 0,
            target: api::Target::Handler,
        });
        p.with_client_extension("example.other", dialect::Declaration(other))
            .unwrap()
    });
    let (s, a, b) = (&peers.server, &peers.first, &peers.second);
    let read = |device| get(s, device, "/example/access");
    let denial =
        |response: String| assert_raw_denial(s, &response, ReasonCode::AuthorizationDenied);
    let list = || {
        let response = read(a);
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        serde_json::from_str::<Vec<String>>(response.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    denial(read(a));
    save(s, a, json!({"read_access":true,"library":true}));
    let first = list();
    assert!(first.iter().any(|op| op == KEYBOARD));
    assert!(first.iter().any(|op| op == "probe.list"));
    assert!(
        !first
            .iter()
            .any(|op| op == "other.read" || op == "probe.replace")
    );
    assert_eq!(
        field(&get(s, a, "/serverinfo"), "SampleAccess"),
        first.join(",")
    );
    denial(read(b));
    save(
        s,
        a,
        json!({"read_access":true,"no_keys":true,"library":true,"hide_catalog":true}),
    );
    let limited = list();
    assert!(
        !limited
            .iter()
            .any(|op| op == KEYBOARD || op == CATALOG || op == "probe.list")
    );
    assert_eq!(
        field(&get(s, a, "/serverinfo"), "SampleAccess"),
        limited.join(",")
    );
    save(s, a, json!({"read_access":true,"no_discovery":true}));
    denial(read(a));
    save(s, a, json!({"read_access":true,"library":true}));
    assert_eq!(list(), first);
}

#[test]
fn availability_does_not_bypass_discovery_hooks() {
    let peers = Peers::with(|p| {
        let mut checks = api::Manifest::default();
        checks.guards.push(api::hooks::Guard {
            stage: Stage::BeforeDiscovery,
            operation: Some(api::operations::DISCOVER.into()),
            app_id: None,
            require: api::hooks::Requirement::Connected,
        });
        p.with_client_extension("example.guard", dialect::Declaration(checks))
            .unwrap()
    });
    let (s, a) = (&peers.server, &peers.first);
    save(s, a, json!({"read_access":true,"library":true}));
    assert_raw_denial(
        s,
        &get(s, a, "/example/access"),
        ReasonCode::AuthorizationDenied,
    );
    assert!(get(s, a, "/example/titles").starts_with("HTTP/1.1 200"));
}

#[test]
fn paired_writes_distinguish_declared_choices_from_absence_before_worker_dispatch() {
    let peers = Peers::new();
    let (s, a, b) = (&peers.server, &peers.first, &peers.second);
    let upload = |device, headers: &str, body: &str| {
        dialect::exchange(
            s,
            device,
            &format!(
                "POST /example/parts/120 HTTP/1.1\r\nContent-Length: {}\r\n{headers}\r\n{body}",
                body.len()
            ),
        )
    };
    let gone = "x-clipboard-error: gone\r\n";
    save(s, a, json!({"sample_data":true}));
    assert_raw_denial(s, &upload(b, gone, ""), ReasonCode::AuthorizationDenied);
    let check = |headers, body: &str, choices: Value| {
        let reply = upload(a, headers, body);
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        let json: Value = serde_json::from_str(reply.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(
            json,
            json!({"ticket":"120", "choices":choices, "bytes":body.len()})
        );
    };
    check(gone, "", json!({"X-Clipboard-Error":"gone"}));
    check(
        "X-Clipboard-Error: changed\r\n",
        "",
        json!({"X-Clipboard-Error":"changed"}),
    );
    check("X-Other-Value: changed\r\n", "", json!({}));
    for bad in [
        "X-Clipboard-Error: gone\r\nx-clipboard-error: gone\r\n",
        "X-Clipboard-Error: GONE\r\n",
        "X-Clipboard-Error: \r\n",
        "X-Clipboard-Mime: image/png, image/jpeg\r\n",
    ] {
        let reply = upload(a, bad, "x");
        assert!(reply.starts_with("HTTP/1.1 400"), "{reply}");
    }
    check(
        "Content-Type: application/octet-stream\r\nX-Clipboard-Mime: image/png\r\n",
        &"x".repeat(65536),
        json!({"X-Clipboard-Mime":"image/png"}),
    );
    check(
        "X-Clipboard-Mime: text/plain;charset=utf-8\r\n",
        &"x".repeat(65536),
        json!({"X-Clipboard-Mime":"text/plain;charset=utf-8"}),
    );
}

#[test]
fn object_echo_requires_a_declared_public_query_field() {
    use api::Protocol;
    for field in ["not_declared", "uuid", "uniqueid", "deviceName", "rikey"] {
        let mut m = probe_worker::Probe::default().manifest();
        if field != "not_declared" {
            m.query.push(field.into());
        }
        let route = m
            .routes
            .iter_mut()
            .find(|r| r.operation == "probe.download")
            .unwrap();
        let api::Target::Object {
            headers: Some(spec),
            ..
        } = &mut route.target
        else {
            unreachable!()
        };
        spec.echo_query.as_mut().unwrap().field = field.into();
        assert!(crate::client::validation::manifest(&m).is_err(), "{field}");
    }
}

#[test]
fn a_failed_or_revoked_object_read_cannot_release_the_echo_or_body() {
    struct Read {
        entered: mpsc::Sender<()>,
        resume: Mutex<mpsc::Receiver<bool>>,
    }
    impl api::Protocol for Read {
        fn manifest(&self) -> api::Manifest {
            probe_worker::Probe::default().manifest()
        }

        fn action(&self, r: &api::ActionRequest, _: &Logger, d: &mut Reply) -> api::Action {
            assert_eq!(r.operation, "probe.download");
            self.entered.send(()).unwrap();
            let reply = api::Action::Respond(api::Response::text("sample-bytes"));
            if self
                .resume
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
            {
                d.fulfill(reply)
            } else {
                reply // Deliberately missing disposition.
            }
        }
    }
    let db = Database::new();
    let (enter, entered) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    let s = Service::minimal(&db, |p| {
        p.with_client_protocol(
            "example.read",
            Read {
                entered: enter,
                resume: Mutex::new(wait),
            },
        )
        .unwrap()
    });
    let device = Device::new();
    s.pairing.host.trust(&device.cert, None).unwrap();
    let grant = || save(&s, &device, json!({"sample_data":true}));
    grant();
    let read = || {
        https(
            &s.server,
            &s.pairing.host.cert,
            Some(&device),
            "/api/network/probe?nonce=sample-id",
        )
    };
    thread::scope(|scope| {
        assert!(get(&s, &device, "/api/network/probe").starts_with("HTTP/1.1 400"));
        assert!(entered.try_recv().is_err());
        for (answered, revoke) in [(false, false), (true, true), (true, false)] {
            let call = scope.spawn(read);
            entered.recv_timeout(Duration::from_secs(3)).unwrap();
            if revoke {
                save(&s, &device, json!({}));
            }
            resume.send(answered).unwrap();
            let response = call.join().unwrap();
            if revoke {
                assert_raw_denial(&s, &response, ReasonCode::AuthorizationDenied);
                grant();
            } else if !answered {
                assert!(response.starts_with("HTTP/1.1 500"), "{response}");
            } else {
                assert!(response.starts_with("HTTP/1.1 200"), "{response}");
            }
            assert_eq!(response.contains("sample-id"), answered && !revoke);
            assert_eq!(response.ends_with("sample-bytes"), answered && !revoke);
        }
    });
}

#[test]
fn paired_get_echoes_only_its_own_public_identifier_with_the_complete_body() {
    let peers = Peers::new();
    let (s, a) = (&peers.server, &peers.first);
    let path = "/api/network/probe";
    let id = "ed36977a-a15f-4470-bc14-4c30a7503502";
    let url = format!("{path}?bytes=1&nonce={id}");
    let denied = get(s, a, &url);
    assert_raw_denial(s, &denied, ReasonCode::AuthorizationDenied);
    assert!(!denied.contains(id));
    save(s, a, json!({"sample_data":true}));
    for query in [
        "bytes=1",
        "bytes=1&nonce=",
        "bytes=1&nonce=a&nonce=b",
        "bytes=1&nonce=a%0D%0AX-Other%3A1",
        "bytes=1&nonce=a%20b",
        &format!("bytes=1&nonce={}", "a".repeat(65)),
        "bytes=1048577&nonce=test",
    ] {
        let reply = get(s, a, &format!("{path}?{query}"));
        assert!(reply.starts_with("HTTP/1.1 400"), "{reply}");
        assert!(!reply.contains("X-Bandwidth-") && !reply.contains("X-Other:"));
    }
    for (nonce, size) in [
        (id, api::MAX_BODY),
        ("9874caea-9239-4868-bf02-08b267bc26ce", 65536),
    ] {
        let reply = dialect::exchange(
            s,
            a,
            &format!(
                "GET {path}?bytes={size}&nonce={nonce} HTTP/1.1\r\nX-Bandwidth-Probe-Nonce: other\r\n\r\n"
            ),
        );
        let (head, body) = reply.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert_eq!(head.matches("X-Bandwidth-Probe-Nonce:").count(), 1);
        assert!(
            head.lines()
                .any(|s| s == format!("X-Bandwidth-Probe-Nonce: {nonce}"))
        );
        assert!(head.lines().any(|s| s == "X-Bandwidth-Probe-Version: 1"));
        assert!(head.lines().any(|s| s == format!("Content-Length: {size}")));
        assert_eq!(body.len(), size);
        assert!(body.bytes().all(|b| b == b'x'));
    }
}

#[test]
fn an_object_owner_can_compare_a_revision_before_replacing_or_removing_data() {
    let peers = Peers::new();
    let s = &peers.server;
    let write = |device: &Device, method: &str, headers: &str, body: &str| {
        dialect::exchange(
            s,
            device,
            &format!(
                "{method} /example/sample HTTP/1.1\r\nContent-Length: {}\r\n{headers}\r\n{body}",
                body.len()
            ),
        )
    };
    let zero = "If-Match: \"0\"\r\n";
    let one = "if-match: \"1\"\r\n";
    assert_raw_denial(
        s,
        &write(&peers.first, "PUT", zero, "a"),
        ReasonCode::AuthorizationDenied,
    );
    save(s, &peers.first, json!({"edit_sample":true}));
    for headers in [
        "",
        "If-Match: 0\r\n",
        "If-Match: \"0\"\r\nif-match: \"0\"\r\n",
    ] {
        let result = write(&peers.first, "PUT", headers, "x");
        assert!(result.starts_with("HTTP/1.1 400"), "{result}");
    }
    let created = write(&peers.first, "PUT", zero, "a");
    assert!(created.contains("ETag: \"1\"\r\n"), "{created}");
    assert_raw_denial(
        s,
        &write(&peers.second, "DELETE", one, ""),
        ReasonCode::AuthorizationDenied,
    );
    for (method, body) in [("PUT", "b"), ("DELETE", "")] {
        let stale = write(&peers.first, method, zero, body);
        assert!(
            stale.starts_with("HTTP/1.1 409") && stale.ends_with("{\"revision\":1}"),
            "{stale}"
        );
    }
    let deleted = write(&peers.first, "DELETE", one, "");
    assert!(
        deleted.contains("ETag: \"2\"\r\n") && deleted.ends_with("{\"previous\":[97]}"),
        "{deleted}"
    );
    let next = write(&peers.first, "PUT", "If-Match: \"2\"\r\n", "b");
    assert!(
        next.contains("ETag: \"3\"\r\n") && next.ends_with("{\"previous\":[]}"),
        "{next}"
    );
}

#[test]
fn conditional_cancel_checks_the_game_even_when_another_dialect_is_selected() {
    let peers = Peers::with(|p| {
        p.with_client_dialect("example.workshop", workshop::Workshop::default())
            .unwrap()
    });
    let (s, owner) = (&peers.server, &peers.first);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let cancel = |args: &str| get(s, owner, &format!("/cancel?expectedAppId={args}"));
    let discovery = get(s, owner, "/serverinfo");
    assert_eq!(field(&discovery, "PyroshineConditionalCancel"), "1");
    assert_audited(s, &cancel("1"), 404, ReasonCode::StreamTargetUnavailable);
    assert_eq!(field(&get(s, owner, START), "gamesession"), "1");
    sessions.pause_fixture(false);
    for args in [
        "",
        "0",
        "-1",
        "%2B1",
        "4294967296",
        "1&expectedAppId=1",
        "2&pairedSessionApp=1",
        "2&appid=1",
    ] {
        let reply = cancel(args);
        assert!(reply.contains("status_code=\"400\""), "{reply}");
        assert_eq!(sessions.current_app(), Some(1));
    }
    for args in ["2", "2&workshop=1"] {
        assert_audited(s, &cancel(args), 404, ReasonCode::StreamTargetUnavailable);
        assert_eq!(sessions.current_app(), Some(1));
    }
    assert_eq!(field(&cancel("1"), "cancel"), "1");
    assert_eq!(sessions.current_app(), None);
}

#[test]
fn conditional_cancel_requires_an_unambiguous_public_field() {
    use api::Protocol;
    let primary = probe_worker::Probe::default().manifest();
    for field in [
        "missing",
        "pairedSessionApp",
        "gameKey",
        "audience",
        "rikey",
    ] {
        let mut m = primary.clone();
        m.cancel_app_key = Some(field.into());
        if matches!(field, "pairedSessionApp" | "rikey") {
            m.query.push(field.into());
        }
        assert!(crate::client::validation::manifest(&m).is_err(), "{field}");
    }
    let mut other = workshop::Workshop::default().manifest();
    other.query.push("expectedAppId".into());
    let install = |other| {
        let db = Database::new();
        Pairing::open_with_protected(&db.0, &db.1, |_| {})
            .unwrap()
            .with_client_protocol("example.first", dialect::Declaration(primary.clone()))
            .unwrap()
            .with_client_dialect("example.other", dialect::Declaration(other))
            .is_ok()
    };
    assert!(!install(other.clone()));
    other.cancel_app_key = primary.cancel_app_key.clone();
    assert!(install(other));
}

#[test]
fn a_view_only_join_cannot_be_promoted_to_a_launch_or_input_session() {
    use crate::client::access;
    let peers = Peers::new();
    let s = &peers.server;
    let (owner, viewer) = (&peers.first, &peers.second);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let join = format!("{START}&audience=1").replace("81818181", "82828282");
    let resume = join.replace("/launch?", "/resume?");
    let unavailable = |url: &str| {
        assert_audited(
            s,
            &get(s, viewer, url),
            404,
            ReasonCode::StreamTargetUnavailable,
        );
    };
    unavailable(&join);
    for bad in [
        "&audience=",
        "&audience=01",
        "&audience=0&audience=1",
        "&audience=1&audience=0",
    ] {
        assert_audited(
            s,
            &get(s, viewer, &format!("{START}{bad}")),
            400,
            ReasonCode::HttpInvalidRequest,
        );
    }
    assert!(sessions.current_app().is_none());
    let started = get(s, owner, &format!("{START}&audience=0"));
    assert_eq!(field(&started, "gamesession"), "1");
    let primary = sessions.connect_fixture();
    let original = sessions.connected(&owner.cert).unwrap();
    assert!(original.grants().allows(access::KEYBOARD));
    let discovery = || get(s, viewer, "/serverinfo");
    assert!(!discovery().contains("SampleLive"));
    original
        .video
        .set(api::LiveVideo {
            hdr: false,
            format: api::StreamFormat {
                mode: api::DisplayMode {
                    width: 1280,
                    height: 720,
                    refresh_millihz: 60_000,
                },
                encoding_millihz: 59_940,
                codec: vibeshine_sdk::encoder::Codec::Hevc,
                bit_depth: vibeshine_sdk::encoder::BitDepth::Eight,
                chroma: vibeshine_sdk::encoder::Chroma::Yuv420,
            },
        })
        .unwrap();
    let info = discovery();
    assert_eq!(field(&info, "SampleLive"), "59940");
    assert_eq!(field(&info, "SampleOwner"), "0");
    assert_eq!(field(&info, "SamplePeers"), "0");
    assert!(!http(&s.server, "/serverinfo").contains("SampleLive"));
    for key in ["hide_catalog", "block_video"] {
        save(s, viewer, json!({ (key):true }));
        assert!(!discovery().contains("SampleLive"));
    }
    assert_audited(
        s,
        &get(s, viewer, &join),
        403,
        ReasonCode::AuthorizationDenied,
    );
    save(s, viewer, json!({}));
    unavailable(&join.replace("appid=1", "appid=99"));
    let reply = get(s, viewer, &join);
    assert_eq!(field(&reply, "gamesession"), "1", "{reply}");
    let cancel = || {
        assert_audited(
            s,
            &get(s, viewer, "/cancel"),
            403,
            ReasonCode::AuthorizationDenied,
        )
    };
    cancel();
    {
        let _playing = sessions.connect_fixture();
        let guest = sessions.connected(&viewer.cert).unwrap();
        assert!(guest.source.is_some() && guest.live());
        let info = get(s, owner, "/serverinfo");
        assert_eq!(field(&info, "SampleOwner"), "1");
        assert_eq!(field(&info, "SamplePeers"), "1");
        assert!(!guest.client_commands && guest.state_commands.is_empty());
        assert!(!guest.controller_enabled);
        assert_eq!(guest.grants().0, access::VIEW);
        assert!(
            guest
                .client
                .profile
                .policy
                .grants()
                .allows(access::KEYBOARD)
        );
        save(s, viewer, json!({"library":true}));
        assert_eq!(guest.grants().0, access::VIEW);
        cancel();
        assert!(original.live());
        assert!(original.grants().allows(access::KEYBOARD));
    }
    primary.pause();
    assert!(!discovery().contains("SampleLive"));
    unavailable(&resume);
    assert_eq!(
        field(
            &get(s, owner, &START.replace("/launch?", "/resume?")),
            "resume"
        ),
        "1"
    );
    let _resumed = sessions.connect_fixture();
    assert_eq!(field(&get(s, viewer, &resume), "resume"), "1");
    let _playing = sessions.connect_fixture();
    assert_eq!(
        sessions.connected(&viewer.cert).unwrap().grants().0,
        access::VIEW
    );
}

#[test]
fn a_different_dialect_cannot_discard_an_explicit_view_only_request() {
    let db = Database::new();
    let mut s = Service::minimal(&db, |p| {
        p.with_client_protocol("example.probe", probe_worker::Probe::default())
            .unwrap()
            .with_client_dialect("example.workshop", workshop::Workshop::default())
            .unwrap()
    });
    s.enable_streaming();
    let device = Device::new();
    s.pairing.host.trust(&device.cert, None).unwrap();
    let selected = get(&s, &device, "/serverinfo?workshop=1");
    assert_eq!(field(&selected, "WorkshopTiming"), "0");
    assert_eq!(
        field(&get(&s, &device, "/serverinfo"), "WorkshopTiming"),
        "0"
    );
    for suffix in ["&audience=1", "&workshop=1&audience=1"] {
        let reply = get(&s, &device, &format!("{START}{suffix}"));
        assert_audited(&s, &reply, 404, ReasonCode::StreamTargetUnavailable);
        assert!(
            s.server
                .handler
                .sessions
                .as_ref()
                .unwrap()
                .current_app()
                .is_none()
        );
    }
    let started = get(&s, &device, &format!("{START}&audience=0"));
    assert_eq!(field(&started, "gamesession"), "1");
    let _owner = s
        .server
        .handler
        .sessions
        .as_ref()
        .unwrap()
        .connect_fixture();
}

#[test]
fn viewer_fields_may_be_shared_only_with_identical_meaning() {
    let primary = api::Manifest {
        viewer: Some(api::ViewerBinding {
            field: "audience".into(),
            ordinary: "no".into(),
            view_only: "yes".into(),
        }),
        query: vec!["audience".into()],
        ..Default::default()
    };
    let mut other = primary.clone();
    other.selectors = vec![api::Selector {
        field: "mode_hint".into(),
        value: Some("alt".into()),
    }];
    other.query.push("mode_hint".into());
    let install = |other: api::Manifest| {
        let db = Database::new();
        Pairing::open_with_protected(&db.0, &db.1, |_| {})
            .unwrap()
            .with_client_protocol("example.first", dialect::Declaration(primary.clone()))
            .unwrap()
            .with_client_dialect("example.other", dialect::Declaration(other))
            .is_ok()
    };
    assert!(install(other.clone()));
    other.viewer.as_mut().unwrap().view_only = "guest".into();
    assert!(!install(other.clone()));
    other.viewer = None;
    assert!(!install(other));
}

#[test]
fn an_unanswered_protocol_cannot_turn_a_view_request_into_an_ordinary_launch() {
    struct Broken;
    impl api::Protocol for Broken {
        fn manifest(&self) -> api::Manifest {
            api::Manifest {
                viewer: Some(api::ViewerBinding {
                    field: "intent".into(),
                    view_only: "audience".into(),
                    ordinary: "participate".into(),
                }),
                query: vec!["intent".into()],
                ..Default::default()
            }
        }
        fn interpret(&self, _: &api::Request, _: &Logger, _: &mut Reply) -> api::Profile {
            Default::default()
        }
    }
    let db = Database::new();
    let mut s = Service::minimal(&db, |p| {
        p.with_client_protocol("example.unsound", Broken).unwrap()
    });
    s.enable_streaming();
    let device = Device::new();
    s.pairing.host.trust(&device.cert, None).unwrap();
    assert_audited(
        &s,
        &get(&s, &device, &format!("{START}&intent=audience")),
        404,
        ReasonCode::StreamTargetUnavailable,
    );
    assert_eq!(field(&get(&s, &device, START), "gamesession"), "1");
    let _owner = s
        .server
        .handler
        .sessions
        .as_ref()
        .unwrap()
        .connect_fixture();
}

#[test]
fn library_bindings_require_an_explicit_grant_and_public_application_fields() {
    use api::Protocol;
    let manifest = || probe_worker::Probe::default().manifest();
    let mut m = manifest();
    m.catalog_fields.push("unknown".into());
    assert!(crate::client::validation::manifest(&m).is_err());
    let mut m = manifest();
    m.catalog_fields.push(m.catalog_fields[0].clone());
    assert!(crate::client::validation::manifest(&m).is_err());
    let mut m = manifest();
    m.catalog_fields.push("launch_note".into());
    assert!(crate::client::validation::manifest(&m).is_err());
    let mut m = manifest();
    m.device.rules.retain(|r| r.operation != "probe.list");
    assert!(crate::client::validation::manifest(&m).is_err());
    for (source, max_reply) in [
        (api::Source::Delete("/games".into()), 1024),
        (api::Source::Get("/games".into()), 0),
        (api::Source::Get("/games".into()), api::MAX_BODY + 1),
    ] {
        let mut m = manifest();
        let route = m
            .routes
            .iter_mut()
            .find(|r| matches!(r.target, api::Target::Library { .. }))
            .unwrap();
        route.source = source;
        route.target = api::Target::Library { max_reply };
        assert!(crate::client::validation::manifest(&m).is_err());
    }
    for (field, ordinary) in [
        ("rikey", "0"),
        ("gameKey", "0"),
        ("audience", "1"),
        ("audience", ""),
    ] {
        let mut m = manifest();
        let binding = m.viewer.as_mut().unwrap();
        binding.field = field.into();
        binding.ordinary = ordinary.into();
        assert!(crate::client::validation::manifest(&m).is_err());
    }
}

#[test]
fn library_grant_does_not_bypass_catalog_hooks() {
    let db = Database::new();
    let mut server = Service::minimal(&db, |p| {
        let mut checks = api::Manifest::default();
        checks.guards.push(api::hooks::Guard {
            stage: Stage::BeforeCatalog,
            operation: Some(api::operations::CATALOG.into()),
            app_id: None,
            require: api::hooks::Requirement::Connected,
        });
        p.with_client_protocol("example.probe", probe_worker::Probe::default())
            .unwrap()
            .with_client_extension("example.guard", dialect::Declaration(checks))
            .unwrap()
    });
    server.enable_streaming();
    let a = Device::new();
    server.pairing.host.trust(&a.cert, None).unwrap();
    save(&server, &a, json!({"library":true}));
    let denied = get(&server, &a, "/example/titles");
    assert_raw_denial(&server, &denied, ReasonCode::AuthorizationDenied);
    assert!(get(&server, &a, "/serverinfo").starts_with("HTTP/1.1 200"));
}

#[test]
fn applist_supplies_cover_revisions_without_application_fields() {
    use api::Protocol;

    struct Covers;
    impl Protocol for Covers {
        fn manifest(&self) -> api::Manifest {
            let mut m = probe_worker::Probe::default().manifest();
            m.application = None;
            m.catalog_fields.clear();
            m
        }

        fn interpret(&self, _: &api::Request, _: &Logger, d: &mut Reply) -> api::Profile {
            d.fulfill(api::Profile {
                active: true,
                ..Default::default()
            })
        }

        fn page(&self, page: &api::Page, _: &Logger, d: &mut Reply) -> Vec<api::Row> {
            assert_eq!(page.details.len(), usize::from(!page.restricted));
            let mut rows: Vec<_> = page.entries.iter().map(api::Row::from).collect();
            for row in &mut rows {
                if let Some(detail) = page.details.get(&row.id) {
                    assert!(detail.fields.is_empty());
                    row.fields.push((
                        "SampleRevision".into(),
                        detail.cover_revision.clone().unwrap(),
                    ));
                }
            }
            d.fulfill(rows)
        }
    }

    let db = Database::new();
    let mut s = Service::configure(&db, |p| {
        p.with_client_protocol("example.covers", Covers).unwrap()
    });
    s.enable_streaming();
    let device = Device::new();
    s.pairing.host.trust(&device.cert, None).unwrap();
    let store = crate::catalog_store::CatalogStore::new(s.pairing.host.database.clone());
    let replace = |key: &str| {
        store
            .update(None, |_| {
                Ok(vec![
                    json!({
                        "uuid": "04bcb625-17d8-4fd2-a8b6-c4be8059b042", "name": "Covered",
                        "cmd": "host-only", "image-path": format!("library/covers/{}", key.repeat(64))
                    }),
                    json!({
                        "uuid": "b30de84c-4a7a-4d3c-aa70-26c554f775f4", "name": "Bare", "cmd": "unused"
                    }),
                    json!({
                        "uuid": "f1a171c5-66eb-4cc1-8d15-9f8d20680845", "name": "Work screen",
                        "remote-monitor-profile": true, "image-path": format!("library/covers/{}", "c".repeat(64))
                    }),
                ])
            })
            .unwrap();
    };
    let list = || get(&s, &device, "/applist");
    let revision = || {
        let xml = list();
        assert!(xml.contains("Bare") && xml.contains("Work screen"), "{xml}");
        assert_eq!(xml.matches("<SampleRevision>").count(), 1);
        assert!(!xml.contains("library/covers/"));
        let row = xml.split("<App>").find(|r| r.contains("Covered")).unwrap();
        field(row, "SampleRevision").to_owned()
    };
    replace("a");
    let first = revision();
    assert!(!first.is_empty() && first != "a".repeat(64));
    save(&s, &device, json!({"hide_catalog":true}));
    let restricted = list();
    assert!(!restricted.contains("Covered") && !restricted.contains(&first));
    save(&s, &device, json!({}));
    assert_eq!(revision(), first);
    replace("b");
    assert_ne!(revision(), first);
}

#[test]
fn full_library_and_application_fields_stay_scoped_across_frames_and_launch() {
    const PATH: &str = "/example/titles";
    let peers = Peers::new();
    let s = &peers.server;
    let a = &peers.first;
    let console = s.pairing.protocol.console();
    let key = |name: &str| {
        console["applications"][0]["keys"][name]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let uuid = |n: u32| format!("0000361a-efe1-4de8-96fb-{n:012x}");
    let id = crate::catalog_store::moonlight_app_id(&uuid(0));
    let store = crate::catalog_store::CatalogStore::new(s.pairing.host.database.clone());
    let replace = |count: u32, cover: &str| {
        store.update(None, |_| {
            let mut games: Vec<_> = (0..count).map(|i|json!({
                "uuid":uuid(i),"name":format!("Test game {i}"),"cmd":"host-only",
                "image-path":format!("library/covers/{}",cover.repeat(64)),
                (key("category")):format!("Public&{i}"),
                (key("launch_note")):"launch-only",
                "plugins.different.category":"unrelated"
            })).collect();
            games.push(json!({"uuid":uuid(count+1),"name":"Excluded","cmd":"host-only","elevated":true}));
            games.push(json!({"uuid":uuid(count+2),"name":"Private profile","remote-monitor-profile":true}));
            Ok(games)
        }).unwrap();
    };
    replace(400, "a");
    let denied = || assert_raw_denial(s, &get(s, a, PATH), ReasonCode::AuthorizationDenied);
    denied();
    save(s, a, json!({"library":true,"hide_catalog":true}));
    denied();
    save(s, a, json!({"library":true}));
    let read = || {
        let reply = get(s, a, PATH);
        assert!(
            reply.starts_with("HTTP/1.1 200"),
            "{}",
            reply.chars().take(350).collect::<String>()
        );
        let (head, data) = reply.split_once("\r\n\r\n").unwrap();
        assert!(head.contains("Content-Type: application/json"));
        for excluded in [
            "host-only",
            "launch-only",
            "unrelated",
            "library/covers/",
            "Excluded",
            "Private profile",
        ] {
            assert!(!data.contains(excluded), "{excluded}");
        }
        serde_json::from_str::<Value>(data).unwrap()
    };
    let lookup = |body: Value| {
        let body = body.to_string();
        dialect::exchange(
            s,
            a,
            &format!(
                "POST /example/detail HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        )
    };
    let check = |request, status, expected| {
        let response = lookup(request);
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with(status), "{head}");
        assert!(head.contains("Content-Type: application/json"));
        assert!(head.contains("Cache-Control: no-store"));
        assert!(!head.contains("X-Vibeshine-Audit:"));
        assert_eq!(serde_json::from_str::<Value>(body).unwrap(), expected);
    };
    check(
        json!({}),
        "HTTP/1.1 400 Bad Request",
        json!({"error":"Missing key"}),
    );
    for n in [401, 402, 1000] {
        check(
            json!({"key":uuid(n)}),
            "HTTP/1.1 404 Not Found",
            json!({"error":"No matching title"}),
        );
    }
    check(
        json!({"key":uuid(399)}),
        "HTTP/1.1 200 OK",
        json!({"name":"Test game 399"}),
    );
    let result = read();
    let games = result["entries"].as_array().unwrap();
    assert_eq!(games.len(), 400);
    assert!(result.to_string().len() > vibeshine_sdk::interfaces::MAX_PAYLOAD);
    assert_eq!(games[399]["uuid"], uuid(399));
    assert_eq!(
        result["details"][id.to_string()]["fields"],
        json!({"category":"Public&0"})
    );
    assert!(result["current"].is_null());
    let list = get(s, a, "/applist");
    assert!(list.contains("<SampleCategory>Public&amp;399</SampleCategory>"));
    assert!(!list.contains("launch-only") && !list.contains("unrelated"));
    let start = START.replace("appid=1", &format!("appid={id}"));
    assert_eq!(field(&get(s, a, &start), "gamesession"), "1");
    {
        let _playing = s
            .server
            .handler
            .sessions
            .as_ref()
            .unwrap()
            .connect_fixture();
        assert_eq!(read()["current"], id);
    }
    replace(400, "b");
    let revision = |r: &Value| r["details"][id.to_string()]["cover_revision"].clone();
    assert!(revision(&result).is_string());
    assert_ne!(revision(&read()), revision(&result));
    save(s, a, json!({}));
    denied();
    assert_raw_denial(
        s,
        &lookup(json!({"key":uuid(0)})),
        ReasonCode::AuthorizationDenied,
    );
    save(s, a, json!({"library":true}));
    // A client without paging must never mistake a truncated response
    // for a complete library, even when the metadata alone is too large.
    replace(6000, "b");
    let oversized = get(s, a, PATH);
    assert!(oversized.starts_with("HTTP/1.1 500"));
    assert!(oversized.ends_with("\r\n\r\n"));
    replace(0, "b");
    assert_eq!(read()["entries"], json!([]));
}
