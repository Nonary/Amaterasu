//! Test the SDK through the actual HTTP and TLS entry points. This sample
//! is built independently by the SDK workspace and has no host imports.
use super::*;
use serde_json::{Value, json};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use vibeshine_sdk::{
    client::{
        self as api,
        hooks::{Advice, Event, Listener, Outcome, Stage},
    },
    interfaces::Descriptor,
    logging::Logger,
    outcome::Decision as Reply,
};

mod admission;
mod dialect;
mod forks;
#[cfg(target_os = "linux")]
mod menu;
#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "../../../../vibeshine_sdk/examples/client_primary.rs"]
mod orchard;
#[cfg(target_os = "linux")]
mod primary;
#[cfg(target_os = "linux")]
pub(crate) mod probe;
#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "../../tests/fixtures/client-probe.rs"]
mod probe_worker;
#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "../../../../vibeshine_sdk/examples/client_menu.rs"]
mod slate;

mod outcomes;
mod text;
#[allow(dead_code)]
#[path = "../../../../vibeshine_sdk/examples/client_dialect.rs"]
pub(crate) mod workshop;

#[allow(dead_code)]
#[path = "../../../../vibeshine_sdk/examples/client_text.rs"]
mod notes;

#[allow(dead_code)]
#[path = "../../../../vibeshine_sdk/examples/client_extension.rs"]
mod example;

#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
pub(crate) fn install_workshop(pairing: Pairing) -> Pairing {
    #[cfg(target_os = "linux")]
    if let Some(worker) = std::env::var_os("VIBESHINE_TEST_CLIENT_DIALECT") {
        return signed::install_role(pairing, &worker, "example.workshop", None).0;
    }
    pairing
        .with_client_dialect("example.workshop", workshop::Workshop::default())
        .unwrap()
}

#[cfg(target_os = "linux")]
pub(super) fn install_example(pairing: Pairing) -> Pairing {
    let pairing = install_workshop(pairing);
    if let Some(worker) = std::env::var_os("VIBESHINE_TEST_CLIENT_WORKER") {
        return signed::install(pairing, &worker, "example.studio", true).0;
    }
    pairing
        .with_client_extension("example.studio", example::Studio)
        .unwrap()
}

const START: &str = "/launch?appid=1&mode=1280x720x60&localAudioPlayMode=0&rikey=81818181818181818181818181818181&rikeyid=-7";
const STATUS: &str = "/studio/status";

fn get(server: &Service, device: &Device, path: &str) -> String {
    https(
        &server.server,
        &server.pairing.host.cert,
        Some(device),
        path,
    )
}

pub(super) fn save(server: &Service, device: &Device, mut record: Value) {
    // Convenience for fixtures with disjoint local names. Use the keys
    // published by the host, including signed owners' operator scopes.
    let console = server.pairing.protocol.console();
    for section in console["devices"].as_array().unwrap() {
        for (key, name) in section["keys"].as_object().unwrap() {
            if let Some(value) = record.as_object_mut().unwrap().remove(key) {
                record[name.as_str().unwrap()] = value;
            }
        }
    }
    let key = format!(
        "client-settings/{}",
        HEXLOWER.encode(&crate::identity::hash(&[&device.cert]))
    );
    server
        .pairing
        .update_client(
            &device.cert,
            true,
            server.pairing.protocol.grants(&record),
            || {
                server
                    .pairing
                    .host
                    .records
                    .put(&key, record.to_string().as_bytes())
            },
        )
        .unwrap();
}

fn assert_raw_denial(server: &Service, reply: &str, reason: ReasonCode) {
    assert!(
        reply.starts_with("HTTP/1.1 401") || reply.starts_with("HTTP/1.1 403"),
        "{reply}"
    );
    let audit = reply
        .split_once("X-Vibeshine-Audit: ")
        .unwrap()
        .1
        .lines()
        .next()
        .unwrap()
        .parse::<u64>()
        .unwrap();
    let events = server.audit.snapshot().unwrap();
    let event = events.iter().find(|e| e.id.get() == audit).unwrap();
    assert_eq!(event.condition.reason, reason);
    assert_eq!(event.decision, Decision::Reject);
    assert_eq!(event.target.kind(), TargetKind::Request);
}

