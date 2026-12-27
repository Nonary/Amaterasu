//! Native Windows qualification. Run the ignored test only on a disposable
//! already-elevated host with VIBESHINE_TEST_MIXED_AUTHORITIES=1 and
//! VIBESHINE_TEST_PREPARE_WORKER pointing to the SDK qualification_prepare image.
#![cfg(all(windows, target_arch = "x86_64"))]

use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use serde_json::json;
use std::{
    env, fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use vibeshine::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog};
use vibeshine_module_state::{
    Database, Error, PluginSettings, VerifiedModule,
    interfaces::{Grant, SessionInterfaces, SessionMonitor},
    package_worker,
    permissions::{self, Action, Decision, Review, RootTrust, Status},
    session_config, signing_message,
};
use vibeshine_sdk::{
    encoder::{BitDepth, Chroma, Codec},
    interfaces::{InterfaceError, Method, Services, worker::Router},
    outcome::Decision as Outcome,
    privileges::Level,
    session::{CURRENT, PREPARE, Phase, SessionEvent, StreamInfo, StreamPlan, worker::MOONLIGHT},
};

const ROLES: [(Level, &str); 3] = [
    (Level::User, "fixture.user"),
    (Level::Admin, "fixture.admin"),
    (Level::Root, "fixture.root"),
];
const BUILTIN: &str = "fixture.builtin";

