//! Two clients of one desktop adapter, without a primary client protocol.
use super::*;
use api::{Protocol, ServiceGrant, Source};
use streaming_redirection::clipboard::{Clipboard, READ, TextAction, TextService, WRITE};
use vibeshine_sdk::stream::ProviderResult;

#[derive(Default)]
pub(super) struct Memory(Mutex<String>);

impl Clipboard for Memory {
    fn available(&self) -> bool {
        true
    }

    fn transfer(&self, action: TextAction<'_>) -> ProviderResult<String> {
        let mut text = self.0.lock().unwrap();
        match action {
            TextAction::Read => Ok(text.clone()),
            TextAction::Write(value) => {
                *text = value.into();
                Ok(String::new())
            }
        }
    }
}

// A different extension declares both imports. Its service grant allows
// only reads, even when the installed Notes provider may write.
struct Preview;
impl Protocol for Preview {
    fn manifest(&self) -> api::Manifest {
        let mut routes = notes::Notes.manifest().routes;
        for route in &mut routes {
            route.operation = format!("preview.{}", route.operation);
            route.source = match route.source {
                Source::Get(_) => Source::Get("/preview/text".into()),
                Source::Post(_) => Source::Post("/preview/text".into()),
                _ => unreachable!(),
            }
        }
        api::Manifest {
            routes,
            ..Default::default()
        }
    }
}

fn post(server: &Service, device: &Device, path: &str, content: &str) -> String {
    post_to(
        &server.server,
        &server.pairing.host.cert,
        device,
        path,
        content,
    )
}

fn post_to(
    wire: &PairingService,
    pin: &CertificateDer<'static>,
    device: &Device,
    path: &str,
    content: &str,
) -> String {
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{content}",
        content.len()
    );
    thread::scope(|scope| {
        let task = scope.spawn(|| wire.serve_https().unwrap());
        let reply = request_tls(wire.https_addr(), pin, Some(device), request.as_bytes());
        task.join().unwrap();
        String::from_utf8(reply).unwrap()
    })
}

pub(super) fn exercise(
    install: impl FnOnce(Pairing) -> (Pairing, String),
    desktop: impl Clipboard + 'static,
) {
    let db = Database::new();
    let mut server = Service::configure(&db, |p| {
        let (p, notes) = install(p);
        p.with_client_extension("example.preview", Preview)
            .unwrap()
            .with_client_service(
                TextService(desktop),
                [
                    ServiceGrant::new(notes, &[WRITE]),
                    ServiceGrant::new("example.preview", &[READ]),
                ],
            )
            .unwrap()
    });
    assert!(server.pairing.protocol.console()["provider"].is_null());
    server.enable_streaming();
    let device = Device::new();
    server.pairing.host.trust(&device.cert, None).unwrap();
    let send = |content| post(&server, &device, "/notes/text", content);
    let preview = || get(&server, &device, "/preview/text");
    let deny = |reply: String| assert_raw_denial(&server, &reply, ReasonCode::AuthorizationDenied);
    assert_eq!(field(&get(&server, &device, START), "gamesession"), "1");
    let session = server
        .server
        .handler
        .sessions
        .as_ref()
        .unwrap()
        .connect_fixture();
    deny(send("not enabled"));
    save(
        &server,
        &device,
        json!({"write_text":true,"read_text":true}),
    );
    let note = "Hello 日本語 🎮\r\n".repeat(512);
    assert!(note.len() > api::MAX_INLINE);
    assert!(send(&note).starts_with("HTTP/1.1 200"));
    deny(get(&server, &device, "/notes/text"));
    deny(post(&server, &device, "/preview/text", "no grant"));
    assert_eq!(preview().split_once("\r\n\r\n").unwrap().1, note);
    save(&server, &device, json!({"write_text":false}));
    deny(send("revoked"));
    assert_eq!(preview().split_once("\r\n\r\n").unwrap().1, note);
    save(&server, &device, json!({"write_text":true}));
    assert!(send("").starts_with("HTTP/1.1 200"));
    session.pause();
    deny(send("paused"));
    deny(preview());
    assert_eq!(field(&get(&server, &device, "/cancel"), "cancel"), "1");
}

