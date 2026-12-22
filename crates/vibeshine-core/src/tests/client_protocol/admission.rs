use super::*;
use api::{
    Protocol,
    hooks::{Guard, Requirement},
};
use vibeshine_sdk::{
    logging::{FailureAction, Warning},
    settings::{Field, FieldKind, Schema},
};

struct Declaration(api::Manifest);
impl Protocol for Declaration {
    fn manifest(&self) -> api::Manifest {
        self.0.clone()
    }
}

fn extension() -> api::Manifest {
    example::Studio.manifest()
}

struct Metadata;
impl Protocol for Metadata {
    fn manifest(&self) -> api::Manifest {
        api::Manifest {
            query: vec!["variant".into()],
            ..Default::default()
        }
    }
    fn interpret(&self, request: &api::Request, _: &Logger, d: &mut Reply) -> api::Profile {
        let mut p = api::Profile {
            active: true,
            ..Default::default()
        };
        if let Some(tag) = request.fields.get("variant") {
            p.context.insert("variant".into(), tag.clone().into());
        }
        d.fulfill(p)
    }
    fn discovery(&self, facts: &api::DiscoveryFacts, _: &Logger, d: &mut Reply) -> api::Discovery {
        let mut info = api::Discovery::ordinary(facts);
        let key = facts
            .context
            .get("variant")
            .and_then(Value::as_str)
            .unwrap_or("Notice");
        info.fields.push((key.into(), "Example <&>".into()));
        d.fulfill(info)
    }
    fn page(&self, page: &api::Page, _: &Logger, d: &mut Reply) -> Vec<api::Row> {
        let mut row = api::Row::from(&page.entries[0]);
        row.title = "A < B & C".into();
        if page.context.contains_key("variant") {
            row.id = 9001;
        }
        d.fulfill(vec![row])
    }
}

#[test]
fn a_primary_can_edit_metadata_but_cannot_replace_the_host_or_invent_library_ids() {
    let db = Database::new();
    let mut s = Service::configure(&db, |p| {
        p.with_client_protocol("test.metadata", Metadata).unwrap()
    });
    s.enable_streaming();
    let d = Device::new();
    s.pairing.host.trust(&d.cert, None).unwrap();
    for tag in [
        "UniqueID",
        "PairStatus",
        "LocalIP",
        "ExternalIP",
        "hTTpsPort",
        "ServerCodecModeSupport",
        "ViBEShinePairedSessionControl",
        "PyroWaveHostLinkMbps",
        "State",
    ] {
        let info = get(&s, &d, &format!("/serverinfo?variant={tag}"));
        assert_eq!(field(&info, "uniqueid"), s.pairing.host.id);
        assert_eq!(field(&info, "PairStatus"), "1");
        assert!(!info.contains("Example"), "{info}");
    }
    let info = get(&s, &d, "/serverinfo");
    assert!(
        info.contains("<Notice>Example &lt;&amp;&gt;</Notice>"),
        "{info}"
    );
    let list = get(&s, &d, "/applist?variant=unknown");
    assert!(
        list.contains("<AppTitle>Desktop</AppTitle>") && !list.contains("9001"),
        "{list}"
    );
    let list = get(&s, &d, "/applist");
    assert!(
        list.contains("<AppTitle>A &lt; B &amp; C</AppTitle>"),
        "{list}"
    );
    assert_eq!(field(&list, "ID"), "1");
}

fn access_rules(operations: &[&str]) -> api::Manifest {
    let mut m = api::Manifest::default();
    m.device.schema = Some(
        Schema::from_fields(
            "Shared session",
            [Field::new(
                "manage",
                "Manage this session",
                FieldKind::Boolean { default: false },
            )],
        )
        .unwrap(),
    );
    m.device.rules = operations
        .iter()
        .map(|op| api::Rule {
            operation: (*op).into(),
            field: "manage".into(),
            require: api::Check::Equals(true.into()),
        })
        .collect();
    m
}