struct Temporary(PathBuf);
impl Drop for Temporary {
    fn drop(&mut self) {
        // A retiring worker may briefly retain its read-only database handle.
        for _ in 0..40 {
            if fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        eprintln!(
            "Could not remove qualification files in {}",
            self.0.display()
        );
    }
}

fn graph_file(directory: &Path, image: &[u8]) -> Result<PathBuf, Error> {
    let key = SigningKey::from_bytes(&[57; 32]);
    fs::write(
        directory.join("public.pem"),
        key.verifying_key().to_public_key_pem(Default::default())?,
    )?;
    use sha2::{Digest, Sha256};
    let fingerprint =
        data_encoding::HEXLOWER.encode(&Sha256::digest(key.verifying_key().as_bytes()));
    let current = json!({"interface":CURRENT.interface, "major":CURRENT.major, "operation":CURRENT.operation});
    let mut providers = vec![];
    let mut participants = vec![];
    for (level, id) in ROLES {
        let privileges = match level {
            Level::User => json!({"level":level,"optional":[current]}),
            Level::Admin => json!({"level":level,"required":[current]}),
            Level::Root => json!({"level":level}),
        };
        let manifest = json!({"version":2,"drivers":[],"privileges":privileges});
        let package = package_worker(image.to_vec(), &serde_json::to_vec(&manifest)?)?;
        let signature = key.sign(&signing_message(id, &package)?);
        let executable = format!("{id}.worker");
        let sig = format!("{id}.sig");
        fs::write(directory.join(&executable), package)?;
        fs::write(directory.join(&sig), signature.to_bytes())?;
        providers.push(json!({
            "package":{"id":id,"pinned_key":"public.pem","signature":sig,"executable":executable},
            "interface":id, "major":1, "access":{"grants":[current]},
            "execution": if level == Level::Root {"root"} else {"sandbox"}
        }));
        participants.push(json!({"interface":id,"major":1,"operation":"prepare"}));
    }
    let file = directory.join("graph.json");
    fs::write(
        &file,
        serde_json::to_vec(&json!({
            "admin_operations":[current], "providers":providers,
            "delegations":[{
                "origin":MOONLIGHT, "provider":format!("publisher:{fingerprint}:fixture.admin"),
                "entry":{"interface":"fixture.admin", "major":1, "operation":"prepare"},
                "effect":current
            }],
            "hooks":[{"name":PREPARE.name(),"timeout_ms":2000,"participants":participants}]
        }))?,
    )?;
    Ok(file)
}

fn choice(review: &Review, action: Action) -> Decision {
    Decision {
        owner: review.owner.clone(),
        scope: review.scope.clone(),
        artifact: review.artifact.clone(),
        revision: review.revision,
        action,
        confirm_combinations: vec![],
        optional: vec![],
    }
}

fn approve(db: &Database, review: &Review, pin: &mut String) -> Result<Review, Error> {
    let decision = || choice(review, Action::Approve);
    match review.request.level {
        Level::User => {
            assert!(review.available.is_empty());
            let mut elevated = decision();
            elevated.optional.clone_from(&review.request.optional);
            assert_eq!(elevated.optional.len(), 1);
            assert!(permissions::decide(db, elevated).is_err());
            permissions::decide(db, decision())
        }
        Level::Admin => {
            assert!(permissions::decide(db, decision()).is_err());
            let approved = permissions::decide_local(db, decision())?;
            assert_eq!(approved.approved.len(), 1);
            assert_eq!(approved.approved[0].operation, CURRENT.operation);
            Ok(approved)
        }
        Level::Root => {
            assert!(permissions::decide(db, decision()).is_err());
            assert!(permissions::decide_local(db, decision()).is_err());
            let native = permissions::approve_root(db, decision())?;
            assert_ne!(*pin, native.launch_pin);
            *pin = native.launch_pin;
            Ok(native.review)
        }
    }
}

fn stream(resuming: bool) -> StreamInfo {
    StreamInfo {
        session_id: 44,
        generation: if resuming { 2 } else { 1 },
        resuming,
        app_id: 42,
        width: 1280,
        height: 720,
        fps: 60,
        bitrate_bps: 7_000_000,
        codec: Codec::H264,
        bit_depth: BitDepth::Eight,
        chroma: Chroma::Yuv420,
        hdr_requested: false,
        audio: true,
        audio_duration_ms: 5,
        controller: true,
        haptics_pcm: true,
    }
}

fn expected() -> StreamPlan {
    StreamPlan {
        stick_deadzone: Some(2400),
        ..Default::default()
    }
}

fn method(id: &'static str) -> Method<StreamInfo, StreamPlan> {
    PREPARE.method(id, 1, 0, "prepare")
}

fn check(db: &Database, graph: &SessionInterfaces, withdrawn: Option<Level>) -> Result<(), Error> {
    let grants = graph.hook_grants(PREPARE.name()).unwrap();
    let caller = graph.builtin("moonlight", &grants)?;
    let info = stream(true);
    let answers = PREPARE.broadcast(&caller, &info)?;
    let live = permissions::list(db)?;
    assert_eq!(live.len(), 3);
    assert_eq!(answers.len(), 3);
    for ((level, id), answer) in ROLES.into_iter().zip(answers) {
        assert_eq!(answer.interface, id);
        let review = live.iter().find(|row| row.request.level == level).unwrap();
        let evidence = review.isolation.as_ref().unwrap();
        assert_eq!(
            evidence.backend,
            if level == Level::Root {
                "native"
            } else {
                "appcontainer"
            }
        );
        if Some(level) == withdrawn {
            assert_eq!(evidence.active, 0);
            assert!(matches!(answer.reply, Err(InterfaceError::Unavailable)));
            assert_eq!(
                method(id).call(&caller, &info),
                Err(InterfaceError::Unavailable)
            );
        } else {
            assert_eq!(evidence.active, 1);
            assert_eq!(graph.provider_owner(id, 1), Some(review.owner.as_str()));
            let mut plan = expected();
            if level == Level::Admin {
                // Only this worker can complete its nested CURRENT service request.
                plan.rumble_percent = Some(70);
            }
            assert_eq!(answer.value(), Some(&plan));
            assert_eq!(answer.reply?.decision, Outcome::fulfilled());
        }
    }
    Ok(())
}

fn measure(caller: &dyn Services) -> Result<Vec<[u128; 4]>, Error> {
    let methods = [
        method(BUILTIN),
        method(ROLES[0].1),
        method(ROLES[1].1),
        method(ROLES[2].1),
    ];
    let info = stream(false);
    let mut rows = Vec::with_capacity(512);
    for round in 0..576 {
        let mut timings = [0; 4];
        // Balanced order: each route occurs once in each position every
        // four rounds. Setup, validation, printing and retirement are untimed.
        for offset in [0, 1, 3, 2] {
            let route = (round + offset) % 4;
            let start = Instant::now();
            let reply = methods[route].call_reported(caller, &info)?;
            timings[route] = start.elapsed().as_nanos();
            assert_eq!(reply.decision, Outcome::fulfilled());
            assert_eq!(reply.result?, expected());
        }
        if round >= 64 {
            rows.push(timings);
        }
    }
    Ok(rows)
}

fn fixture() -> Result<(Temporary, Database, PathBuf), Error> {
    let image = VerifiedModule::read_artifact(&PathBuf::from(
        env::var_os("VIBESHINE_TEST_PREPARE_WORKER")
            .expect("missing SDK qualification_prepare path"),
    ))?;
    let mut random = [0; 16];
    getrandom::fill(&mut random)?;
    let dir = env::temp_dir().join(data_encoding::HEXLOWER.encode(&random));
    fs::create_dir(&dir)?;
    let temporary = Temporary(dir.clone());
    let file = graph_file(&dir, &image)?;
    let db = Database::open(&dir.join("approvals.sqlite"))?;
    Ok((temporary, db, file))
}

#[test]
#[ignore = "requires a non-elevated Windows account and the SDK qualification_prepare example"]
fn regular_account_cannot_approve_root() -> Result<(), Error> {
    assert!(vibeshine_sdk_sandbox::windows::native_account().is_err());
    let (_temporary, db, file) = fixture()?;
    let root = session_config::review(&db, &file)?
        .into_iter()
        .find(|review| review.request.level == Level::Root)
        .unwrap();
    assert_eq!(root.status, Status::Pending);
    assert!(permissions::approve_root(&db, choice(&root, Action::Approve)).is_err());
    let unchanged = permissions::list(&db)?
        .into_iter()
        .find(|review| review.owner == root.owner)
        .unwrap();
    assert_eq!(unchanged.status, Status::Pending);
    assert_eq!(unchanged.revision, root.revision);
    assert_eq!(unchanged.isolation.unwrap().active, 0);
    Ok(())
}

#[test]
#[ignore = "requires a disposable elevated Windows host and a trusted SDK qualification_prepare image"]
fn signed_mixed_authorities() -> Result<(), Error> {
    assert_eq!(
        env::var("VIBESHINE_TEST_MIXED_AUTHORITIES").as_deref(),
        Ok("1")
    );
    vibeshine_sdk_sandbox::windows::native_account()?;
    let (_temporary, db, file) = fixture()?;
    let network = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(8).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let mut pin = String::new();
    let mut approvals = session_config::review(&db, &file)?;
    assert_eq!(approvals.len(), 3);
    for review in &mut approvals {
        assert_eq!(review.status, Status::Pending);
        *review = approve(&db, review, &mut pin)?;
    }
    let mut samples = vec![];
    for target in [
        Some(Level::User),
        Some(Level::Admin),
        Some(Level::Root),
        None,
    ] {
        let (trust, _) = RootTrust::parse_prefix(&["--trust-root-plugin".into(), pin.clone()])?;
        let mut graph = session_config::load_with_trust(
            &file,
            PluginSettings::new(db.clone()),
            network.clone(),
            &trust,
        )?;
        let monitor = SessionMonitor::default();
        graph.register_session_monitor(monitor.clone())?;
        graph.register_builtin("baseline", BUILTIN, 1, &[], |_, _| {
            let mut router = Router::new(BUILTIN, 1, 0);
            router.add(method(BUILTIN), |caller, _, decision| {
                assert_eq!(caller, MOONLIGHT);
                decision.fulfill(Ok(expected()))
            })?;
            Ok(router)
        })?;
        monitor.record(SessionEvent {
            stream: stream(true),
            phase: Phase::Preparing,
        });
        check(&db, &graph, None)?;
        if samples.is_empty() {
            let mut grants = graph.hook_grants(PREPARE.name()).unwrap();
            grants.push(Grant::method(method(BUILTIN)));
            samples = measure(&graph.builtin("moonlight", &grants)?)?;
        }
        if let Some(level) = target {
            let approval = approvals
                .iter_mut()
                .find(|r| r.request.level == level)
                .unwrap();
            let revoked = permissions::decide(&db, choice(approval, Action::Revoke))?;
            assert_eq!(revoked.status, Status::Revoked);
            check(&db, &graph, target)?;
            *approval = approve(&db, &revoked, &mut pin)?;
            // A fresh decision cannot revive the old endpoint.
            check(&db, &graph, target)?;
            println!("Withdrew {level:?}, confirmed both siblings and rejected stale activation");
        }
        drop(graph);
    }
    println!(
        "MIXED_TIMINGS {}",
        json!({"columns":["builtin","user","admin","root"],"prepare_ns":samples})
    );
    Ok(())
}