fn native(p: Pairing) -> (Pairing, String) {
    let owner = "example.notes";
    (
        p.with_client_extension(owner, notes::Notes).unwrap(),
        owner.into(),
    )
}

#[test]
fn separate_grants_share_one_service_without_a_primary() {
    exercise(native, Memory::default());
}

#[test]
fn availability_checks_the_service_grant_and_readiness_without_using_the_resource() {
    struct Status;
    impl Protocol for Status {
        fn manifest(&self) -> api::Manifest {
            let mut m = notes::Notes.manifest();
            m.routes.push(api::Route {
                source: Source::Get("/notes/status".into()),
                operation: "notes.status".into(),
                target: api::Target::Availability,
                scope: api::Scope::Paired,
                max_body: 0,
            });
            m.device.rules.push(api::Rule {
                operation: "notes.status".into(),
                field: "read_text".into(),
                require: api::Check::Equals(true.into()),
            });
            m
        }
        fn action(&self, r: &api::ActionRequest, _: &Logger, d: &mut Reply) -> api::Action {
            d.fulfill(api::Action::Reply(
                r.available.iter().cloned().collect::<Vec<_>>().join(","),
            ))
        }
    }
    #[derive(Default)]
    struct Resource {
        ready: AtomicBool,
        transfers: AtomicUsize,
    }
    struct Backend(Arc<Resource>);
    impl Clipboard for Backend {
        fn available(&self) -> bool {
            self.0.ready.load(Ordering::Relaxed)
        }
        fn transfer(&self, _: TextAction<'_>) -> ProviderResult<String> {
            self.0.transfers.fetch_add(1, Ordering::Relaxed);
            Ok("private content".into())
        }
    }
    let db = Database::new();
    let state = Arc::new(Resource::default());
    let mut s = Service::minimal(&db, |p| {
        p.with_client_extension("example.status", Status)
            .unwrap()
            .with_client_service(
                TextService(Backend(state.clone())),
                [ServiceGrant::new("example.status", &[READ])],
            )
            .unwrap()
    });
    s.enable_streaming();
    let device = Device::new();
    s.pairing.host.trust(&device.cert, None).unwrap();
    save(&s, &device, json!({"write_text":true,"read_text":true}));
    for ready in [false, true, false] {
        state.ready.store(ready, Ordering::Relaxed);
        let reply = get(&s, &device, "/notes/status");
        assert!(
            reply.starts_with("HTTP/1.1 200") && reply.contains("notes.status"),
            "{reply}"
        );
        assert_eq!(reply.contains("notes.read"), ready);
        assert!(!reply.contains("notes.write"));
        assert_eq!(state.transfers.load(Ordering::Relaxed), 0);
    }
}

struct SlowReader {
    started: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
    writes: mpsc::Sender<String>,
}
impl Clipboard for SlowReader {
    fn available(&self) -> bool {
        true
    }
    fn transfer(&self, action: TextAction<'_>) -> ProviderResult<String> {
        match action {
            TextAction::Read => {
                self.started.send(()).unwrap();
                self.release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap();
                Ok("previous".into())
            }
            TextAction::Write(text) => {
                self.writes.send(text.into()).unwrap();
                Ok(String::new())
            }
        }
    }
}