#[test]
fn named_device_rules_protect_built_in_operations_without_a_listener() {
    use api::operations::*;
    let db = Database::new();
    let mut s = Service::configure(&db, |p| {
        p.with_client_extension(
            "test.policy",
            Declaration(access_rules(&[
                DISCOVER, ASSET, PAIR, FORGET, PROBE, CANCEL, RESUME, INPUT,
            ])),
        )
        .unwrap()
    });
    s.enable_streaming();
    let guest = Device::new();
    let owner = Device::new();
    for device in [&guest, &owner] {
        s.pairing.host.trust(&device.cert, None).unwrap();
    }
    save(&s, &owner, json!({"manage":true}));
    s.assert_denial(
        &http(&s.server, "/serverinfo"),
        ReasonCode::AuthorizationDenied,
    );
    for path in [
        "/serverinfo",
        "/appasset?appid=1",
        "/pair",
        "/unpair",
        "/pyrowave-bandwidth-probe",
        "/pyrowave-udp-probe",
    ] {
        s.assert_denial(&get(&s, &guest, path), ReasonCode::AuthorizationDenied);
    }
    assert!(s.pairing.host.trusted(&guest.cert).unwrap());
    assert_eq!(field(&get(&s, &guest, START), "gamesession"), "1");
    s.server
        .handler
        .sessions
        .as_ref()
        .unwrap()
        .pause_fixture(false);
    s.assert_denial(&get(&s, &guest, "/cancel"), ReasonCode::AuthorizationDenied);
    assert_eq!(field(&get(&s, &owner, "/serverinfo"), "currentgame"), "1");
    assert_eq!(field(&get(&s, &owner, "/cancel"), "cancel"), "1");
    assert_eq!(field(&get(&s, &owner, "/unpair"), "paired"), "0");
    assert!(!s.pairing.host.trusted(&owner.cert).unwrap());
}

#[test]
fn after_auth_checks_still_apply_when_another_listener_runs_before_dispatch() {
    use api::operations::FORGET;
    for remove_pin in [false, true] {
        let db = Database::new();
        let (entered, waiting) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        let mut m = access_rules(&["test.manage"]);
        m.guards.push(Guard {
            stage: Stage::AfterAuth,
            operation: Some(FORGET.into()),
            require: if remove_pin {
                Requirement::Paired
            } else {
                Requirement::Permission("test.manage".into())
            },
            app_id: None,
        });
        let s = Service::configure(&db, |p| {
            p.with_client_extension("test.policy", Declaration(m))
                .unwrap()
                .with_client_hooks(
                    "test.pause",
                    &[Stage::BeforeDispatch],
                    Gate {
                        entered,
                        release: Mutex::new(release),
                        first: AtomicBool::new(true),
                    },
                )
                .unwrap()
        });
        let d = Device::new();
        s.pairing.host.trust(&d.cert, None).unwrap();
        save(&s, &d, json!({"manage":true}));
        let reply = thread::scope(|scope| {
            let first = scope.spawn(|| https(&s.server, &s.pairing.host.cert, Some(&d), "/unpair"));
            waiting.recv_timeout(Duration::from_secs(3)).unwrap();
            if remove_pin {
                s.pairing.forget(&d.cert).unwrap();
            } else {
                save(&s, &d, json!({"manage":false}));
            }
            resume.send(()).unwrap();
            first.join().unwrap()
        });
        s.assert_denial(&reply, ReasonCode::AuthorizationDenied);
        assert_eq!(s.pairing.host.trusted(&d.cert).unwrap(), !remove_pin);
    }
}

