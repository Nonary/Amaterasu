//! Exercise the SDK controller sample through the signed session hook graph.
//! On Windows build the SDK's session_hooks example first. The host test
//! executable links FFmpeg, which is deliberately absent from the sandbox.
#[cfg(target_os = "linux")]
extern crate vibeshine_sdk as streaming_host_sdk;
#[cfg(target_os = "linux")]
#[path = "../../../sdk/host/examples/session_hooks.rs"]
mod sample;

#[cfg(target_os = "linux")]
fn main() -> Result<(), vibeshine_core::Error> {
    use vibeshine_sdk::privileges::{EffectiveGrants, Level, WORKER_INTERFACE};
    if std::env::args().next().as_deref() == Some("/worker") {
        // The v2 sample receives a typed snapshot, while v1 keeps its
        // existing explicit configuration and has no snapshot.
        if let Some(grants) = EffectiveGrants::from_env()? {
            assert_eq!(grants.level(), Level::User);
            assert_eq!(grants.operations().len(), 3);
            assert!(grants.allows("streaming.session", 1, "current"));
            assert!(grants.allows(WORKER_INTERFACE, 1, "state"));
            assert!(grants.allows(WORKER_INTERFACE, 1, "settings"));
        }
        return Ok(sample::main()?);
    }
    let worker = std::env::current_exe()?;
    qualify(&worker, false)?;
    qualify(&worker, true)
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() -> Result<(), vibeshine_core::Error> {
    use std::path::PathBuf;
    let worker = std::env::var_os("VIBESHINE_TEST_SESSION_WORKER")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../sdk/host/target/debug/examples/session_hooks.exe")
        });
    if !worker.is_file() {
        return Err("Build the SDK session_hooks example and set VIBESHINE_TEST_SESSION_WORKER to its executable".into());
    }
    qualify(&worker, true)
}