struct Trace(mpsc::Sender<Event>);
impl Listener for Trace {
    fn event(&self, event: &Event, _: &Logger, d: &mut Reply) -> Advice {
        self.0.send(event.clone()).unwrap();
        d.fulfill(Advice::default())
    }
}

#[test]
fn interleaved_pairing_and_discovery_keep_their_own_request_ids_and_outcomes() {
    use Stage::*;
    use api::operations;
    let db = Database::new();
    let (tx, rx) = mpsc::channel();
    let mut service = Service::configure(&db, |p| {
        p.with_client_hooks("example.observer", Stage::ALL, Trace(tx))
            .unwrap()
    });
    service.enable_streaming();
    let pair = Device::new();
    let member = Device::new();
    service.pairing.host.trust(&member.cert, None).unwrap();
    let server = &service.server;
    let hello = pair.hello("pending");
    thread::scope(|scope| {
        let pending = scope.spawn(|| http(server, &hello));
        let ticket = service
            .approval
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .ticket;
        assert_eq!(
            field(&get(&service, &member, "/serverinfo"), "PairStatus"),
            "1"
        );
        assert!(get(&service, &member, "/applist").contains("Desktop"));
        assert!(service.pairing.submit_pin(ticket, PIN));
        assert_eq!(field(&pending.join().unwrap(), "paired"), "1");
    });
    let events: Vec<_> = rx.try_iter().collect();
    assert_eq!(events.len(), 18);
    assert_eq!(events[3].stage, BeforePair);
    assert_eq!(events[4].stage, BeforeAuth);
    assert_eq!(events[16].stage, AfterPair);
    let mut used = std::collections::BTreeSet::new();
    for (op, start, finish) in [
        (operations::PAIR, BeforePair, AfterPair),
        (operations::DISCOVER, BeforeDiscovery, AfterDiscovery),
        (operations::CATALOG, BeforeCatalog, AfterCatalog),
    ] {
        let group: Vec<_> = events.iter().filter(|e| e.operation == op).collect();
        assert_eq!(
            group.iter().map(|e| e.stage).collect::<Vec<_>>(),
            [
                BeforeAuth,
                AfterAuth,
                BeforeDispatch,
                start,
                finish,
                AfterDispatch
            ]
        );
        assert!(used.insert(group[0].request_id));
        assert!(group.iter().all(|e| e.request_id == group[0].request_id));
        assert!(group[..4].iter().all(|e| e.outcome.is_none()));
        assert!(
            group[4..]
                .iter()
                .all(|e| e.outcome == Some(Outcome::Completed))
        );
        assert!(group[0].device.is_none());
        assert!(
            group[1..]
                .iter()
                .all(|e| e.device.is_some() == (op != operations::PAIR))
        );
    }
    let wire = serde_json::to_string(&events).unwrap();
    assert!(!wire.contains("pending") && !wire.contains(&HEXLOWER.encode(&SALT)));
    assert!(!wire.contains(&HEXLOWER.encode(&pair.cert)));
}

