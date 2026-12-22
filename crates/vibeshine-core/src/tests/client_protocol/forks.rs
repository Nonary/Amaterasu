//! Public wire shapes live only in fixtures. A synthetic SDK consumer owns
//! every operation here. No fixture performs the hardware or OS action.
use super::*;
use api::{Action, ActionRequest, Manifest, Protocol, Route, Scope, Source, Target};
use std::collections::BTreeMap;

const ROUTES: &str = include_str!("../../../tests/fixtures/client-wire-routes.txt");

struct Echo {
    manifest: Manifest,
    calls: mpsc::Sender<(String, api::Fields)>,
}

impl Protocol for Echo {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }

    fn interpret(&self, _: &api::Request, _: &Logger, d: &mut Reply) -> api::Profile {
        d.fulfill(api::Profile {
            active: true,
            ..Default::default()
        })
    }

    fn action(&self, r: &ActionRequest, _: &Logger, d: &mut Reply) -> Action {
        self.calls
            .send((r.operation.clone(), r.parameters.clone()))
            .unwrap();
        d.fulfill(Action::Reply(r.operation.clone()))
    }
}

fn declaration(family: &str) -> Manifest {
    Manifest {
        query: vec!["dialect".into()],
        selectors: vec![api::Selector {
            field: "dialect".into(),
            value: Some(family.into()),
        }],
        ..Default::default()
    }
}

fn route(operation: String, source: Source) -> Route {
    Route {
        operation,
        source,
        scope: Scope::Paired,
        max_body: 0,
        target: Target::Handler,
    }
}