#[test]
fn overlapping_service_calls_use_the_latest_permission_before_each_effect() {
    let db = Database::new();
    let (started, reading) = mpsc::channel();
    let (resume, release) = mpsc::channel();
    let (writes, written) = mpsc::channel();
    let (events, stages) = mpsc::channel();
    let mut s = Service::configure(&db, |p| {
        let (p, notes) = native(p);
        p.with_client_extension("example.preview", Preview)
            .unwrap()
            .with_client_service(
                TextService(SlowReader {
                    started,
                    release: Mutex::new(release),
                    writes,
                }),
                [
                    ServiceGrant::new(notes, &[WRITE]),
                    ServiceGrant::new("example.preview", &[READ]),
                ],
            )
            .unwrap()
            .with_client_hooks(
                "test.trace",
                &[Stage::BeforeAction, Stage::AfterAction],
                Trace(events),
            )
            .unwrap()
    });
    s.enable_streaming();
    let d = Device::new();
    s.pairing.host.trust(&d.cert, None).unwrap();
    save(&s, &d, json!({"write_text":true}));
    assert_eq!(field(&get(&s, &d, START), "gamesession"), "1");
    let connection = s
        .server
        .handler
        .sessions
        .as_ref()
        .unwrap()
        .connect_fixture();
    let wire = &s.server;
    let pin = &s.pairing.host.cert;
    for revoke in [false, true] {
        thread::scope(|scope| {
            let read = scope.spawn(|| https(wire, pin, Some(&d), "/preview/text"));
            reading.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(
                stages
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .operation,
                "preview.notes.read"
            );
            let write = scope.spawn(|| post_to(wire, pin, &d, "/notes/text", "once"));
            assert_eq!(
                stages
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .operation,
                "notes.write"
            );
            // Neither request should complete before the service is free.
            let early = stages.recv_timeout(Duration::from_millis(100));
            if revoke {
                save(&s, &d, json!({"write_text":false}));
            }
            resume.send(()).unwrap();
            let (before, after) = (read.join().unwrap(), write.join().unwrap());
            assert!(early.is_err(), "premature result: {after}");
            if revoke {
                assert_raw_denial(&s, &before, ReasonCode::AuthorizationDenied);
                assert_raw_denial(&s, &after, ReasonCode::AuthorizationDenied);
            } else {
                assert!(before.ends_with("\r\n\r\nprevious"), "{before}");
                assert!(after.starts_with("HTTP/1.1 200"), "{after}");
                assert_eq!(written.try_recv().unwrap(), "once");
            }
            assert!(written.try_recv().is_err());
            assert_eq!(stages.try_iter().count(), 2);
        });
    }
    save(&s, &d, json!({"write_text":true}));
    assert!(post(&s, &d, "/notes/text", "recovered").starts_with("HTTP/1.1 200"));
    assert_eq!(written.try_recv().unwrap(), "recovered");
    assert!(written.try_recv().is_err());
    connection.pause();
    assert_eq!(field(&get(&s, &d, "/cancel"), "cancel"), "1");
}

#[test]
fn service_configuration_rejects_unknown_owners_methods_and_duplicate_grants() {
    let grant = || ServiceGrant::new("example.notes", &[READ]);
    for grants in [
        vec![],
        vec![ServiceGrant::new("missing", &[READ])],
        vec![ServiceGrant::new("example.notes", &[])],
        vec![ServiceGrant::new("example.notes", &["unknown"])],
        vec![grant(), grant()],
    ] {
        let db = Database::new();
        let p = Pairing::open_with_protected(&db.0, &db.1, |_| {}).unwrap();
        assert!(
            native(p)
                .0
                .with_client_service(TextService(Memory::default()), grants)
                .is_err()
        );
    }
    let db = Database::new();
    let p = Pairing::open_with_protected(&db.0, &db.1, |_| {}).unwrap();
    let p = native(p)
        .0
        .with_client_service(TextService(Memory::default()), [grant()])
        .unwrap();
    assert!(
        p.with_client_service(TextService(Memory::default()), [grant()])
            .is_err()
    );
}

#[test]
#[ignore = "writes only to a disposable desktop clipboard"]
fn notes_uses_the_separate_desktop_clipboard() {
    assert_eq!(
        std::env::var("VIBESHINE_DISPOSABLE_CLIPBOARD").as_deref(),
        Ok("1")
    );
    #[cfg(target_os = "linux")]
    if let Some(worker) = std::env::var_os("VIBESHINE_TEST_CLIENT_TEXT") {
        return exercise(
            |p| signed::install(p, &worker, "example.notes", true),
            streaming_redirection::clipboard::Desktop,
        );
    }
    exercise(native, streaming_redirection::clipboard::Desktop);
}
