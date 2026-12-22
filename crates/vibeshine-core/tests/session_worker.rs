//! The sandbox runs this test binary's signed copy as the SDK example.
#[cfg(target_os = "linux")]
#[path = "../../../vibeshine_sdk/examples/session_hooks.rs"]
mod sample;

#[cfg(target_os = "linux")]
fn main() -> Result<(), vibeshine_core::Error> {
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use std::{fs, num::NonZeroUsize, path::PathBuf, sync::Arc};
    use vibeshine::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog};
    use vibeshine_core::{PluginSettings, SessionPlugins};
    use vibeshine_module_state::{
        Database, VerifiedModule, interfaces::SessionMonitor, package_worker, session_config,
        signing_message,
    };
    use vibeshine_sdk::{
        encoder::{BitDepth, Chroma, Codec},
        interfaces::InterfaceError,
        lifecycle::ProviderScope,
        logging::Logger,
        outcome::{Completion, Decision},
        session::{CURRENT, EVENT, Phase, SessionEvent, SessionHooks, StreamInfo},
    };

    if std::env::args().next().as_deref() == Some("/worker") {
        return Ok(sample::main()?);
    }
    struct Temporary(PathBuf);
    impl Drop for Temporary {
        fn drop(&mut self) {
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
        VerifiedModule::read_artifact(&std::env::current_exe()?)?,
        br#"{"version":1,"drivers":[],"reuse":"after_process_exit"}"#,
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
        include_bytes!("../../../vibeshine_sdk/examples/session_hooks.json"),
    )?;
    let database = Database::open(&directory.join("records.db"))?;
    let network = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(8).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let settings = PluginSettings::new(database.clone());
    let mut interfaces = session_config::load(&config, settings.clone(), network.clone())?;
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
    let count: Vec<u8> = database.read_builtin(|db| {
        Ok(db.query_row(
            "SELECT value FROM module_records WHERE owner GLOB 'publisher:*:example.controller' AND key='connections'",
            [], |row| row.get(0),
        )?)
    })?;
    assert_eq!(count, b"1");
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
    drop(plugin);
    // A changed artifact must not be given the verified worker's state.
    fs::write(directory.join("worker"), b"changed")?;
    assert!(session_config::load(&config, PluginSettings::new(database), network).is_err());
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {}
