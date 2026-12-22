//! Each role runs as the verified, isolated copy of this executable. Only
//! operator-owned settings choose the fixture role and injected fault.
#[cfg(target_os = "linux")]
#[path = "fixtures/extensions.rs"]
mod extensions;

#[cfg(target_os = "linux")]
mod linux {
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use std::{
        io,
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };
    use vibeshine_module_state::{
        Database, Error, PluginSettings, VerifiedModule, WorkerOperationFailure,
        interfaces::{Grant, SessionInterfaces, SignedEncoderProvider, WorkerMedia},
        package_worker, set_diagnostic_factory, signing_message,
    };
    use vibeshine_sdk::{
        Worker,
        encoder::*,
        interfaces::{Descriptor, InterfaceError, Requirement, Services, capture_observer, worker},
        lifecycle::{
            CleanupFailure, ProviderContext, ProviderScope,
            contract::{Scenario, verify_attempts},
        },
        logging::{Diagnostic, Logger},
        settings::{Component, Field, FieldKind, Schema},
        state::StateStore,
    };

    const ID: &str = "fixture.lifecycle";
    const INDEPENDENT: &str = "independent fixture cleanup completed";
    const RELEASE: &str = "fixture worker release failed";

    fn descriptor() -> Descriptor {
        Descriptor {
            id: ID.into(),
            major: 1,
            minor: 0,
            client_crate: None,
            operations: vec!["call".into()],
        }
    }

    fn setup(ctx: &ProviderContext, fault: Scenario) -> io::Result<()> {
        let logger = ctx.logger().clone();
        ctx.defer_cleanup(move || {
            if fault.cleanup_stalls() {
                std::thread::sleep(Duration::from_secs(4));
            }
            if fault.cleanup_fails() {
                return Err(CleanupFailure::new(RELEASE).with_audit_id(73));
            }
            assert!(!fault.cleanup_panics(), "fixture cleanup panicked");
            Ok(())
        });
        ctx.defer_cleanup(move || {
            let _ = logger.info(INDEPENDENT);
            Ok(())
        });
        let reason = if fault.preparation_fails() {
            "fixture preparation failed after acquiring resources"
        } else if fault.start_fails() {
            "fixture could not start its handler"
        } else {
            return Ok(());
        };
        let _ = ctx.logger().log_warning(
            "Worker initialization failed",
            reason,
            "This worker cannot serve the requested operation.",
        );
        Err(io::Error::other(reason))
    }

    fn operation(fault: Scenario) -> Result<(), InterfaceError> {
        if fault.operation_fails() {
            let _ = vibeshine_sdk::logging::worker::logger().log_warning(
                "Fixture operation failed",
                "The fixture device could not complete the call",
                "The caller receives a provider-local error.",
            );
            return Err(InterfaceError::ProviderFailed);
        }
        Ok(())
    }