#[test]
fn normalized_fork_routes_install_together_and_reach_exactly_one_paired_handler() {
    let mut manifests = BTreeMap::new();
    let mut requests = Vec::new();
    for (index, line) in ROUTES.lines().filter(|s| !s.starts_with('#')).enumerate() {
        let [family, method, path, dependency]: [&str; 4] = line
            .split_ascii_whitespace()
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert!(
            dependency
                .split_once('.')
                .is_some_and(|(kind, detail)| matches!(
                    kind,
                    "plugin" | "service" | "host" | "fact" | "transport" | "wire"
                ) && !detail.is_empty()),
            "missing dependency on {line}"
        );
        let m = manifests
            .entry(family)
            .or_insert_with(|| declaration(family));
        let source = match method {
            "GET" => Source::Get(path.into()),
            "POST" => Source::Post(path.into()),
            "PUT" => Source::Put(path.into()),
            "DELETE" => Source::Delete(path.into()),
            _ => panic!("unexpected fixture verb"),
        };
        let op = format!("api.{family}.operation{index}");
        m.routes.push(route(op.clone(), source));
        let mut expanded = path.to_string();
        let mut expected = api::Fields::new();
        for part in path.split('/').filter(|p| p.starts_with('{')) {
            let key = part[1..part.len() - 1].split(['=', ':']).next().unwrap();
            let value = match key {
                "kind" => "poster",
                "action" => "art",
                "index" => "17",
                "space" => "space.room",
                "candidate" | "ticket" => "aa86e6128bfab32eaa86e6128bfab32e",
                "id" if path.contains("/file-transfer/") => {
                    "0828623d49daafad76d91ad60cb2521e15b77a2b240ea6bb6d88dbfda18ff426"
                }
                "app_id" => "42",
                _ => "ed36977a-a15f-4470-bc14-4c30a7503502",
            };
            expanded = expanded.replace(part, value);
            expected.insert(key.into(), value.into());
        }
        requests.push((
            format!("{method} {expanded}?dialect={family} HTTP/1.1\r\nContent-Length: 0\r\n\r\n"),
            op,
            expected,
        ));
    }
    assert_eq!(requests.len(), 297);
    assert_eq!(manifests.len(), 30);
    let (tx, rx) = mpsc::channel();
    let db = Database::new();
    let server = Service::configure(&db, |mut p| {
        for (name, manifest) in manifests {
            p = p
                .with_client_dialect(
                    &format!("fixture.{name}"),
                    Echo {
                        manifest,
                        calls: tx.clone(),
                    },
                )
                .unwrap();
        }
        p
    });
    let a = Device::new();
    server.pairing.host.trust(&a.cert, None).unwrap();
    for (request, op, parameters) in requests {
        let response = dialect::exchange(&server, &a, &request);
        assert!(
            response.ends_with(&format!("\r\n\r\n{op}")),
            "{request:?} {response:?}"
        );
        assert_eq!(rx.try_recv().unwrap(), (op, parameters));
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn a_shared_path_pins_grants_and_size_to_the_selected_provider() {
    let (tx, rx) = mpsc::channel();
    let db = Database::new();
    let s = Service::configure(&db, |p| {
        let path = || Source::Post("/shared".into());
        let mut a = Manifest::default();
        let mut large = route("first.write".into(), path());
        large.max_body = 128;
        a.routes.push(large);
        let mut b = declaration("second");
        b.remember_on.push("second.write".into());
        b.routes
            .push(route("second.read".into(), Source::Get("/preview".into())));
        b.routes.push(route("second.write".into(), path()));
        b.device.schema = workshop::Workshop::default().manifest().device.schema;
        b.device.rules.push(api::Rule {
            field: "profiles".into(),
            operation: "second.write".into(),
            require: api::Check::Equals(true.into()),
        });
        p.with_client_protocol(
            "example.first",
            Echo {
                manifest: a,
                calls: tx.clone(),
            },
        )
        .unwrap()
        .with_client_dialect(
            "example.second",
            Echo {
                manifest: b,
                calls: tx.clone(),
            },
        )
        .unwrap()
    });
    let a = Device::new();
    let b = Device::new();
    for d in [&a, &b] {
        s.pairing.host.trust(&d.cert, None).unwrap();
    }
    let post = |dev: &Device, suffix: &str, payload: &str| {
        dialect::exchange(
            &s,
            dev,
            &format!(
                "POST /shared{suffix} HTTP/1.1\r\nContent-Length: {}\r\n\r\n{payload}",
                payload.len()
            ),
        )
    };
    // A read and a failed write leave the default in place.
    let select = "?dialect=second";
    assert!(get(&s, &a, "/preview").ends_with("second.read"));
    assert_eq!(rx.try_recv().unwrap().0, "second.read");
    assert!(post(&a, "", "").ends_with("first.write"));
    assert_eq!(rx.try_recv().unwrap().0, "first.write");
    assert_raw_denial(&s, &post(&a, select, ""), ReasonCode::AuthorizationDenied);
    assert!(rx.try_recv().is_err());
    save(&s, &a, json!({"profiles":true}));
    assert!(post(&a, select, "no").starts_with("HTTP/1.1 400"));
    assert!(rx.try_recv().is_err());
    for (d, suffix, bytes, operation) in [
        (&a, select, "", "second.write"),
        (&b, "", "yes", "first.write"),
        (&a, "", "", "second.write"),
    ] {
        assert!(post(d, suffix, bytes).ends_with(operation));
        assert_eq!(rx.try_recv().unwrap().0, operation);
    }
    save(&s, &a, json!({"profiles":false}));
    assert_raw_denial(&s, &post(&a, "", ""), ReasonCode::AuthorizationDenied);
    assert!(rx.try_recv().is_err());
}

#[test]
fn independent_dialects_reuse_numbers_and_match_exact_sizes_and_version_tokens() {
    use crate::client::{channels::Channels, stream::Session};
    use api::{Agreement, Attribute, Channel, Output};
    let attr = |k: &str, v: &str| Attribute {
        key: k.into(),
        value: v.into(),
    };
    let (tx, _) = mpsc::channel();
    let db = Database::new();
    let mut pairing = Pairing::open_with_protected(&db.0, &db.1, |_| {}).unwrap();
    let input = |channel: &str, kind, size| Source::Negotiated {
        channel: channel.into(),
        kind,
        exact_size: size,
    };
    for family in ["one", "two"] {
        let mut m = declaration(family);
        for (kind, len) in [
            (0x5504, 16),
            (0x5505, 2),
            (0x5508, 12),
            (0x5510, 4),
            (0x5510, 12),
            (0x5516, 12),
            (0x3003, if family == "one" { 4 } else { 8 }),
        ] {
            m.routes.push(Route {
                source: input(family, kind, Some(len)),
                operation: format!("feedback.{family}"),
                scope: Scope::Connected,
                max_body: len,
                target: Target::Handler,
            });
        }
        // Polaris selective FEC, Nova packet reception and Nightjar's
        // native loss report use distinct wire gates and frame shapes.
        for (name, kind, len, max_body) in [
            ("selective", 0x5502, Some(21), 21),
            ("reception", 0x7f10, None, 212),
            ("loss", 0x5539, Some(24), 24),
        ] {
            m.routes.push(Route {
                source: input(name, kind, len),
                operation: format!("feedback.{name}"),
                scope: Scope::Connected,
                max_body,
                target: Target::Handler,
            });
        }
        let mut duplicate = m.clone();
        duplicate.routes[4].source = input(family, 0x5510, None);
        assert!(crate::client::validation::manifest(&duplicate).is_err());
        pairing = pairing
            .with_client_dialect(
                &format!("fixture.{family}"),
                Echo {
                    manifest: m,
                    calls: tx.clone(),
                },
            )
            .unwrap();
    }
    let logger = Logger::stderr("example-controls");
    for family in ["one", "two"] {
        let client = pairing
            .request_client(None, "/launch", |k| (k == "dialect").then_some(family))
            .unwrap();
        let profile = &client.profile;
        let output = |kind| Output {
            kind,
            operation: format!("feedback.{family}"),
            max_body: 48,
            delivery: api::ControlDelivery::Unsequenced,
        };
        let mut channel = Channel {
            name: family.into(),
            offer: Some(attr(
                "x-ss-general.ds5Extensions",
                "output=1,input-status=1,pad-audio=1",
            )),
            require: vec![Agreement::Token(attr(
                "x-ml-general.ds5Extensions",
                "input-status=1",
            ))],
            outputs: vec![output(0x5515), output(0x3004)],
        };
        for key in [
            "x-ss-general.featureFlags",
            "x-ss-general.encryptionRequested",
            "x-nv-video[0].maxFPS",
            "x-ss-pyrowave.bitstream",
            "x-ss-video.captureTiming",
            "x-ss-video[0].pyrowaveFeatures",
            "x-ss-video[0].chromaSamplingType",
            "x-ml-video.configuredBitrateKbps",
        ] {
            let mut invalid = channel.clone();
            invalid.offer = Some(attr(key, "1"));
            assert!(Channels::compile(profile, vec![invalid]).is_none());
        }
        for kind in [0x201, 0x206, 0x5502, 0x5511, 0x5601] {
            let mut invalid = channel.clone();
            invalid.outputs = vec![output(kind)];
            assert!(Channels::compile(profile, vec![invalid]).is_none());
        }
        for (delivery, size) in [
            (api::ControlDelivery::Reliable(0), 48),
            (api::ControlDelivery::Sequenced(48), 48),
            (api::ControlDelivery::Unsequenced, 1025),
            (api::ControlDelivery::Reliable(47), api::MAX_PACKET + 1),
        ] {
            let mut invalid = channel.clone();
            invalid.outputs[0].delivery = delivery;
            invalid.outputs[0].max_body = size;
            assert!(Channels::compile(profile, vec![invalid]).is_none());
        }
        let mut pcm = channel.clone();
        pcm.outputs[0].delivery = api::ControlDelivery::Reliable(8);
        let shared_lane = Channels::compile(profile, vec![pcm]).unwrap();
        let ceiling = "x-ml-video.autoBitrateMaxKbps";
        let limits = |key: &str, min, max| Channel {
            name: "autolimits".into(),
            require: vec![
                Agreement::Exact(attr("x-ml-video.autoBitrateEnabled", "1")),
                Agreement::Unsigned {
                    key: key.into(),
                    min,
                    max,
                },
            ],
            ..Default::default()
        };
        for key in [
            "x-nv-secret",
            "x-plugin.token",
            "x-ss-general.encryptionEnabled",
            "x-ml-general.featureFlags",
        ] {
            assert!(Channels::compile(profile, vec![limits(key, 1, 10)]).is_none());
        }
        assert!(Channels::compile(profile, vec![limits(ceiling, 100, 1)]).is_none());
        let budgets = Channels::compile(profile, vec![limits(ceiling, 128, 500_000)]).unwrap();
        for (enable, value, expected) in [
            ("1", Some("500000"), Some(500_000)),
            ("1", None, None),
            ("1", Some("+128"), None),
            ("1", Some("500001"), None),
            ("0", Some("145"), None),
            ("1", Some("127"), None),
            ("1", Some("0000000000128"), None),
            ("1", Some("128"), Some(128)),
        ] {
            budgets.accept(
                &BTreeMap::from([
                    ("x-ml-video.autoBitrateEnabled", Some(enable)),
                    (ceiling, value),
                    ("x-unrelated", Some("18")),
                ]),
                false,
                &logger,
            );
            assert_eq!(
                budgets.numbers(),
                expected
                    .into_iter()
                    .map(|v| (ceiling.to_string(), v))
                    .collect()
            );
        }
        let extension = (0x5530..=0x554c)
            .map(|n| format!("0x{n:04x}"))
            .collect::<Vec<_>>()
            .join(",");
        let extra = Channel {
            name: "extra".into(),
            offer: Some(attr("x-rl-control", &extension)),
            ..Default::default()
        };
        assert!(Channels::compile(profile, vec![extra.clone(), extra.clone()]).is_none());
        channel.outputs.push(output(0x5504));
        let flags = |mask: &str| Agreement::AllBits(attr("x-ml-general.featureFlags", mask));
        for mask in ["0", "-1", "+1", "4294967296", "1x"] {
            let mut invalid = channel.clone();
            invalid.require = vec![flags(mask)];
            assert!(Channels::compile(profile, vec![invalid]).is_none());
        }
        let channels = Channels::compile(
            profile,
            vec![
                channel,
                extra,
                Channel {
                    name: "selective".into(),
                    require: vec![flags("1")],
                    ..Default::default()
                },
                Channel {
                    name: "reception".into(),
                    offer: Some(attr("x-ss-video.packetReceptionFeedbackVersion", "1")),
                    require: vec![
                        flags("2"),
                        Agreement::Exact(attr("x-ml-video.packetReceptionFeedbackVersion", "1")),
                    ],
                    ..Default::default()
                },
                Channel {
                    name: "loss".into(),
                    ..Default::default()
                },
            ],
        )
        .unwrap();
        let mut description = String::new();
        channels.describe(&mut description);
        assert!(description.contains(&format!("a=x-rl-control:{extension}\r\n")));
        let mut session = Session::new(client, Arc::new(AtomicBool::new(false)));
        session.channels = Arc::new(shared_lane);
        for pcm in [false, true, false] {
            session.channels.accept(
                &BTreeMap::from([("x-ml-general.ds5Extensions", Some("input-status=1"))]),
                pcm,
                &logger,
            );
            assert_eq!(session.negotiated(0x5504, 16).is_some(), !pcm);
        }
        session.channels = Arc::new(channels);
        for (bits, version, selective, reception) in [
            (Some("7"), Some("1"), true, true),
            (Some("1"), Some("1"), true, false),
            (Some("2"), Some("1"), false, true),
            (Some("2"), Some("01"), false, false),
            (Some("3"), None, true, false),
            (None, Some("1"), false, false),
            (Some("3x"), Some("1"), false, false),
        ] {
            session.channels.accept(
                &BTreeMap::from([
                    ("x-ml-general.featureFlags", bits),
                    ("x-ml-video.packetReceptionFeedbackVersion", version),
                ]),
                false,
                &logger,
            );
            assert_eq!(session.negotiated(0x5502, 21).is_some(), selective);
            assert!(session.negotiated(0x5502, 20).is_none());
            assert_eq!(session.negotiated(0x7f10, 52).is_some(), reception);
            assert_eq!(session.negotiated(0x7f10, 212).is_some(), reception);
            assert!(session.negotiated(0x7f10, 213).is_none());
            assert!(session.negotiated(0x5539, 24).is_some());
            assert!(session.negotiated(0x5539, 12).is_none());
        }
        for (wire, matched) in [
            ("output=1,input-status=1,pad-audio=1", true),
            ("input-status=1; output=1", true),
            ("input-status=2,input-status=1", false),
            ("wrong-input-status=1", false),
            ("output=1", false),
            ("input-status=10", false),
        ] {
            session.channels.accept(
                &BTreeMap::from([("x-ml-general.ds5Extensions", Some(wire))]),
                false,
                &logger,
            );
            for (kind, n) in [
                (0x5504, 16),
                (0x5508, 12),
                (0x5510, 4),
                (0x5510, 12),
                (0x5516, 12),
            ] {
                assert_eq!(
                    session.negotiated(kind, n).cloned(),
                    matched.then(|| input(family, kind, Some(n)))
                );
            }
            assert!(session.negotiated(0x5510, 8).is_none());
            assert_eq!(
                session.negotiated(0x3003, 4).is_some(),
                matched && family == "one"
            );
            assert_eq!(
                session.negotiated(0x3003, 8).is_some(),
                matched && family == "two"
            );
        }
    }
}

#[test]
fn an_exclusive_control_and_a_negotiated_claim_conflict_in_either_order() {
    let (tx, _) = mpsc::channel();
    let echo = |family: &str, source: Source| {
        let mut manifest = declaration(family);
        manifest.routes.push(Route {
            scope: Scope::Connected,
            max_body: 16,
            ..route(format!("action.{family}"), source)
        });
        Echo {
            manifest,
            calls: tx.clone(),
        }
    };
    let global = Source::Control(0x3003);
    let selected = Source::Negotiated {
        kind: 0x3003,
        channel: "local".into(),
        exact_size: Some(4),
    };
    for (first, second) in [(global.clone(), selected.clone()), (selected, global)] {
        let db = Database::new();
        let pairing = Pairing::open_with_protected(&db.0, &db.1, |_| {})
            .unwrap()
            .with_client_dialect("fixture.one", echo("one", first))
            .unwrap();
        assert!(
            pairing
                .with_client_dialect("fixture.two", echo("two", second))
                .is_err()
        );
    }
}

#[test]
fn fixed_reports_need_explicit_grants_and_preserve_host_control_numbers() {
    use crate::client::validation::manifest;
    let mut m = workshop::Workshop::default().manifest();
    let i = m
        .routes
        .iter()
        .position(|r| matches!(r.source, Source::Negotiated { kind: 0x0201, .. }))
        .unwrap();
    let declared = m.routes[i].clone();
    assert!(manifest(&m).is_ok());
    for (kind, size) in [
        (0x0001, Some(32)),
        (0x0100, Some(32)),
        (0x0109, Some(32)),
        (0x010b, Some(32)),
        (0x010e, Some(32)),
        (0x0108, None),
        (0x0200, Some(32)),
        (0x0204, Some(32)),
        (0x0206, Some(32)),
        (0x0207, Some(32)),
        (0x0301, Some(32)),
        (0x0302, Some(32)),
        (0x0201, None),
        (0x0201, Some(0)),
        (0x0201, Some(31)),
    ] {
        m.routes[i].source = Source::Negotiated {
            channel: workshop::CHANNEL.into(),
            kind,
            exact_size: size,
        };
        assert!(manifest(&m).is_err());
    }
    m.routes[i].source = Source::Control(0x0201);
    assert!(manifest(&m).is_err());
    m.routes[i] = declared;
    m.routes[i].target = Target::Packet { max_reply: 32 };
    assert!(manifest(&m).is_err());
    m.routes[i].target = Target::Adjust(api::AdjustmentKind::Bitrate);
    assert!(manifest(&m).is_ok());
    m.device.rules.retain(|r| r.operation != workshop::FEEDBACK);
    assert!(manifest(&m).is_err());
    m.routes[i].target = Target::Handler;
    assert!(manifest(&m).is_err());
}

#[test]
fn only_explicitly_authorized_intervals_can_observe_a_selected_connection() {
    use crate::client::validation::manifest;
    let declared = workshop::Workshop::default().manifest();
    let index = declared
        .routes
        .iter()
        .position(|r| matches!(r.source, Source::Interval { .. }))
        .unwrap();
    let source = |period| Source::Interval {
        channel: "optional".into(),
        milliseconds: period,
    };
    for (period, valid) in [
        (0, false),
        (249, false),
        (250, true),
        (60_000, true),
        (60_001, false),
    ] {
        let mut m = declared.clone();
        m.routes[index].source = source(period);
        assert_eq!(manifest(&m).is_ok(), valid);
    }
    let mut m = declared.clone();
    m.routes[index].scope = Scope::Paired;
    assert!(manifest(&m).is_err());
    let mut m = declared.clone();
    m.routes[index].max_body = 1;
    assert!(manifest(&m).is_err());
    let mut m = declared.clone();
    for kind in [api::AdjustmentKind::Bitrate, api::AdjustmentKind::Fec] {
        m.routes[index].target = Target::Adjust(kind);
        assert!(manifest(&m).is_ok());
    }
    m.device
        .rules
        .retain(|r| r.operation != declared.routes[index].operation);
    assert!(manifest(&m).is_err());
    let mut m = declared.clone();
    m.device
        .rules
        .retain(|r| r.operation != declared.routes[index].operation);
    assert!(manifest(&m).is_err());
    let mut m = declared.clone();
    m.routes.retain(|r| {
        !matches!(r.source, Source::Interval { .. })
            || r.operation == declared.routes[index].operation
    });
    for period in 251..=254 {
        m.routes.push(Route {
            source: source(period),
            ..declared.routes[index].clone()
        });
        assert_eq!(manifest(&m).is_ok(), period < 254);
    }
}

#[test]
fn large_control_messages_require_a_bounded_granted_channel() {
    use crate::client::validation::manifest;
    let declared = workshop::Workshop::default().manifest();
    let index = declared
        .routes
        .iter()
        .position(|r| matches!(r.target, Target::Packet { .. }))
        .unwrap();
    assert!(manifest(&declared).is_ok());
    for max_reply in [0, api::MAX_PACKET + 1] {
        let mut m = declared.clone();
        m.routes[index].target = Target::Packet { max_reply };
        assert!(manifest(&m).is_err());
    }
    for source in [Source::Control(0x3008), Source::Post("/packet".into())] {
        let mut m = declared.clone();
        m.routes[index].source = source;
        assert!(manifest(&m).is_err());
    }
    let mut m = declared.clone();
    m.routes[index].max_body = api::MAX_PACKET + 1;
    assert!(manifest(&m).is_err());
    let mut m = declared.clone();
    m.device
        .rules
        .retain(|r| r.operation != m.routes[index].operation);
    assert!(manifest(&m).is_err());
}