#[test]
fn registration_rejects_ambiguous_routes_private_fields_invalid_guards_and_authority_changes() {
    let mut malformed = Vec::new();
    for path in [
        "/pair",
        "/launch",
        "/SERVERINFO",
        "/appasset",
        "/session?a",
        "/../action",
    ] {
        let mut m = extension();
        m.routes[0].source = api::Source::Get(path.into());
        malformed.push(m);
    }
    for key in [
        "clientcert",
        "riKey",
        "otpAuth",
        "token",
        "passphrase",
        "SERVERCHALLENGERESP",
    ] {
        let mut m = extension();
        m.query.push(key.into());
        malformed.push(m);
    }
    let mut m = extension();
    m.routes[0].source = api::Source::Control(1);
    malformed.push(m);
    let mut m = extension();
    m.guards[0].stage = Stage::AfterLaunch;
    malformed.push(m);
    let mut m = extension();
    m.guards[0].require = Requirement::Permission("undeclared".into());
    malformed.push(m);
    let mut m = extension();
    m.device.schema = Some(
        Schema::from_fields(
            "Override",
            [Field::new(
                "enabled",
                "Active",
                FieldKind::Boolean { default: true },
            )],
        )
        .unwrap(),
    );
    m.device.rules.clear();
    m.device.exports = vec!["enabled".into()];
    m.guards.clear();
    malformed.push(m);
    let mut m = extension();
    m.console.links = Some(api::ClientLinks {
        name: "Link".into(),
        scheme: "javascript".into(),
        ..vibeshine_apollo::Apollo.manifest().console.links.unwrap()
    });
    malformed.push(m);
    let mut m = extension();
    m.remember_on.push("not.declared".into());
    malformed.push(m);
    let mut m = extension();
    m.target_key = Some("uuid".into());
    m.query.push("uuid".into());
    malformed.push(m);
    for (index, manifest) in malformed.into_iter().enumerate() {
        assert!(
            crate::client::validation::manifest(&manifest).is_err(),
            "case {index}"
        );
    }

    let make = || {
        let db = Database::new();
        let p = Pairing::open_with_protected(&db.0, &db.1, |_| {}).unwrap();
        (db, p)
    };
    let (_db, p) = make();
    let mut links = extension();
    links.console.links = vibeshine_apollo::Apollo.manifest().console.links;
    assert!(
        p.with_client_extension("links", Declaration(links))
            .is_err()
    );
    let (_db, p) = make();
    let p = p.with_client_extension("studio", example::Studio).unwrap();
    let mut another = extension();
    another.settings = None;
    another.device = Default::default();
    another.guards.clear();
    assert!(
        p.with_client_extension("conflict", Declaration(another))
            .is_err()
    );
    let (_db, p) = make();
    let p = p.with_client_extension("studio", example::Studio).unwrap();
    let mut another = extension();
    another.routes.clear();
    let p = p
        .with_client_extension("fields", Declaration(another))
        .unwrap();
    let controls = p.protocol.console();
    let first = controls["devices"][0]["keys"]["studio_checkin"]
        .as_str()
        .unwrap();
    let second = controls["devices"][1]["keys"]["studio_checkin"]
        .as_str()
        .unwrap();
    assert_ne!(first, second);
    assert!(
        !p.protocol
            .permits(&json!({first:true,second:false}), "studio.checkin")
    );
    assert!(
        p.protocol
            .permits(&json!({first:true,second:true}), "studio.checkin")
    );
    let (_db, p) = make();
    let p = p
        .with_client_protocol(
            "primary",
            Declaration(api::Manifest {
                invitation_proof: Some(api::InvitationProof {
                    field: "oneUse".into(),
                    transcript: api::Transcript::PinSaltPassphrase,
                }),
                ..Default::default()
            }),
        )
        .unwrap();
    let mut other = extension();
    other.query.push("oneuse".into());
    assert!(
        p.with_client_extension("fields", Declaration(other))
            .is_err()
    );
    let (_db, p) = make();
    assert!(
        p.with_client_extension("not.primary", vibeshine_apollo::Apollo)
            .is_err()
    );
}

struct Filter(mpsc::Sender<api::ActionRequest>);
impl Protocol for Filter {
    fn manifest(&self) -> api::Manifest {
        let mut m = extension();
        m.query = vec!["label".into(), "uniqueid".into(), "uuid".into()];
        m
    }
    fn action(&self, request: &api::ActionRequest, logger: &Logger, d: &mut Reply) -> api::Action {
        self.0.send(request.clone()).unwrap();
        match request.fields.get("label").map(String::as_str) {
            Some("paused") => {
                *d = Reply::explained(
                    logger,
                    Warning::new(
                        "Check-in paused",
                        "Outside office hours",
                        "Check-in remains unavailable until the office opens",
                    )
                    .for_operation("client.action", FailureAction::Degrade),
                );
                api::Action::Denied
            }
            Some("unexplained") => d.fulfill(api::Action::Denied),
            _ => d.fulfill(api::Action::Reply("visible".into())),
        }
    }
}