    struct Encoder(Scenario);
    impl EncoderProvider for Encoder {
        fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
            Ok(Vec::new())
        }
        fn probe(&self, _: &str, _: &EncoderConfig, _: &ProviderContext) -> EncoderResult<()> {
            Ok(())
        }
        fn open(
            &self,
            _: &str,
            _: &EncoderConfig,
            ctx: &ProviderContext,
        ) -> EncoderResult<Box<dyn EncoderSession>> {
            setup(ctx, self.0)
                .map_err(|e| EncoderError::new(EncoderErrorKind::Interrupted, e.to_string()))?;
            Ok(Box::new(Encoder(self.0)))
        }
    }
    impl EncoderSession for Encoder {
        fn submit_reported(
            &mut self,
            frame: EncoderFrame,
            decision: &mut vibeshine_sdk::outcome::Decision,
        ) -> EncoderResult<SubmitResult> {
            Ok(decision.fulfill(SubmitResult::Busy(frame)))
        }
        fn poll(&mut self) -> EncoderResult<Option<AccessUnit>> {
            operation(self.0).map_err(|e| {
                EncoderError::new(EncoderErrorKind::Failed, e.reason()).with_audit_id(17)
            })?;
            Ok(None)
        }
        fn drain(&mut self) -> EncoderResult<DrainResult> {
            Ok(DrainResult::Complete)
        }
    }

    fn complete_fixture(
        fault: Scenario,
        decision: &mut vibeshine_sdk::outcome::Decision,
    ) -> Result<(), InterfaceError> {
        let result = if fault.operation_fails() {
            Err(InterfaceError::ProviderFailed)
        } else {
            Ok(())
        };
        *decision = match &result {
            Ok(()) => vibeshine_sdk::outcome::Decision::fulfilled(),
            Err(_) => vibeshine_sdk::outcome::Decision::explained(
                &vibeshine_sdk::logging::worker::logger(),
                vibeshine_sdk::logging::Warning::new(
                    "Fixture operation failed",
                    "The fixture device could not complete the call",
                    "The fixture returns a local error.",
                )
                .for_operation(
                    "fixture.operation",
                    vibeshine_sdk::logging::FailureAction::FailOperation,
                ),
            ),
        };
        result
    }

    // This compiled provider writes the wire format directly so it can omit
    // fields that the SDK's normal decision constructors always supply.
    fn outcome_provider(legacy: bool) -> Result<(), Error> {
        use serde_json::json;
        use std::io::{Read, Write};
        fn send(writer: &mut impl Write, value: serde_json::Value) -> io::Result<()> {
            let bytes = serde_json::to_vec(&value)?;
            writer.write_all(&(bytes.len() as u32).to_be_bytes())?;
            writer.write_all(&bytes)?;
            writer.flush()
        }
        let mut input = io::stdin().lock();
        let mut output = io::stdout().lock();
        let protocol = if legacy {
            "vibeshine.interfaces.v1"
        } else {
            "vibeshine.interfaces.v3"
        };
        send(
            &mut output,
            json!({"protocol":protocol,"descriptor":descriptor()}),
        )?;
        let mut length = [0; 4];
        while input.read(&mut length[..1])? != 0 {
            input.read_exact(&mut length[1..])?;
            let mut bytes = vec![0; u32::from_be_bytes(length) as usize];
            input.read_exact(&mut bytes)?;
            let request: worker::Invocation = serde_json::from_slice(&bytes)?;
            let mut reply =
                json!({"result":{"Ok":request.payload},"decision":{"disposition":"Fulfilled"}});
            match request.payload.as_str() {
                "ExplainedFallback" | "Failed" => {
                    let action = if request.payload == "Failed" {
                        "FailOperation"
                    } else {
                        "UseFallback"
                    };
                    reply["decision"] = json!({
                        "disposition": {"Changed": action},
                        "explanation": {
                            "operation": "call", "action": action,
                            "warning": "Provider route unavailable", "reason": "Fixture device unavailable",
                            "outcome": "The original route cannot complete.", "audit_id": 17
                        }
                    });
                    if request.payload == "Failed" {
                        reply["result"] = json!({"Err":"ProviderFailed"});
                    }
                    // No stderr diagnostic; the reply alone must carry the reason.
                }
                "Unanswered" => {
                    reply.as_object_mut().unwrap().remove("decision");
                }
                "UnexplainedFallback" => {
                    let _ = vibeshine_sdk::logging::worker::logger().log_warning(
                        "Unrelated warning",
                        "A different device is idle",
                        "The other operation continues.",
                    );
                    reply["decision"] = json!({
                        "disposition": {"Changed": "UseFallback"},
                        "explanation": {
                            "operation": "call", "action": "UseFallback",
                            "warning": "Provider switched routes", "outcome": "The secondary route supplies the reply."
                        }
                    });
                }
                "ContradictoryDisposition" => {
                    reply["result"] = json!({"Err":"ProviderFailed"});
                }
                _ => {}
            }
            send(&mut output, reply)?;
        }
        Ok(())
    }

    fn serve() -> Result<(), Error> {
        let config = Worker::stdio()
            .settings_reader()
            .snapshot()?
            .get::<String>("fixture")?;
        let (role, fault): (String, Scenario) = serde_json::from_str(&config)?;
        match role.as_str() {
            role if role.starts_with("ext.") => return crate::extensions::serve(role),
            "old-provider" | "outcome-provider" => return outcome_provider(role == "old-provider"),
            "outcome-client" => {
                Worker::run_with_context(|worker, _, decision| -> Result<(), Error> {
                    use vibeshine_sdk::outcome::contract::{self, Effect, Scenario};
                    let requirement = Requirement::new(ID, 1, 0);
                    assert!(worker.supports_reported_invocation());
                    assert_eq!(
                        worker.invoke_reported(&requirement, "ungranted", "null"),
                        Err(InterfaceError::Denied),
                    );
                    contract::verify(|scenario| {
                        let name = format!("{scenario:?}");
                        let reply = worker.invoke_reported(&requirement, "call", &name);
                        let invalid = matches!(
                            scenario,
                            Scenario::Unanswered
                                | Scenario::UnexplainedFallback
                                | Scenario::ContradictoryDisposition
                        );
                        let effect = match reply {
                            Ok(completion) => {
                                if matches!(
                                    scenario,
                                    Scenario::ExplainedFallback | Scenario::Failed
                                ) {
                                    let explanation = completion.decision.explanation().unwrap();
                                    assert_eq!(explanation.audit_id, Some(17));
                                    assert_eq!(explanation.reason, "Fixture device unavailable");
                                }
                                match completion.result {
                                    Ok(value) if value == "ExplainedFallback" => Effect::Fallback,
                                    Ok(value) if value == "Idle" => Effect::Idle,
                                    Ok(value) if value == name => Effect::Delivered,
                                    Err(InterfaceError::ProviderFailed)
                                        if scenario == Scenario::Failed =>
                                    {
                                        Effect::Failed
                                    }
                                    result => {
                                        panic!("Unexpected provider result for {name}: {result:?}")
                                    }
                                }
                            }
                            Err(InterfaceError::ProviderFailed) => Effect::Failed,
                            reply => panic!("Unexpected result for {name}: {reply:?}"),
                        };
                        (effect, invalid && effect == Effect::Failed)
                    });
                    *decision = vibeshine_sdk::outcome::Decision::fulfilled();
                    Ok(())
                })?
            }
            "provider" => worker::publish_with_context(descriptor(), |ctx| {
                setup(&ctx, fault)?;
                Ok(move |_, decision: &mut vibeshine_sdk::outcome::Decision| {
                    complete_fixture(fault, decision)?;
                    Ok("42".into())
                })
            })?,
            "wrapper" => {
                worker::layer::wrap_with_context(descriptor(), |ctx| {
                    setup(&ctx, fault)?;
                    Ok(
                    move |request: worker::Invocation,
                          next: vibeshine_sdk::hooks::Next<
                        '_,
                        String,
                        Result<String, InterfaceError>,
                    >, decision: &mut vibeshine_sdk::outcome::Decision| {
                        if fault.operation_fails() { complete_fixture(fault, decision)?; }
                        next.call(request.payload)
                    },
                )
                })?
            }
            "observer" => capture_observer::publish_with_context(|ctx| {
                setup(&ctx, fault)?;
                Ok(move |_, decision: &mut vibeshine_sdk::outcome::Decision| {
                    complete_fixture(fault, decision)
                })
            })?,
            "encoder" => vibeshine_sdk::encoder::worker::publish(Encoder(fault))?,
            "state-unanswered" | "state-explained-failure" | "consumer-missing-reason" => {
                Worker::run_with_context(|worker, _, decision| -> Result<(), Error> {
                    use vibeshine_sdk::logging::{FailureAction, Warning};
                    if role == "state-unanswered" {
                        return Ok(());
                    }
                    let reason = if role == "consumer-missing-reason" {
                        assert_eq!(
                            worker.invoke(&Requirement::new(ID, 1, 0), "call", "null")?,
                            "42"
                        );
                        ""
                    } else {
                        "The fixture state operation failed"
                    };
                    *decision = vibeshine_sdk::outcome::Decision::explained(
                        &Logger::with_diagnostics(|_| Err(io::ErrorKind::BrokenPipe.into())),
                        Warning::new(
                            "Fixture operation failed",
                            reason,
                            "The fixture returns a local failure.",
                        )
                        .for_operation("worker.run", FailureAction::FailOperation)
                        .with_audit_id(29),
                    );
                    Err(InterfaceError::ProviderFailed.into())
                })?;
            }
            "consumer" | "state" => {
                Worker::run_with_context(|worker, ctx, decision| -> Result<(), Error> {
                    if let Err(error) = setup(&ctx, fault) {
                        *decision = vibeshine_sdk::outcome::Decision::explained(
                            ctx.logger(),
                            vibeshine_sdk::logging::Warning::new(
                                "Fixture setup failed",
                                &error.to_string(),
                                "The fixture operation stops.",
                            )
                            .for_operation(
                                "worker.run",
                                vibeshine_sdk::logging::FailureAction::FailOperation,
                            ),
                        );
                        return Err(error.into());
                    }
                    complete_fixture(fault, decision)?;
                    if role == "consumer" {
                        let reply = worker.invoke(&Requirement::new(ID, 1, 0), "call", "null");
                        if let Err(error) = reply {
                            assert_eq!(error, InterfaceError::ProviderFailed);
                            *decision = vibeshine_sdk::outcome::Decision::explained(
                                ctx.logger(),
                                vibeshine_sdk::logging::Warning::new(
                                    "Fixture provider failed",
                                    error.reason(),
                                    "The consumer received no result.",
                                )
                                .for_operation(
                                    "worker.run",
                                    vibeshine_sdk::logging::FailureAction::FailOperation,
                                ),
                            );
                            return Err(error.into());
                        }
                        assert_eq!(reply?, "42");
                    } else {
                        worker.put("test", b"usable")?;
                        assert_eq!(worker.get("test")?.as_deref(), Some(b"usable".as_slice()));
                    }
                    Ok(())
                })?
            }
            _ => panic!("unknown fixture role"),
        }
        Ok(())
    }

    fn configure(settings: &PluginSettings, module: &VerifiedModule, role: &str, fault: Scenario) {
        let value = serde_json::to_string(&(role, fault)).unwrap();
        let schema = Schema {
            title: "Lifecycle fixture".into(),
            fields: vec![Field {
                key: "fixture".into(),
                label: "Fixture".into(),
                description: None,
                kind: FieldKind::Text {
                    default: value,
                    max_length: 100,
                },
            }],
            components: vec![Component::Field {
                key: "fixture".into(),
            }],
        };
        settings.register_verified(module, schema).unwrap();
    }

    fn check_role(
        role: &str,
        settings: &PluginSettings,
        module: &VerifiedModule,
        terminal: &VerifiedModule,
        caller: &VerifiedModule,
        encoder: &SignedEncoderProvider,
        records: &Mutex<Vec<(String, Diagnostic)>>,
    ) {
        verify_attempts(|fault| {
            configure(settings, module, role, fault);
            records.lock().unwrap().clear();
            let mut registry = SessionInterfaces::new(None)
                .unwrap()
                .with_settings(settings.clone());
            let grant = Grant {
                interface: ID.into(),
                major: 1,
                operation: "call".into(),
            };
            let start = Instant::now();
            let attempt = || -> Result<(), Error> {
                match role {
                    "observer" => {
                        // Retirement runs outside the capture thread. Retry a
                        // pending claim only before a notification has been sent.
                        let mut observer = loop {
                            match registry.launch_capture_observer(module) {
                                Ok(observer) => break observer,
                                Err(e)
                                    if e.downcast_ref::<io::Error>()
                                        .is_some_and(|e| e.kind() == io::ErrorKind::WouldBlock)
                                        && start.elapsed() < Duration::from_secs(2) =>
                                {
                                    std::thread::sleep(Duration::from_millis(3))
                                }
                                Err(e) => return Err(e),
                            }
                        };
                        let observation = capture_observer::Observation {
                            attempt: 1,
                            source: capture_observer::Source {
                                card: None,
                                connector: 1,
                            },
                            event: capture_observer::Event::Before,
                        };
                        let result = observer
                            .observe(&observation, Instant::now() + Duration::from_millis(200));
                        if fault.operation_fails() {
                            let error = result.as_ref().unwrap_err();
                            assert_eq!(
                                error
                                    .get_ref()
                                    .and_then(|e| e.downcast_ref::<InterfaceError>()),
                                Some(&InterfaceError::ProviderFailed)
                            );
                        }
                        result?;
                    }
                    "encoder" => {
                        let scope = ProviderScope::new(Logger::stderr("test"));
                        let config = EncoderConfig::new(
                            Codec::H264,
                            16,
                            16,
                            FrameRate {
                                numerator: 30,
                                denominator: 1,
                            },
                            500_000,
                            FrameKind::Cpu(PixelFormat::Rgba8),
                        );
                        let mut session = encoder.open("test", &config, &scope.context())?;
                        let result = session.poll();
                        if fault.operation_fails() {
                            assert_eq!(result.as_ref().unwrap_err().audit_id(), Some(17));
                        }
                        result?;
                    }
                    "state" => module.run(settings.database())?,
                    _ => {
                        registry.register(
                            if role == "provider" { module } else { terminal },
                            ID,
                            1,
                        )?;
                        if role == "wrapper" {
                            registry.register_layer(
                                module,
                                ID,
                                1,
                                &["call".into()],
                                &WorkerMedia::default(),
                            )?;
                        }
                        registry.run_consumer(
                            settings.database(),
                            if role == "consumer" { module } else { caller },
                            &[grant],
                        )?;
                    }
                }
                Ok(())
            };
            let result = attempt();
            drop(registry);
            if fault.cleanup_stalls() {
                assert!(
                    start.elapsed() < Duration::from_secs(2),
                    "{role} waited for blocked cleanup"
                );
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let entries = records.lock().unwrap();
                let events = || {
                    entries
                        .iter()
                        .filter(|(owner, _)| owner.ends_with(":lifecycle.subject"))
                        .map(|(_, event)| event)
                };
                let independent = events()
                    .any(|event| matches!(event, Diagnostic::Log(r) if r.message == INDEPENDENT));
                let warning = events().any(|event| matches!(event, Diagnostic::Warning(w) if
                    (w.reason == RELEASE && w.audit_id == Some(73)) || (fault.cleanup_stalls() && w.reason.contains("shutdown deadline")) || (fault.cleanup_panics() && w.reason.contains("cleanup hook panicked"))));
                if independent
                    && (!(fault.cleanup_fails()
                        || fault.cleanup_stalls()
                        || fault.cleanup_panics())
                        || warning)
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "{role} {fault:?}: missing release evidence, result {result:?}, records {entries:?}"
                );
                drop(entries);
                std::thread::sleep(Duration::from_millis(3));
            }
            result.is_ok()
        });
    }

    fn completion_outcomes(
        settings: &PluginSettings,
        terminal: &VerifiedModule,
        subject: &VerifiedModule,
        records: &Mutex<Vec<(String, Diagnostic)>>,
    ) -> Result<(), Error> {
        let mut registry = SessionInterfaces::new(None)?.with_settings(settings.clone());
        registry.register(terminal, ID, 1)?;
        let run = |role: &str| {
            configure(settings, subject, role, Scenario::None);
            if role.starts_with("consumer") {
                registry.run_consumer(
                    settings.database(),
                    subject,
                    &[Grant {
                        interface: ID.into(),
                        major: 1,
                        operation: "call".into(),
                    }],
                )
            } else {
                subject.run(settings.database())
            }
        };

        let error = run("state-unanswered").unwrap_err();
        assert!(error.is::<vibeshine_sdk::outcome::Violation>());
        run("state")?;

        let error = run("state-explained-failure").unwrap_err();
        let explanation = error
            .downcast_ref::<WorkerOperationFailure>()
            .and_then(|failure| failure.explanation.as_ref())
            .unwrap();
        assert_eq!(explanation.reason, "The fixture state operation failed");
        assert_eq!(explanation.audit_id, Some(29));
        run("state")?;

        let error = run("consumer-missing-reason").unwrap_err();
        assert!(
            error
                .downcast_ref::<WorkerOperationFailure>()
                .is_some_and(|failure| failure.explanation.is_none())
        );
        run("consumer")?;

        let deadline = Instant::now() + Duration::from_secs(2);
        for reason in [
            "The operation returned without a disposition",
            "The changed outcome has no reason or effect",
        ] {
            loop {
                if records.lock().unwrap().iter().any(|(owner, event)| {
                    owner.ends_with(":outcome.client")
                        && matches!(event, Diagnostic::Warning(warning)
                        if warning.operation == "worker.run" && warning.reason == reason)
                }) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "missing worker.run violation: {reason}"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        Ok(())
    }

    pub fn run() -> Result<(), Error> {
        if std::env::args().next().as_deref() == Some("/worker") {
            return serve();
        }
        let records = Arc::new(Mutex::new(Vec::new()));
        set_diagnostic_factory({
            let records = records.clone();
            move |owner| {
                let owner = owner.to_owned();
                let records = records.clone();
                Logger::with_diagnostics(move |event| {
                    records.lock().unwrap().push((owner.clone(), event.clone()));
                    Ok(())
                })
            }
        })?;
        let artifact = package_worker(
            VerifiedModule::read_artifact(&std::env::current_exe()?)?,
            br#"{"version":1,"drivers":[],"reuse":"after_process_exit"}"#,
        )?;
        let key = SigningKey::from_bytes(&[41; 32]);
        let verify = |id: &str| -> Result<VerifiedModule, Error> {
            VerifiedModule::verify(
                id,
                &key.verifying_key().to_public_key_pem(Default::default())?,
                artifact.clone(),
                &key.sign(&signing_message(id, &artifact)?).to_bytes(),
            )
        };
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce)?;
        let path = std::env::temp_dir().join(data_encoding::HEXLOWER.encode(&nonce));
        let settings = PluginSettings::new(Database::open(&path)?);
        crate::extensions::verify(&settings, |id| {
            let module = verify(id)?;
            configure(&settings, &module, id, Scenario::None);
            Ok(module)
        })?;
        let module = verify("lifecycle.subject")?;
        let terminal = verify("lifecycle.terminal")?;
        let caller = verify("lifecycle.caller")?;
        let subject = verify("outcome.subject")?;
        let consumer = verify("outcome.client")?;
        let legacy = verify("outcome.legacy")?;
        configure(&settings, &legacy, "old-provider", Scenario::None);
        configure(&settings, &subject, "outcome-provider", Scenario::None);
        configure(&settings, &consumer, "outcome-client", Scenario::None);
        {
            let mut registry = SessionInterfaces::new(None)?.with_settings(settings.clone());
            let error = registry.register(&legacy, ID, 1).unwrap_err();
            assert!(error.to_string().contains("Rebuild"));
            registry.register(&subject, ID, 1)?;
            registry.run_consumer(
                settings.database(),
                &consumer,
                &[Grant {
                    interface: ID.into(),
                    major: 1,
                    operation: "call".into(),
                }],
            )?;
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let events = records.lock().unwrap();
                let causes: Vec<_> = events
                    .iter()
                    .filter_map(|(owner, event)| match event {
                        Diagnostic::Warning(w)
                            if owner.ends_with(":outcome.subject")
                                && w.operation == "call"
                                && w.warning
                                    == "Plugin operation outcome violated its contract" =>
                        {
                            Some(w.reason.as_str())
                        }
                        _ => None,
                    })
                    .collect();
                if causes.len() == 3 {
                    assert_eq!(
                        causes,
                        [
                            "The operation returned without a disposition",
                            "The changed outcome has no reason or effect",
                            "The disposition contradicts the observed operation result"
                        ]
                    );
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "missing operation-specific warnings: {causes:?}"
                );
                drop(events);
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        configure(&settings, &terminal, "provider", Scenario::None);
        completion_outcomes(&settings, &terminal, &consumer, &records)?;
        configure(&settings, &caller, "consumer", Scenario::None);
        // A second launch cannot acquire the same process-scoped resource.
        // A different package can start and stop while the first is alive.
        configure(&settings, &module, "observer", Scenario::None);
        let mut registry = SessionInterfaces::new(None)?.with_settings(settings.clone());
        let observer = registry.launch_capture_observer(&module)?;
        assert!(
            matches!(registry.launch_capture_observer(&module), Err(e) if
            e.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::WouldBlock))
        );
        registry.register(&terminal, ID, 1)?;
        drop(registry);
        drop(observer);
        configure(&settings, &module, "provider", Scenario::None);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let mut replacement = SessionInterfaces::new(None)?.with_settings(settings.clone());
            match replacement.register(&module, ID, 1) {
                Ok(_) => break,
                Err(e)
                    if e.downcast_ref::<io::Error>()
                        .is_some_and(|e| e.kind() == io::ErrorKind::WouldBlock)
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(3));
                }
                Err(e) => return Err(e),
            }
        }
        let encoder =
            SignedEncoderProvider::new(verify("lifecycle.subject")?, None, WorkerMedia::default())?
                .with_settings(settings.clone());
        for role in [
            "provider", "wrapper", "observer", "encoder", "state", "consumer",
        ] {
            check_role(
                role, &settings, &module, &terminal, &caller, &encoder, &records,
            );
        }
        drop(settings);
        std::fs::remove_file(path)?;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn main() -> Result<(), vibeshine_module_state::Error> {
    linux::run()
}
#[cfg(not(target_os = "linux"))]
fn main() {}
