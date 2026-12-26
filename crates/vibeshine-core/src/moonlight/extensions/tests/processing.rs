//! Signed worker through the real broker and session assembly. Nothing in
//! this fixture injects input, opens a sound device, or starts a game.
use super::*;
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use std::{fs, num::NonZeroUsize, path::PathBuf};
use vibeshine::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog};
use vibeshine_module_state::{
    VerifiedModule, package_worker,
    permissions::{self, Action, Review, Status},
    session_config, signing_message,
};

const GRAPH: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../sdk/host/examples/session_processing.json"
));
const MANIFEST: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../sdk/host/examples/session_processing.manifest.json"
));
const ALL: &[&str] = &["audio_plan", "input_plan", "gamepad_plan", "launch_plan"];

struct Package(PathBuf);
impl Drop for Package {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Signed {
    pairing: Pairing,
    review: Review,
    files: Package,
    _db: crate::tests::Database,
}

fn decide(pairing: &Pairing, r: &Review, action: Action, names: &[&str]) -> Review {
    let optional = r
        .request
        .optional
        .iter()
        .filter(|item| names.contains(&item.operation.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(optional.len(), names.len());
    permissions::decide(
        &pairing.host.database,
        permissions::Decision {
            owner: r.owner.clone(),
            scope: r.scope.clone(),
            artifact: r.artifact.clone(),
            revision: r.revision,
            action,
            optional,
        },
    )
    .unwrap()
}

impl Signed {
    fn install(names: &[&str], slots: u16) -> Self {
        let worker = PathBuf::from(
            std::env::var_os("VIBESHINE_TEST_PROCESSING_WORKER")
                .expect("missing standalone SDK example"),
        );
        let (db, pairing) = crate::tests::moonlight_pairing_fixture();
        let pairing = Arc::into_inner(pairing).unwrap();
        let root = db.0.with_extension("processing");
        fs::create_dir(&root).unwrap();
        let files = Package(root.clone());
        let key = SigningKey::from_bytes(&[63; 32]);
        let package =
            package_worker(VerifiedModule::read_artifact(&worker).unwrap(), MANIFEST).unwrap();
        fs::write(
            root.join("plugin.pem"),
            key.verifying_key()
                .to_public_key_pem(Default::default())
                .unwrap(),
        )
        .unwrap();
        fs::write(
            root.join("plugin.sig"),
            key.sign(&signing_message("example.processing", &package).unwrap())
                .to_bytes(),
        )
        .unwrap();
        fs::write(root.join("worker"), package).unwrap();
        let mut graph: serde_json::Value = serde_json::from_str(GRAPH).unwrap();
        graph["processing"]["gamepad_slots"] = slots.into();
        let path = root.join("session.json");
        fs::write(&path, serde_json::to_vec(&graph).unwrap()).unwrap();
        let store = &pairing.host.database;
        let pending = session_config::review(store, &path).unwrap().remove(0);
        assert_eq!(pending.status, Status::Pending);
        assert!(pending.scope.contains("processing apps [42]"));
        if slots == 1 {
            assert!(pending.scope.contains("local gamepad slots [0]"));
        }
        let review = decide(&pairing, &pending, Action::Approve, names);
        assert_eq!(review.status, Status::Approved);
        assert_eq!(review.approved.len(), names.len());
        let network = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        let pairing = pairing.with_session_workers(&path, network);
        Self {
            pairing,
            review,
            files,
            _db: db,
        }
    }

    fn begin(
        &self,
        app: u32,
        session: Option<u64>,
        settings: &StreamSettings,
    ) -> (Bindings, Watch) {
        self.pairing.extensions.begin(
            config(),
            settings,
            app,
            session,
            Instant::now() + Duration::from_secs(2),
        )
    }

    fn revoke(&self) -> Review {
        let review = decide(&self.pairing, &self.review, Action::Revoke, &[]);
        assert_eq!(review.status, Status::Revoked);
        review
    }
}

pub(super) struct PlaySetup {
    pub pairs: Vec<[u128; 2]>,
    pub isolation: permissions::Isolation,
}

pub(super) fn signed_bindings() -> (Bindings, impl Fn(), PlaySetup) {
    let fixture = Signed::install(ALL, 1);
    let blank = Extensions::default();
    // Registration, signature verification and worker startup are already
    // complete. Time only PLAY setup, with no game or endpoint opened.
    let prepare = |extensions: &Extensions, expected| {
        let cfg = config();
        let settings = settings();
        let deadline = Instant::now() + Duration::from_secs(2);
        let start = Instant::now();
        let (bindings, _watch) = extensions.begin(cfg, &settings, 42, None, deadline);
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(states(&bindings), [expected; 4]);
        elapsed
    };
    let off = || prepare(&blank, false);
    let on = || prepare(&fixture.pairing.extensions, true);
    let setup = (0..128)
        .map(|i| {
            if i % 2 == 0 {
                [off(), on()]
            } else {
                let signed = on();
                [off(), signed]
            }
        })
        .collect();
    let (bindings, watch) = fixture.begin(42, None, &settings());
    assert_eq!(states(&bindings), [true; 4]);
    // Confirm the actual worker in this host before timing endpoint work.
    // Never report a fallback route as an isolated-worker measurement.
    let isolation = permissions::list(&fixture.pairing.host.database)
        .unwrap()
        .into_iter()
        .find(|r| {
            r.owner == fixture.review.owner
                && r.scope == fixture.review.scope
                && r.artifact == fixture.review.artifact
                && r.revision == fixture.review.revision
        })
        .and_then(|r| r.isolation)
        .unwrap();
    assert_eq!(
        isolation.backend,
        if cfg!(windows) {
            "appcontainer"
        } else {
            "bubblewrap"
        }
    );
    assert_eq!(isolation.active, 1);
    (
        bindings,
        move || {
            // Keep the PLAY active throughout the post-revocation measurements.
            let _keep_active = &watch;
            fixture.revoke();
        },
        PlaySetup {
            pairs: setup,
            isolation,
        },
    )
}

fn states(b: &Bindings) -> [bool; 4] {
    [
        b.audio_plan().is_some_and(|v| v.current().is_some()),
        b.input_plan().is_some_and(|v| v.current().is_some()),
        b.gamepad_plan().is_some_and(|v| v.current().is_some()),
        b.launch_plan().is_some_and(|v| v.current().is_some()),
    ]
}

fn pointer(hooks: &mut InputHooks) -> i32 {
    let mut output = None;
    let mut decision = Decision::default();
    hooks
        .run(
            InputEvent::PointerMove { dx: 12, dy: 0 },
            &mut decision,
            Result::is_ok,
            |e, d| {
                if let InputEvent::PointerMove { dx, .. } = e {
                    output = Some(dx);
                }
                d.fulfill(Ok(()))
            },
        )
        .unwrap();
    assert_eq!(decision, Decision::fulfilled());
    output.unwrap()
}

#[test]
#[ignore = "build the signed SDK session_processing example and set VIBESHINE_TEST_PROCESSING_WORKER"]
fn signed_endpoint_plans_follow_approval_and_play_lifetime() {
    let f = Signed::install(ALL, 1);
    let (unassigned, _other) = f.begin(43, None, &settings());
    assert_eq!(states(&unassigned), [false; 4]);
    let (first, mut watch) = f.begin(42, None, &settings());
    assert_eq!(states(&first), [true; 4]);
    let id = watch.session_id().unwrap();
    let launch = first.launch_plan().unwrap();
    assert!(
        launch
            .current()
            .unwrap()
            .matches(&first.bound.as_ref().unwrap().info)
    );
    watch.activate();
    watch.connected();
    let (other, mut independent) = f.begin(42, None, &settings());
    assert_eq!(states(&other), [true; 4]);
    assert_ne!(independent.session_id(), Some(id));
    watch.pause();
    assert_eq!(states(&first), [false; 4]);
    assert!(launch.current().is_none());
    assert_eq!(states(&other), [true; 4]);
    let (resumed, mut active) = f.begin(42, Some(id), &settings());
    assert_eq!(states(&resumed), [true, true, true, false]);
    watch.reattach();
    active.activate();
    active.connected();
    independent.pause();
    assert_eq!(states(&other), [false; 4]);
    let logger = Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into()));
    let scope = ProviderScope::new(logger.clone());
    let (mut input, _) = resumed.input(
        &scope.context(),
        #[cfg(windows)]
        None,
    );
    let mut audio = resumed.audio_processing(&logger).unwrap();
    let mut block = [[10000i16, -10000]; 240];
    audio.apply(&mut block);
    assert_eq!(block, [[5000, -10000]; 240]);
    assert_eq!(pointer(&mut input), 9);
    let revoked = f.revoke();
    assert_eq!(pointer(&mut input), 12);
    let mut block = [[10000, -10000]; 240];
    audio.apply(&mut block);
    assert_eq!(block, [[10000, -10000]; 240]);
    assert_eq!(states(&resumed), [false; 4]);
    let next = decide(&f.pairing, &revoked, Action::Approve, ALL);
    assert_eq!(next.status, Status::Approved);
    assert_eq!(states(&resumed), [false; 4]);
    let (stale, _watch) = f.begin(42, None, &settings());
    assert_eq!(states(&stale), [false; 4]);
}

#[test]
#[ignore = "build the signed SDK session_processing example and set VIBESHINE_TEST_PROCESSING_WORKER"]
fn signed_endpoint_plans_respect_slot_and_operation_scope() {
    let f = Signed::install(&["audio_plan", "gamepad_plan"], 2);
    // The worker requests slot zero. Approval is for slot one only.
    let (active, watch) = f.begin(42, None, &settings());
    assert_eq!(states(&active), [true, false, false, false]);
    drop(watch);
    assert_eq!(states(&active), [false; 4]);
    let (disabled, _watch) = f.begin(
        42,
        None,
        &StreamSettings {
            audio: false,
            controller: false,
            ..settings()
        },
    );
    assert_eq!(states(&disabled), [false; 4]);
}

#[test]
#[ignore = "build the signed SDK session_processing example and set VIBESHINE_TEST_PROCESSING_WORKER"]
fn signed_endpoint_plans_keep_launch_optional_and_bound_to_the_reviewed_scope() {
    let f = Signed::install(&["launch_plan"], 0);
    // Optional hooks must leave the last part of a PLAY deadline to the host.
    let (late, _late_watch) = f.pairing.extensions.begin(
        config(),
        &settings(),
        42,
        None,
        Instant::now() + Duration::from_millis(1),
    );
    assert_eq!(states(&late), [false; 4]);
    let (first, watch) = f.begin(42, None, &settings());
    assert_eq!(states(&first), [false, false, false, true]);
    let retained = watch.session_id();
    drop(watch); // rollback before activation
    assert_eq!(states(&first), [false; 4]);
    let (resumed, _resume) = f.begin(42, retained, &settings());
    assert_eq!(states(&resumed), [false; 4]);

    // Keep both signed bytes and publisher unchanged. Expanding only the
    // target list must not inherit the previous launch approval.
    let path = f.files.0.join("session.json");
    let mut graph: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    graph["processing"]["applications"] = serde_json::json!([42, 43]);
    fs::write(&path, serde_json::to_vec(&graph).unwrap()).unwrap();
    let review = session_config::review(&f.pairing.host.database, &path)
        .unwrap()
        .remove(0);
    assert_eq!(review.status, Status::Pending);
    assert_ne!(review.scope, f.review.scope);
    assert_eq!(review.artifact, f.review.artifact);
}