#[test]
fn sdk_extension_and_bundled_protocol_compose_before_auth_through_launch_and_after_action() {
    use Stage::*;
    let db = Database::new();
    let (tx, rx) = mpsc::channel();
    let mut s = Service::configure(&db, |pairing| {
        apollo::install(pairing)
            .with_client_extension("example.studio", example::Studio)
            .unwrap()
            .with_client_hooks("test.trace", Stage::ALL, Trace(tx))
            .unwrap()
    });
    s.enable_streaming();
    let permitted = Device::new();
    let guest = Device::new();
    let stranger = Device::new();
    for d in [&permitted, &guest] {
        s.pairing.host.trust(&d.cert, None).unwrap();
    }
    save(
        &s,
        &permitted,
        json!({"studio_checkin":true,"studio_desktop":true}),
    );
    let controls = s.pairing.protocol.console();
    assert_eq!(controls["devices"].as_array().unwrap().len(), 2);
    assert!(controls["provider"].is_string());
    assert_raw_denial(&s, &http(&s.server, STATUS), ReasonCode::EncryptionRequired);
    assert_raw_denial(
        &s,
        &get(&s, &stranger, STATUS),
        ReasonCode::AuthorizationDenied,
    );
    let unverified = rx.try_iter().collect::<Vec<_>>();
    assert!(
        unverified
            .iter()
            .all(|e| e.device.is_none() && !e.connected)
    );
    assert!(unverified.iter().all(|e| e.stage != BeforeAction));
    assert_raw_denial(
        &s,
        &get(&s, &guest, STATUS),
        ReasonCode::AuthorizationDenied,
    );
    assert!(!rx.try_iter().any(|e| e.stage == BeforeAction));

    assert!(get(&s, &permitted, STATUS).ends_with("\r\n\r\nready"));
    let events = rx.try_iter().collect::<Vec<_>>();
    let device = events[1].device.clone().unwrap();
    let action_id = events[0].request_id;
    assert!(events.iter().all(|e| e.request_id == action_id));
    assert_eq!(
        events.iter().map(|e| e.stage).collect::<Vec<_>>(),
        [
            BeforeAuth,
            AfterAuth,
            BeforeDispatch,
            BeforeAction,
            AfterAction,
            AfterDispatch
        ]
    );
    assert!(events[0].device.is_none());
    assert!(
        events[1..]
            .iter()
            .all(|e| e.device.as_ref() == Some(&device) && e.encrypted)
    );
    assert!(events.iter().all(|e| e.operation == "studio.checkin"));
    assert_eq!(events[4].outcome, Some(Outcome::Completed));
    let registry = s.pairing.plugin_settings();
    let settings = serde_json::to_value(registry.catalog().unwrap()).unwrap();
    let item = settings
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == "example.studio")
        .unwrap();
    registry
        .save(
            "example.studio",
            item["revision"].as_u64().unwrap(),
            [("ready".into(), false.into())].into(),
        )
        .unwrap();
    assert!(get(&s, &permitted, STATUS).ends_with("\r\n\r\naway"));
    assert!(
        get(
            &s,
            &permitted,
            "/applist?devicename=Tablet&uniqueid=aaa&uuid=22d2b452-c6e5-4dc0-823c-5470b348939f"
        )
        .contains(vibeshine_apollo::DESKTOP_UUID)
    );
    let _ = rx.try_iter().count();
    let denied = get(&s, &guest, START);
    s.assert_denial(&denied, ReasonCode::AuthorizationDenied);
    let events = rx.try_iter().collect::<Vec<_>>();
    assert_eq!(
        events.iter().map(|e| e.stage).collect::<Vec<_>>(),
        [
            BeforeAuth,
            AfterAuth,
            BeforeDispatch,
            BeforeLaunch,
            AfterLaunch,
            AfterDispatch
        ]
    );
    assert_ne!(events[0].request_id, action_id);
    assert!(events.iter().all(|e| e.request_id == events[0].request_id));
    assert_eq!(events[3].app_id, Some(1));
    assert_eq!(events[4].outcome, Some(Outcome::Denied));
    assert!(!serde_json::to_string(&events).unwrap().contains("81818181"));
    assert_eq!(field(&get(&s, &permitted, START), "gamesession"), "1");
    let launch = rx.try_iter().collect::<Vec<_>>();
    assert_eq!(launch[4].outcome, Some(Outcome::Completed));
    assert_eq!(field(&get(&s, &permitted, "/cancel"), "cancel"), "1");
    let cancel = rx.try_iter().collect::<Vec<_>>();
    assert_eq!(
        cancel.iter().map(|e| e.stage).collect::<Vec<_>>(),
        [
            BeforeAuth,
            AfterAuth,
            BeforeDispatch,
            BeforeCancel,
            AfterCancel,
            AfterDispatch
        ]
    );
    assert_ne!(cancel[0].request_id, launch[0].request_id);
    assert!(cancel.iter().all(|e| e.request_id == cancel[0].request_id && e.operation == api::operations::CANCEL));
    assert_eq!(cancel[3].app_id, Some(1));
    assert_eq!(cancel[4].outcome, Some(Outcome::Completed));
    save(
        &s,
        &permitted,
        json!({"studio_checkin":false,"studio_desktop":true}),
    );
    assert_raw_denial(
        &s,
        &get(&s, &permitted, STATUS),
        ReasonCode::AuthorizationDenied,
    );
    assert_eq!(
        field(&get(&s, &permitted, "/serverinfo"), "PairStatus"),
        "1"
    );
}