#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
fn qualify(worker: &std::path::Path, reviewed: bool) -> Result<(), vibeshine_core::Error> {
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use std::{fs, num::NonZeroUsize, path::PathBuf, sync::Arc};
    use vibeshine::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog};
    use vibeshine_core::{PluginSettings, SessionPlugins};
    use vibeshine_module_state::{
        Database, VerifiedModule,
        interfaces::SessionMonitor,
        package_worker,
        permissions::{self, Action, Review, Status},
        session_config, signing_message,
    };
    use vibeshine_sdk::{
        encoder::{BitDepth, Chroma, Codec},
        interfaces::InterfaceError,
        lifecycle::ProviderScope,
        logging::Logger,
        outcome::{Completion, Decision},
        session::{CURRENT, EVENT, Phase, SessionEvent, SessionHooks, StreamInfo},
    };

    struct Temporary(PathBuf);
    impl Drop for Temporary {
        fn drop(&mut self) {
            // A retiring permission watcher may still hold the read-only
            // database handle. Windows waits for that handle before unlinking.
            #[cfg(windows)]
            for _ in 0..20 {
                if fs::remove_dir_all(&self.0).is_ok() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let mut nonce = [0; 16];
    aws_lc_rs::rand::fill(&mut nonce).unwrap();
    let directory = std::env::temp_dir().join(data_encoding::HEXLOWER.encode(&nonce));
    fs::create_dir(&directory)?;
    let _temporary = Temporary(directory.clone());
    const ID: &str = "example.controller";
    let artifact = package_worker(
        VerifiedModule::read_artifact(worker)?,
        if reviewed {
            br#"{
                "version":2,"drivers":[],"reuse":"after_process_exit",
                "privileges":{"level":"user","required":[
                    {"interface":"streaming.worker","major":1,"operation":"state"},
                    {"interface":"streaming.worker","major":1,"operation":"settings"},
                    {"interface":"streaming.session","major":1,"operation":"current"}
                ]}
            }"#
        } else {
            br#"{"version":1,"drivers":[],"reuse":"after_process_exit"}"#
        },
    )?;
    let key = SigningKey::from_bytes(&[43; 32]);
    fs::write(
        directory.join("plugin.pem"),
        key.verifying_key().to_public_key_pem(Default::default())?,
    )?;
    fs::write(
        directory.join("plugin.sig"),
        key.sign(&signing_message(ID, &artifact)?).to_bytes(),
    )?;
    fs::write(directory.join("worker"), artifact)?;
    let config = directory.join("session.json");
    fs::write(
        &config,
        include_bytes!("../../../sdk/host/examples/session_hooks.json"),
    )?;
    let database = Database::open(&directory.join("records.db"))?;
    let network = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(8).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let settings = PluginSettings::new(database.clone());
    let load = || session_config::load(&config, settings.clone(), network.clone());
    let decide = |review: Review, action| {
        permissions::decide(
            &database,
            permissions::Decision {
                owner: review.owner,
                artifact: review.artifact,
                scope: review.scope,
                revision: review.revision,
                action,
                confirm_combinations: vec![],
                optional: Vec::new(),
            },
        )
    };
    let approval = if reviewed {
        let [pending]: [Review; 1] = session_config::review(&database, &config)?
            .try_into()
            .unwrap();
        assert_eq!(pending.status, Status::Pending);
        assert!(load()?.provider_owner(ID, 1).is_none());
        let denied = decide(pending, Action::Deny)?;
        assert!(load()?.provider_owner(ID, 1).is_none());
        assert!(settings.catalog()?.is_empty());
        Some(decide(denied, Action::Approve)?)
    } else {
        None
    };
    let mut interfaces = load()?;
    if let Some(review) = &approval {
        assert_eq!(
            interfaces.provider_owner(ID, 1),
            Some(review.owner.as_str())
        );
    }
    let monitor = SessionMonitor::default();
    interfaces.register_session_monitor(monitor.clone())?;
    let mut info = StreamInfo {
        session_id: 15,
        generation: 16,
        resuming: true,
        app_id: 1,
        width: 1280,
        height: 720,
        fps: 60,
        bitrate_bps: 20_000_000,
        codec: Codec::H264,
        bit_depth: BitDepth::Eight,
        chroma: Chroma::Yuv420,
        hdr_requested: false,
        audio: true,
        audio_duration_ms: 5,
        controller: true,
        haptics_pcm: true,
    };
    let event = SessionEvent {
        stream: info,
        phase: Phase::Connected,
    };
    {
        let grants = interfaces.hook_grants(EVENT.name()).unwrap();
        let other = interfaces.builtin("another-client", &grants)?;
        assert_eq!(CURRENT.call(&other, &()), Err(InterfaceError::Denied));
        let answers = EVENT.broadcast(&other, &event)?;
        assert_eq!(answers.len(), 1);
        assert!(answers[0].value().is_none());
        answers[0]
            .reply
            .as_ref()
            .unwrap()
            .decision
            .check_result(false)
            .unwrap();
    }
    let mut plugin = SessionPlugins::new(interfaces)?;
    let scope = ProviderScope::new(Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into())));
    let context = scope.context();
    let before = Completion::run(|decision| plugin.prepare(&info, &context, decision));
    assert_eq!(before.result?, Default::default());
    assert_eq!(
        before.decision.explanation().unwrap().operation,
        "session.prepare"
    );
    monitor.record(SessionEvent {
        stream: info,
        phase: Phase::Preparing,
    });
    let plan = Completion::run(|decision| plugin.prepare(&info, &context, decision));
    assert_eq!(plan.decision, Decision::fulfilled());
    let plan = plan.result?;
    assert_eq!(
        (
            plan.rumble_percent,
            plan.haptics_percent,
            plan.stick_deadzone
        ),
        (Some(70), Some(60), Some(2400))
    );
    info.controller = false;
    assert_eq!(
        Completion::run(|d| plugin.prepare(&info, &context, d)).result?,
        Default::default()
    );
    for phase in [Phase::Activated, Phase::Connected, Phase::Paused] {
        monitor.record(SessionEvent { phase, ..event });
        let reply =
            Completion::run(|d| plugin.event(&SessionEvent { phase, ..event }, &context, d));
        reply.result?;
        assert_eq!(reply.decision, Decision::fulfilled());
    }
    let connections = || {
        database.read_builtin::<Vec<u8>>(|db| {
            Ok(db.query_row(
                "SELECT value FROM module_records
                 WHERE owner GLOB 'publisher:*:example.controller' AND key='connections'",
                [],
                |row| row.get(0),
            )?)
        })
    };
    assert_eq!(connections()?, b"1");
    // The same signed process sees edits through the regular console store.
    let catalog = serde_json::to_value(settings.catalog()?)?;
    let profile = &catalog[0];
    assert_eq!(profile["title"], "Controller profile");
    assert_eq!(profile["components"].as_array().unwrap().len(), 4);
    let id = profile["id"].as_str().unwrap();
    let rev = profile["revision"].as_u64().unwrap();
    assert!(
        settings
            .save(id, rev, [("rumble_percent".into(), 101.into())].into())
            .is_err()
    );
    settings.save(
        id,
        rev,
        [
            ("rumble_percent".into(), 32.into()),
            ("invert_right_y".into(), true.into()),
        ]
        .into(),
    )?;
    info.generation += 1;
    info.controller = true;
    info.haptics_pcm = false;
    monitor.record(SessionEvent {
        stream: info,
        phase: Phase::Preparing,
    });
    let updated = Completion::run(|d| plugin.prepare(&info, &context, d));
    assert_eq!(updated.decision, Decision::fulfilled());
    let updated = updated.result?;
    assert_eq!(updated.rumble_percent, Some(32));
    assert_eq!(updated.invert_right_y, Some(true));
    assert_eq!(updated.haptics_percent, None);
    assert_eq!(plan.rumble_percent, Some(70));
    if let Some(approval) = approval {
        let revoked = decide(approval, Action::Revoke)?;
        assert!(load()?.provider_owner(ID, 1).is_none());
        // A withdrawn hook contributes no plan, and its failed notification
        // leaves both playback and the last confirmed private count intact.
        let fallback = Completion::run(|d| plugin.prepare(&info, &context, d));
        assert_eq!(fallback.result?, Default::default());
        assert!(fallback.decision.explanation().is_some());
        let failed_event = Completion::run(|d| plugin.event(&event, &context, d));
        failed_event.result?;
        assert!(failed_event.decision.explanation().is_some());
        assert_eq!(connections()?, b"1");
        decide(revoked, Action::Approve)?;
        let stale = Completion::run(|d| plugin.prepare(&info, &context, d));
        assert_eq!(stale.result?, Default::default());
        assert!(stale.decision.explanation().is_some());
        drop(plugin);
        let mut replacement = load()?;
        let replacement_monitor = SessionMonitor::default();
        replacement.register_session_monitor(replacement_monitor.clone())?;
        let mut recovered = SessionPlugins::new(replacement)?;
        info.generation += 1;
        replacement_monitor.record(SessionEvent {
            stream: info,
            phase: Phase::Preparing,
        });
        let fresh = Completion::run(|d| recovered.prepare(&info, &context, d));
        assert_eq!(fresh.decision, Decision::fulfilled());
        assert_eq!(fresh.result?, updated);
        let connected = SessionEvent {
            stream: info,
            phase: Phase::Connected,
        };
        replacement_monitor.record(connected);
        let reply = Completion::run(|d| recovered.event(&connected, &context, d));
        reply.result?;
        assert_eq!(reply.decision, Decision::fulfilled());
        assert_eq!(connections()?, b"2");
    } else {
        drop(plugin);
    }
    // A changed artifact must not be given the verified worker's state.
    fs::write(directory.join("worker"), b"changed")?;
    assert!(load().is_err());
    println!("Signed session hook passed (reviewed={reviewed}).");
    Ok(())
}

#[cfg(not(any(target_os = "linux", all(windows, target_arch = "x86_64"))))]
fn main() {}
