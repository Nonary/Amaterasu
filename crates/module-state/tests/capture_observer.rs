//! The same signed test executable runs as the isolated /worker.

#[cfg(target_os = "linux")]
fn main() -> Result<(), vibeshine_module_state::Error> {
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use std::path::Path;
    use std::time::{Duration, Instant};
    use std::{fs, io};
    use vibeshine_module_state::{
        Database, PluginSettings, VerifiedModule,
        interfaces::{SessionInterfaces, recent_capture_observer_diagnostics},
        package_worker,
        permissions::{self, Action, Decision},
        signing_message,
    };
    use vibeshine_sdk::interfaces::capture_observer::{
        Color, Event, Frame, Observation, Outcome, Source, publish_with_context,
    };
    use vibeshine_sdk::settings::{Component, Field, FieldKind, Schema, worker};

    let frame = Frame {
        width: 1920,
        height: 1080,
        fourcc: u32::from_le_bytes(*b"XR24"),
        modifier: 4,
        sequence: 77,
        timestamp_ns: 31_002,
        color: Color::Bt2020Pq,
    };
    let source = Source {
        card: Some(3),
        connector: 7,
    };
    let events = [
        Event::Before,
        Event::After(Outcome::NoFrame),
        Event::Before,
        Event::After(Outcome::Frame(frame)),
        Event::Before,
        Event::After(Outcome::Failed),
    ];
    if std::env::args().next().as_deref() == Some("/worker") {
        assert!(!Path::new("/dev/dri").exists());
        assert!(vibeshine_sdk::state::worker::private().is_err());
        assert!(std::env::var_os("VIBESHINE_STREAMING_CHANNEL").is_none());
        assert!(std::env::var_os(vibeshine_sdk::state::worker::STDIO_SETTINGS_ENV).is_none());
        return Ok(publish_with_context(move |context| {
            let log = context.logger().clone();
            worker::register(Schema {
                title: "Capture observer probe".into(),
                fields: vec![Field {
                    key: "verify".into(),
                    label: "Verify".into(),
                    description: None,
                    kind: FieldKind::Boolean { default: false },
                }],
                components: vec![Component::Field {
                    key: "verify".into(),
                }],
            })
            .map_err(io::Error::other)?;
            let reader = worker::reader();
            assert!(!reader.snapshot().unwrap().get::<bool>("verify").unwrap());
            let mut count = 0;
            Ok(
                move |observation: Observation, decision: &mut vibeshine_sdk::outcome::Decision| {
                    assert_eq!(observation.source, source);
                    if observation.attempt == 97 {
                        vibeshine_sdk::trace::stage("fixture.device_wait");
                        std::thread::sleep(Duration::from_millis(500));
                        *decision = vibeshine_sdk::outcome::Decision::fulfilled();
                        return Ok(());
                    }
                    if observation.attempt == 98 {
                        *decision = vibeshine_sdk::outcome::Decision::fulfilled();
                        return Err(vibeshine_sdk::interfaces::InterfaceError::Busy);
                    }
                    if observation.attempt == 99 {
                        *decision = vibeshine_sdk::outcome::Decision::explained(
                            &vibeshine_sdk::logging::Logger::with_diagnostics(|_| {
                                Err(io::ErrorKind::BrokenPipe.into())
                            }),
                            vibeshine_sdk::logging::Warning::new(
                                "Skipped a Virtual Screen capture observation",
                                "The fixture could not queue this notification",
                                "The observer could not process this notification.",
                            )
                            .for_operation(
                                "observe",
                                vibeshine_sdk::logging::FailureAction::FailOperation,
                            )
                            .with_audit_id(17),
                        );
                        return Err(vibeshine_sdk::interfaces::InterfaceError::Busy);
                    }
                    if observation.attempt == 100 {
                        let _ = log.info("The fixture observed a separate event");
                        return Ok(());
                    }
                    if count == events.len() {
                        std::thread::sleep(Duration::from_secs(1));
                        *decision = vibeshine_sdk::outcome::Decision::fulfilled();
                        return Ok(());
                    }
                    if count == 3 {
                        assert!(reader.snapshot().unwrap().get::<bool>("verify").unwrap());
                    }
                    assert_eq!(observation.attempt, (count / 2 + 1) as u64);
                    assert_eq!(observation.event, events[count]);
                    count += 1;
                    *decision = vibeshine_sdk::outcome::Decision::fulfilled();
                    Ok(())
                },
            )
        })?);
    }

    let executable = std::env::current_exe()?;
    let binary = package_worker(
        VerifiedModule::read_artifact(&executable)?,
        br#"{"version":1,"drivers":[{"id":"test.optional-observer-driver","requirement":"optional"}]}"#,
    )?;
    let signing = SigningKey::from_bytes(&[17; 32]);
    let id = "test.capture-observer";
    let signature = signing.sign(&signing_message(id, &binary)?).to_bytes();
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce)?;
    let directory = std::env::temp_dir().join(format!(
        "capture-observer-test-{}",
        data_encoding::HEXLOWER.encode(&nonce)
    ));
    fs::create_dir(&directory)?;
    streaming_sdk::logs::start_diagnostics(&directory)?;
    let pinned_key = directory.join("observer.pub");
    let signature_file = directory.join("observer.sig");
    let package = directory.join("observer.worker");
    fs::write(&package, binary)?;
    fs::write(
        &pinned_key,
        signing
            .verifying_key()
            .to_public_key_pem(Default::default())?,
    )?;
    fs::write(&signature_file, signature)?;
    let module = VerifiedModule::verify_files(id, &pinned_key, &package, &signature_file)?;
    let settings = PluginSettings::new(Database::open(&directory.join("state.sqlite"))?);
    let registry = SessionInterfaces::new(None)?.with_settings(settings.clone());
    let mut retiring = registry.launch_capture_observer(&module)?;
    let failed = Observation {
        attempt: 99,
        source,
        event: Event::Before,
    };
    let err = retiring
        .observe(&failed, Instant::now() + Duration::from_millis(200))
        .unwrap_err();
    assert!(recent_capture_observer_diagnostics().iter().any(|record| {
        record.owner.ends_with(":test.capture-observer")
            && matches!(
                &record.diagnostic,
                vibeshine_sdk::logging::Diagnostic::Warning(warning)
                    if warning.reason == "The fixture could not queue this notification"
                        && warning.audit_id == Some(17)
                        && warning.outcome.contains("no more notifications")
            )
    }));
    assert_eq!(
        err.get_ref()
            .and_then(|e| e.downcast_ref::<vibeshine_sdk::interfaces::InterfaceError>()),
        Some(&vibeshine_sdk::interfaces::InterfaceError::Busy)
    );
    assert_eq!(
        retiring
            .observe(&failed, Instant::now() + Duration::from_millis(200))
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotConnected
    );
    let mut contradictory = registry.launch_capture_observer(&module)?;
    let incorrect = Observation {
        attempt: 98,
        ..failed
    };
    let err = contradictory
        .observe(&incorrect, Instant::now() + Duration::from_millis(200))
        .unwrap_err();
    assert_eq!(
        err.get_ref()
            .and_then(|e| e.downcast_ref::<vibeshine_sdk::interfaces::InterfaceError>()),
        Some(&vibeshine_sdk::interfaces::InterfaceError::Busy)
    );
    assert!(recent_capture_observer_diagnostics().iter().any(|record| {
        record.owner.ends_with(":test.capture-observer")
            && matches!(
                &record.diagnostic,
                vibeshine_sdk::logging::Diagnostic::Warning(warning)
                    if warning.reason == "The disposition contradicts the observed operation result"
                        && warning.outcome.contains("original notification error is preserved")
            )
    }));
    let mut observer = registry.launch_capture_observer(&module)?;
    observer.observe(
        &Observation {
            attempt: 100,
            ..failed
        },
        Instant::now() + Duration::from_millis(200),
    )?;
    assert!(recent_capture_observer_diagnostics().iter().any(|record| {
        record.owner.ends_with(":test.capture-observer")
            && matches!(
                &record.diagnostic,
                vibeshine_sdk::logging::Diagnostic::Warning(warning)
                    if warning.reason == "The operation returned without a disposition"
                        && warning.outcome.contains("observer remains available")
            )
    }));
    let claims = settings.database().driver_dependencies()?;
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].module, id);
    assert_eq!(claims[0].dependency.id, "test.optional-observer-driver");
    let catalog = serde_json::to_value(settings.catalog()?)?;
    let entry = &catalog[0];
    let scope = entry["id"].as_str().unwrap();
    assert!(scope.ends_with(".test.capture-observer"));
    let revision = entry["revision"].as_u64().unwrap();
    for (index, event) in events.into_iter().enumerate() {
        if index == 3 {
            settings.save(scope, revision, [("verify".into(), true.into())].into())?;
        }
        observer.observe(
            &Observation {
                attempt: (index / 2 + 1) as u64,
                source,
                event,
            },
            Instant::now() + Duration::from_millis(200),
        )?;
    }

    std::thread::scope(|scope| {
        let ongoing = scope.spawn(|| {
            observer.observe(
                &Observation {
                    attempt: 97,
                    source,
                    event: Event::Before,
                },
                Instant::now() + Duration::from_secs(2),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let snapshot = streaming_sdk::logs::diagnostics()
                .unwrap()
                .expect("the diagnostic collector was started");
            let action = snapshot["active"].as_array().unwrap().iter().find(|row| {
                row["plugin"]
                    .as_str()
                    .is_some_and(|plugin| plugin.ends_with(id))
                    && row["operation"] == "virtual_screen.observe"
                    && row["running"] == true
            });
            if let Some(action) = action
                && snapshot["worker_stages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|stage| {
                        stage["instance"] == action["instance"]
                            && stage["name"] == "fixture.device_wait"
                    })
            {
                assert!(!ongoing.is_finished());
                break;
            }
            assert!(
                Instant::now() < deadline,
                "missing running signed observer or stage"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        ongoing.join().unwrap().unwrap();
    });

    let stalled = Observation {
        attempt: 4,
        source,
        event: Event::Before,
    };
    let start = Instant::now();
    let error = observer
        .observe(&stalled, start + Duration::from_millis(20))
        .unwrap_err();
    assert!(matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    ));
    assert!(start.elapsed() < Duration::from_millis(175));
    assert_eq!(
        observer
            .observe(&stalled, Instant::now() + Duration::from_millis(200))
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotConnected
    );
    // Run a separately reviewed v2 observer through the scoped media path.
    let id = "test.reviewed-observer";
    let image = package_worker(
        VerifiedModule::read_artifact(&executable)?,
        br#"{
        "version":2, "drivers":[], "privileges":{"level":"user","required":[
            {"interface":"vibeshine.worker","major":1,"operation":"observe"},
            {"interface":"vibeshine.worker","major":1,"operation":"settings"}
        ]}
    }"#,
    )?;
    let signature = signing.sign(&signing_message(id, &image)?);
    let reviewed = VerifiedModule::verify(
        id,
        &fs::read_to_string(&pinned_key)?,
        image,
        &signature.to_bytes(),
    )?;
    assert!(registry.launch_capture_observer(&reviewed).is_err());
    let db = settings.database();
    let pending = permissions::list(db)?
        .into_iter()
        .find(|r| r.owner.ends_with(id))
        .unwrap();
    let decide = |revision, action| {
        permissions::decide(
            db,
            Decision {
                owner: pending.owner.clone(),
                artifact: pending.artifact.clone(),
                scope: pending.scope.clone(),
                revision,
                action,
                confirm_combinations: vec![],
                optional: vec![],
            },
        )
    };
    let approved = decide(pending.revision, Action::Approve)?;
    let mut live = registry.launch_capture_observer(&reviewed)?;
    let before = Observation {
        attempt: 1,
        source,
        event: Event::Before,
    };
    live.observe(&before, Instant::now() + Duration::from_millis(200))?;
    assert!(registry.recent_calls().iter().any(|event| event.delegated
        && event.chain[0].owner == "builtin:media"
        && event.chain[1].owner == approved.owner
        && event.effect.operation == "observe"
        && event.decision == vibeshine_sdk_security::Decision::Granted));
    decide(approved.revision, Action::Revoke)?;
    assert_eq!(
        live.observe(&before, Instant::now() + Duration::from_millis(200))
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    drop(registry);
    drop(settings);
    fs::remove_dir_all(directory)?;
    println!("Signed capture observer metadata, scoped settings, isolation and timeout passed.");
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {}