#[test]
fn no_plugin_and_an_alternative_primary_keep_host_identity_and_ordinary_streaming() {
    for alternate in [false, true] {
        let db = Database::new();
        let mut s = Service::configure(&db, |p| {
            if alternate {
                p.with_client_protocol("example.studio", example::Studio)
                    .unwrap()
            } else {
                p
            }
        });
        s.enable_streaming();
        let device = Device::new();
        s.pairing.host.trust(&device.cert, None).unwrap();
        let info = get(
            &s,
            &device,
            "/serverinfo?devicename=Tablet&uniqueid=aaa&uuid=22d2b452-c6e5-4dc0-823c-5470b348939f",
        );
        assert_eq!(field(&info, "uniqueid"), s.pairing.host.id);
        assert_eq!(info.contains("<StudioReady>true</StudioReady>"), alternate);
        assert!(!info.contains("<Permission>"));
        assert!(
            s.pairing
                .protocol
                .route(&api::Source::Get("/actions/clipboard".into()))
                .is_none()
        );
        assert!(s.pairing.protocol.invite("demo", None).is_err());
        if alternate {
            s.assert_denial(&get(&s, &device, START), ReasonCode::AuthorizationDenied);
            save(&s, &device, json!({"studio_desktop":true}));
        }
        assert_eq!(field(&get(&s, &device, START), "gamesession"), "1");
        assert_eq!(field(&get(&s, &device, "/cancel"), "cancel"), "1");
    }
}

struct Gate {
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
    first: AtomicBool,
}
impl Listener for Gate {
    fn event(&self, _: &Event, _: &Logger, decision: &mut Reply) -> Advice {
        if self.first.swap(false, Ordering::AcqRel) {
            self.entered.send(()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(2))
                .unwrap();
        }
        decision.fulfill(Advice::default())
    }
}

#[test]
fn revocation_during_before_launch_is_visible_before_a_reservation_is_published() {
    let db = Database::new();
    let (entered, ready) = mpsc::channel();
    let (resume, release) = mpsc::channel();
    let mut s = Service::configure(&db, |pairing| {
        apollo::install(pairing)
            .with_client_hooks(
                "test.gate",
                &[Stage::BeforeLaunch],
                Gate {
                    entered,
                    release: Mutex::new(release),
                    first: AtomicBool::new(true),
                },
            )
            .unwrap()
    });
    s.enable_streaming();
    let device = Device::new();
    let independent = Device::new();
    for d in [&device, &independent] {
        s.pairing.host.trust(&d.cert, None).unwrap();
    }
    thread::scope(|scope| {
        let call = scope.spawn(|| https(&s.server, &s.pairing.host.cert, Some(&device), START));
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        save(&s, &device, json!({"perm":vibeshine_apollo::LIST}));
        resume.send(()).unwrap();
        let response = call.join().unwrap();
        assert!(response.contains("AUTHORIZATION_DENIED"), "{response}");
    });
    assert_eq!(field(&get(&s, &independent, START), "gamesession"), "1");
    assert_eq!(field(&get(&s, &independent, "/cancel"), "cancel"), "1");
}