#[test]
fn only_declared_sanitized_fields_reach_actions_and_a_local_refusal_is_not_host_evidence() {
    let db = Database::new();
    let (tx, rx) = mpsc::channel();
    let s = Service::configure(&db, |p| {
        p.with_client_extension("test.filter", Filter(tx)).unwrap()
    });
    let device = Device::new();
    s.pairing.host.trust(&device.cert, None).unwrap();
    save(
        &s,
        &device,
        json!({"studio_checkin":true,"unrelated":true,"do":[{"cmd":"local"}]}),
    );
    let request = |params: &str| get(&s, &device, &format!("{STATUS}?{params}"));
    assert!(request("label=one&label=two").starts_with("HTTP/1.1 400"));
    assert!(request("rikey=never").starts_with("HTTP/1.1 400"));
    assert!(rx.try_recv().is_err());
    let refusal = request("label=paused");
    assert!(
        refusal.starts_with("HTTP/1.1 403") && !refusal.contains("X-Vibeshine-Audit:"),
        "{refusal}"
    );
    assert_eq!(rx.recv().unwrap().fields["label"], "paused");
    assert!(request("label=unexplained").starts_with("HTTP/1.1 500"));
    assert_eq!(rx.recv().unwrap().fields["label"], "unexplained");
    assert!(
        request(
            "label=ok&uniqueid=device123&uuid=12345678-1234-1234-1234-123456789abc&other=private"
        )
        .ends_with("\r\n\r\nvisible")
    );
    let received = rx.recv().unwrap();
    assert_eq!(received.fields.len(), 3);
    assert_eq!(received.fields["uniqueid"], "present");
    assert_eq!(
        received.fields["uuid"],
        "00000000-0000-0000-0000-000000000000"
    );
    assert_eq!(received.fields["label"], "ok");
    assert!(
        !received.attributes.contains_key("do") && !received.attributes.contains_key("unrelated")
    );
    assert!(received.body.is_empty());
}

struct Faulty;
impl Protocol for Faulty {
    fn manifest(&self) -> api::Manifest {
        let mut m = extension();
        m.listen = vec![Stage::BeforeLaunch];
        m.guards.push(Guard {
            stage: Stage::BeforeAction,
            operation: Some("studio.checkin".into()),
            app_id: None,
            require: Requirement::Permission("studio.desktop".into()),
        });
        m
    }
    fn event(&self, _: &Event, _: &Logger, _: &mut Reply) -> Advice {
        panic!("simulate failed worker")
    }
}

struct BrokenListener;
impl Listener for BrokenListener {
    fn event(&self, event: &Event, _: &Logger, d: &mut Reply) -> Advice {
        let advice = Advice {
            require: vec![Requirement::Connected],
        };
        if event.outcome.is_some() {
            d.fulfill(advice)
        } else {
            advice
        }
    }
}

#[test]
fn installed_checks_survive_a_lost_worker_and_failed_or_late_listeners_do_not_block_other_hooks() {
    let db = Database::new();
    let (tx, rx) = mpsc::channel();
    let mut s = Service::configure(&db, |p| {
        p.with_client_extension("sample", Faulty)
            .unwrap()
            .with_client_hooks("test.broken", Stage::ALL, BrokenListener)
            .unwrap()
            .with_client_hooks("test.observer", Stage::ALL, Trace(tx))
            .unwrap()
    });
    s.enable_streaming();
    let guest = Device::new();
    let owner = Device::new();
    for device in [&guest, &owner] {
        s.pairing.host.trust(&device.cert, None).unwrap();
    }
    save(&s, &guest, json!({"studio_checkin":true}));
    save(&s, &owner, json!({"studio_desktop":true}));
    for _ in 0..2 {
        s.assert_denial(&get(&s, &guest, START), ReasonCode::AuthorizationDenied);
        assert!(
            rx.try_iter()
                .any(|e| e.stage == Stage::AfterLaunch && e.outcome == Some(Outcome::Denied))
        );
    }
    assert_raw_denial(
        &s,
        &get(&s, &guest, STATUS),
        ReasonCode::AuthorizationDenied,
    );
    assert!(
        rx.try_iter()
            .any(|e| e.stage == Stage::AfterAction && e.outcome == Some(Outcome::Denied))
    );
    assert_eq!(field(&get(&s, &owner, START), "gamesession"), "1");
    assert!(
        rx.try_iter()
            .any(|e| e.stage == Stage::AfterLaunch && e.outcome == Some(Outcome::Completed))
    );
    assert_eq!(field(&get(&s, &owner, "/cancel"), "cancel"), "1");
}