struct Relay(Arc<AtomicUsize>);
impl api::Protocol for Relay {
    fn manifest(&self) -> api::Manifest {
        api::Manifest {
            routes: vec![api::Route {
                source: api::Source::Post("/relay".into()),
                operation: "relay.accept".into(),
                max_body: api::MAX_BODY,
                scope: api::Scope::Paired,
                target: api::Target::Service {
                    interface: vibeshine_sdk::interfaces::Requirement::new("example.sink", 1, 1),
                    operation: "store".into(),
                },
            }],
            ..Default::default()
        }
    }
    fn action(
        &self,
        request: &api::ActionRequest,
        _: &Logger,
        decision: &mut Reply,
    ) -> api::Action {
        assert!(request.body.is_empty());
        assert!(request.size > api::MAX_INLINE);
        self.0.fetch_add(1, Ordering::Relaxed);
        decision.fulfill(api::Action::Forward)
    }
}

struct Sink {
    calls: mpsc::Sender<Vec<u8>>,
    major: u16,
}
impl api::Service for Sink {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: "example.sink".into(),
            major: self.major,
            minor: 1,
            client_crate: None,
            operations: vec!["store".into()],
        }
    }
    fn invoke(
        &self,
        request: api::Invocation<'_>,
        _: &Logger,
        d: &mut Reply,
    ) -> Result<String, api::ServiceError> {
        assert_eq!(request.caller, "test.relay");
        assert_eq!(request.operation, "store");
        self.calls.send(request.body.to_owned()).unwrap();
        d.fulfill(Ok("stored".into()))
    }
}

#[test]
fn only_the_exact_operator_grant_can_forward_an_opaque_body_once() {
    for (owner, major, granted) in [
        ("test.other", 1, false),
        ("test.relay", 2, false),
        ("test.relay", 1, true),
    ] {
        let db = Database::new();
        let (tx, rx) = mpsc::channel();
        let calls = Arc::new(AtomicUsize::new(0));
        let s = Service::configure(&db, |p| {
            p.with_client_extension("test.relay", Relay(calls.clone()))
                .unwrap()
                .with_client_extension("test.other", example::Studio)
                .unwrap()
                .with_client_service(
                    Sink { calls: tx, major },
                    [api::ServiceGrant::new(owner, &["store"])],
                )
                .unwrap()
        });
        let device = Device::new();
        s.pairing.host.trust(&device.cert, None).unwrap();
        let body = vec![b'Z'; api::MAX_INLINE + 21];
        let mut request = format!(
            "POST /relay HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        request.extend_from_slice(&body);
        let reply = thread::scope(|scope| {
            let task = scope.spawn(|| s.server.serve_https().unwrap());
            let bytes = request_tls(
                s.server.https_addr(),
                &s.pairing.host.cert,
                Some(&device),
                &request,
            );
            task.join().unwrap();
            String::from_utf8(bytes).unwrap()
        });
        if granted {
            assert!(reply.ends_with("\r\n\r\nstored"));
            assert_eq!(rx.try_recv().unwrap(), body);
        } else {
            assert_raw_denial(&s, &reply, ReasonCode::AuthorizationDenied);
        }
        assert_eq!(calls.load(Ordering::Relaxed), usize::from(granted));
        assert!(rx.try_recv().is_err());
    }
}

#[cfg(target_os = "linux")]
pub(super) mod signed {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use std::{ffi::OsStr, fs, path::Path};
    use vibeshine_module_state::{VerifiedModule, package_worker, session_config, signing_message};

    struct Temporary(PathBuf);
    impl Drop for Temporary {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn package(worker: &OsStr, id: &str) -> Temporary {
        let mut nonce = [0; 16];
        rand::fill(&mut nonce).unwrap();
        let dir = std::env::temp_dir().join(format!("client-test-{}", HEXLOWER.encode(&nonce)));
        fs::create_dir(&dir).unwrap();
        let artifact = package_worker(
            VerifiedModule::read_artifact(Path::new(worker)).unwrap(),
            br#"{"version":1,"drivers":[],"reuse":"after_process_exit"}"#,
        )
        .unwrap();
        let key = SigningKey::from_bytes(&[43; 32]);
        fs::write(
            dir.join("plugin.pem"),
            key.verifying_key()
                .to_public_key_pem(Default::default())
                .unwrap(),
        )
        .unwrap();
        fs::write(
            dir.join("plugin.sig"),
            key.sign(&signing_message(id, &artifact).unwrap())
                .to_bytes(),
        )
        .unwrap();
        fs::write(dir.join("worker"), artifact).unwrap();
        Temporary(dir)
    }

    /// Paired request handlers can overlap even on a single protocol.
    /// Collect all responses so no failed assertion interrupts another wire.
    fn burst(run: impl Fn() -> String + Sync) -> Vec<String> {
        const COUNT: usize = 6;
        let start = std::sync::Barrier::new(COUNT);
        thread::scope(|scope| {
            let calls: Vec<_> = (0..COUNT)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        run()
                    })
                })
                .collect();
            calls.into_iter().map(|call| call.join().unwrap()).collect()
        })
    }

    fn configured(worker: &OsStr, id: &str) -> Temporary {
        let temp = package(worker, id);
        let path = temp.0.join("client.json");
        let graph = json!({"providers":[{"package":{"id":id,"pinned_key":"plugin.pem",
            "signature":"plugin.sig","executable":"worker"},"interface":api::INTERFACE,"major":api::MAJOR}]});
        fs::write(path, graph.to_string()).unwrap();
        temp
    }

    #[test]
    #[ignore = "requires the host test binary built with no default features and packaged SDK workers"]
    fn unbundled_distribution_selects_signed_protocols_by_configuration() {
        let host = std::env::var_os("VIBESHINE_TEST_MINIMAL_HOST").unwrap();
        let graph = |variable: &str, id: &str| configured(&std::env::var_os(variable).unwrap(), id);
        let slate = graph("VIBESHINE_TEST_CLIENT_MENU", "example.slate");
        let workshop = graph("VIBESHINE_TEST_CLIENT_DIALECT", "example.workshop");
        let orchard = graph("VIBESHINE_TEST_CLIENT_PRIMARY", "example.orchard");
        let apollo = graph("VIBESHINE_TEST_APOLLO_WORKER", "example.apollo");
        for (config, expected, absent) in [
            (
                &orchard,
                "<OrchardVersion>1</OrchardVersion>",
                "<Permission>",
            ),
            (&apollo, "<Permission>0</Permission>", "<OrchardVersion>"),
        ] {
            let result=std::process::Command::new(&host)
                .args(["--ignored","--exact","tests::configured_client_discovery","--nocapture"])
                .env("VIBESHINE_TEST_DATABASE",config.0.join("test.sqlite"))
                .env("VIBESHINE_TEST_DISCOVERY","/serverinfo?uniqueid=aaa&devicename=Tablet&uuid=22d2b452-c6e5-4dc0-823c-5470b348939f")
                .env("VIBESHINE_CLIENT_PROTOCOL",config.0.join("client.json"))
                .env("VIBESHINE_CLIENT_DIALECTS",workshop.0.join("client.json"))
                .env("VIBESHINE_SESSION_MENU",slate.0.join("client.json"))
                .env_remove("VIBESHINE_CLIENT_EXTENSIONS")
                .env_remove("VIBESHINE_DESKTOP_TEXT_GRANTS")
                .env_remove("VIBESHINE_SESSION_HOOKS")
                .output().unwrap();
            let reply = String::from_utf8(result.stdout).unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            assert!(
                reply.contains(expected) && !reply.contains(absent),
                "{reply}"
            );
            assert!(
                reply.contains("<WorkshopVersion>1</WorkshopVersion>")
                    && reply.contains("<SlateVersion>1</SlateVersion>"),
                "{reply}"
            );
        }
    }

    #[test]
    #[ignore = "requires the separately built SDK client_listener example"]
    fn signed_hook_alone_can_request_encrypted_discovery_before_authentication() {
        let worker = std::env::var_os("VIBESHINE_TEST_CLIENT_LISTENER").unwrap();
        let dir = package(&worker, "example.discovery");
        let config = dir.0.join("hooks.json");
        fs::write(
            &config,
            include_bytes!("../../../../vibeshine_sdk/examples/client_listener.json"),
        )
        .unwrap();
        let db = Database::new();
        let mut s = Service::configure(&db, |p| {
            let network = NetworkHost::new(
                Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
                Arc::new(StderrEmergencyLog),
            );
            // A worker belongs to the host, even when a short-lived setup
            // thread registers it and returns before the first request.
            thread::spawn(move || p.with_session_workers(&config, network))
                .join()
                .unwrap()
        });
        assert!(s.pairing.protocol.hooks.enabled());
        assert!(s.pairing.protocol.console()["provider"].is_null());
        s.enable_streaming();
        let device = Device::new();
        s.pairing.host.trust(&device.cert, None).unwrap();
        let server = &s.server;
        for reply in burst(|| http(server, "/serverinfo")) {
            s.assert_denial(&reply, ReasonCode::EncryptionRequired);
        }
        assert_eq!(field(&get(&s, &device, "/serverinfo"), "PairStatus"), "1");
        assert_eq!(field(&get(&s, &device, START), "gamesession"), "1");
        assert_eq!(field(&get(&s, &device, "/cancel"), "cancel"), "1");
    }

    #[test]
    #[ignore = "requires the separately built SDK client_text example"]
    fn signed_text_extension_runs_without_a_primary() {
        let worker = std::env::var_os("VIBESHINE_TEST_CLIENT_TEXT").unwrap();
        text::exercise(
            |p| install(p, &worker, "example.notes", true),
            text::Memory::default(),
        );
    }

    #[test]
    #[ignore = "requires the separately built SDK client_profiles and profiles_store workers"]
    fn signed_profiles_use_a_peer_worker_and_persist_only_granted_writes() {
        let client = package(
            &std::env::var_os("VIBESHINE_TEST_CLIENT_PROFILES").unwrap(),
            "example.preferences",
        );
        let store = package(
            &std::env::var_os("VIBESHINE_TEST_PROFILES_STORE").unwrap(),
            "example.store",
        );
        fs::rename(&store.0, client.0.join("store")).unwrap();
        let config = client.0.join("client.json");
        let db = Database::new();
        let start = |read_only: bool| {
            let mut graph: Value = serde_json::from_str(include_str!(
                "../../../../vibeshine_sdk/examples/client_profiles.json"
            ))
            .unwrap();
            if read_only {
                graph["providers"][0]["access"]["grants"]
                    .as_array_mut()
                    .unwrap()
                    .truncate(1);
            }
            fs::write(&config, graph.to_string()).unwrap();
            Service::configure(&db, |p| {
                let network = NetworkHost::new(
                    Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
                    Arc::new(StderrEmergencyLog),
                );
                p.with_client_extension_workers(&config, network).unwrap()
            })
        };
        let a = Device::new();
        let b = Device::new();
        const PATH: &str = "/preferences/playback";
        let put = |s: &Service, value: &str| {
            dialect::exchange(
                s,
                &a,
                &format!(
                    "PUT {PATH} HTTP/1.1\r\nContent-Length: {}\r\n\r\n\"{value}\"",
                    value.len() + 2
                ),
            )
        };
        {
            let server = start(false);
            for device in [&a, &b] {
                server.pairing.host.trust(&device.cert, None).unwrap();
                assert_raw_denial(
                    &server,
                    &get(&server, device, PATH),
                    ReasonCode::AuthorizationDenied,
                );
                save(&server, device, json!({"preferences":true}));
            }
            assert!(put(&server, "unknown").starts_with("HTTP/1.1 400"));
            assert!(put(&server, "motion").ends_with(r#"{"preset":"motion"}"#));
            assert!(get(&server, &b, PATH).ends_with(r#"{"preset":null}"#));
        }
        {
            let server = start(true);
            assert!(get(&server, &a, PATH).ends_with(r#"{"preset":"motion"}"#));
            assert!(put(&server, "detail").starts_with("HTTP/1.1 500"));
            assert!(get(&server, &a, PATH).ends_with(r#"{"preset":"motion"}"#));
            assert!(get(&server, &b, PATH).ends_with(r#"{"preset":null}"#));
        }
        let server = start(false);
        assert!(put(&server, "detail").ends_with(r#"{"preset":"detail"}"#));
        assert!(get(&server, &a, PATH).ends_with(r#"{"preset":"detail"}"#));
    }

    /// Package the separately built executable. No core test code is
    /// linked into the worker, and loading uses the production verifier.
    pub(in crate::tests) fn install(
        pairing: Pairing,
        worker: &OsStr,
        id: &str,
        addon: bool,
    ) -> (Pairing, String) {
        install_role(pairing, worker, id, Some(addon))
    }

    pub(super) fn install_menu(pairing: Pairing, worker: &OsStr, id: &str) -> Pairing {
        let temp = configured(worker, id);
        let network = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        pairing
            .with_session_menu_workers(&temp.0.join("client.json"), network)
            .unwrap()
    }

    pub(super) fn install_role(
        pairing: Pairing,
        worker: &OsStr,
        id: &str,
        addon: Option<bool>,
    ) -> (Pairing, String) {
        let _temp = configured(worker, id);
        let dir = &_temp.0;
        let path = dir.join("client.json");
        let network = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        let graph =
            session_config::load(&path, pairing.plugin_settings().clone(), network).unwrap();
        let owner = graph
            .provider_owner(api::INTERFACE, api::MAJOR)
            .unwrap()
            .to_owned();
        assert!(owner.starts_with("publisher:") && owner.ends_with(id));
        let pairing = match addon {
            Some(true) => pairing.with_client_extension_interfaces(graph),
            Some(false) => pairing.with_client_interfaces(graph),
            None => pairing.with_client_dialect_interfaces(graph),
        }
        .unwrap();
        (pairing, owner)
    }

    #[test]
    #[ignore = "requires the separately built SDK dialect example and signed default worker"]
    fn independent_signed_dialect_uses_the_normal_console_and_paired_api() {
        let worker = std::env::var_os("VIBESHINE_TEST_CLIENT_DIALECT").unwrap();
        assert!(std::env::var_os("VIBESHINE_TEST_APOLLO_WORKER").is_some());
        dialect::exercise(|p| install_role(p, &worker, "example.workshop", None).0);
    }

    #[test]
    #[ignore = "requires the separately built SDK client_extension example and signed protocol worker"]
    fn independent_signed_worker_owns_discovery_then_composes_with_signed_apollo() {
        let worker = std::env::var_os("VIBESHINE_TEST_CLIENT_WORKER").unwrap();
        assert!(std::env::var_os("VIBESHINE_TEST_APOLLO_WORKER").is_some());
        for addon in [false, true] {
            let db = Database::new();
            let mut s = Service::configure(&db, |pairing| {
                let pairing = if addon {
                    apollo::install(pairing)
                } else {
                    pairing
                };
                install(pairing, &worker, "example.studio", addon).0
            });
            s.enable_streaming();
            let device = Device::new();
            s.pairing.host.trust(&device.cert, None).unwrap();
            let info = get(
                &s,
                &device,
                "/serverinfo?devicename=Tablet&uniqueid=aaa&uuid=22d2b452-c6e5-4dc0-823c-5470b348939f",
            );
            assert_eq!(
                info.contains("<StudioReady>true</StudioReady>"),
                !addon,
                "{info}"
            );
            assert_eq!(info.contains("<Permission>"), addon, "{info}");
            assert_raw_denial(
                &s,
                &get(&s, &device, STATUS),
                ReasonCode::AuthorizationDenied,
            );
            s.assert_denial(&get(&s, &device, START), ReasonCode::AuthorizationDenied);
            save(
                &s,
                &device,
                json!({"studio_checkin":true,"studio_desktop":true}),
            );
            let server = &s.server;
            let cert = &s.pairing.host.cert;
            for reply in burst(|| https(server, cert, Some(&device), STATUS)) {
                assert!(reply.ends_with("\r\n\r\nready"), "{reply}");
            }
            assert_eq!(field(&get(&s, &device, START), "gamesession"), "1");
            assert_eq!(field(&get(&s, &device, "/cancel"), "cancel"), "1");
        }
    }
}
