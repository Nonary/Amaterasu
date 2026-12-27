//! The harness signs and runs its own binary as the isolated `/worker`.

#[cfg(target_os = "linux")]
#[path = "fixtures/playback_encoder.rs"]
mod playback;

#[cfg(target_os = "linux")]
fn main() -> Result<(), vibeshine_module_state::Error> {
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use rustix::fs::{MemfdFlags, memfd_create};
    use std::{
        fs::File,
        io::{self, Seek, Write},
        path::Path,
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };
    use vibeshine_module_state::{
        VerifiedModule,
        interfaces::{SignedEncoderProvider, WorkerMedia},
        set_diagnostic_factory, signing_message,
    };
    use vibeshine_sdk::{
        encoder::{worker::publish, *},
        lifecycle::ProviderScope,
        logging::{Diagnostic, FailureAction, Logger},
        outcome::{Decision, Disposition},
        stream::dmabuf::{DmaBufFrame, DmaBufPlane, FrameColor, GammaLut, GammaLutSource},
    };

    if std::env::args().next().as_deref() == Some("/worker") {
        assert!(!Path::new("/dev/dri").exists());
        if let Some(grants) = vibeshine_sdk::privileges::EffectiveGrants::from_env()? {
            assert!(vibeshine_sdk::state::worker::private().is_err());
            assert_eq!(grants.level(), vibeshine_sdk::privileges::Level::User);
            assert_eq!(grants.operations().len(), 1);
            assert!(grants.allows("vibeshine.worker", 1, "encoder"));
        }
        publish(Fixture::default())?;
        return Ok(());
    }

    let diagnostics = Arc::new(Mutex::new(Vec::new()));
    set_diagnostic_factory({
        let diagnostics = diagnostics.clone();
        move |owner| {
            let owner = owner.to_owned();
            let diagnostics = diagnostics.clone();
            Logger::with_diagnostics(move |record| {
                diagnostics
                    .lock()
                    .unwrap()
                    .push((owner.clone(), record.clone()));
                Ok(())
            })
        }
    })?;
    let assert_violation = |operation, reason| {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if diagnostics.lock().unwrap().iter().any(|(owner, event)| {
                owner.ends_with(":fixture.signed-encoder")
                    && matches!(event, Diagnostic::Warning(w) if
                        w.operation == operation
                            && w.warning == "Plugin operation outcome violated its contract"
                            && w.reason == reason)
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Missing {operation} diagnostics: {reason}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };

    let mut scope = ProviderScope::new(Logger::stderr("signed-encoder-test"));
    let artifact = VerifiedModule::read_artifact(&std::env::current_exe()?)?;
    let key = SigningKey::from_bytes(&[24; 32]);
    let id = "fixture.signed-encoder";
    let signature = key.sign(&signing_message(id, &artifact)?).to_bytes();
    let module = VerifiedModule::verify(
        id,
        &key.verifying_key().to_public_key_pem(Default::default())?,
        artifact,
        &signature,
    )?;
    let provider = SignedEncoderProvider::new(module, None, WorkerMedia::default())?;
    assert_eq!(provider.enumerate()?[0].id, "fixture");
    let dimensions = (256, 256);
    let config = EncoderConfig::new(
        Codec::H264,
        dimensions.0,
        dimensions.1,
        FrameRate {
            numerator: 60,
            denominator: 1,
        },
        1_000_000,
        FrameKind::Cpu(PixelFormat::Bgra8),
    );
    provider.probe("fixture", &config, &scope.context())?;
    let mut failed_config = config.clone();
    failed_config
        .tuning
        .insert("fail_open".into(), TuningValue::Bool(true));
    let start = Instant::now();
    let failure = match provider.open("fixture", &failed_config, &scope.context()) {
        Ok(_) => panic!("fixture accepted a requested startup failure"),
        Err(error) => error,
    };
    assert_eq!(failure.reason(), "Fixture open failed after acquisition");
    assert_eq!(failure.audit_id(), Some(73));
    assert!(start.elapsed() < Duration::from_secs(2));

    let bytes = vec![0xcb; 256 * 256 * 4];
    let cpu_frame = |sequence, timestamp_ns| {
        EncoderFrame::Cpu(CpuFrame {
            width: dimensions.0,
            height: dimensions.1,
            format: PixelFormat::Bgra8,
            color: None,
            sequence,
            timestamp_ns,
            bytes: bytes.clone(),
            planes: vec![CpuPlane {
                offset: 0,
                stride: 256 * 4,
            }],
        })
    };
    let mut silent_config = config.clone();
    silent_config
        .tuning
        .insert("missing_submit_disposition".into(), TuningValue::Bool(true));
    let mut silent = provider.open("fixture", &silent_config, &scope.context())?;
    let Err(error) = silent.submit(cpu_frame(6, 88)) else {
        return Err(io::Error::other("The host accepted an unexplained submit status").into());
    };
    assert_eq!(error.kind(), EncoderErrorKind::Interrupted);
    assert_eq!(
        error.reason(),
        "The operation returned without a disposition"
    );
    assert_violation("encoder.submit", error.reason());
    assert!(silent.poll().is_err());

    let mut cpu = provider.open("fixture", &config, &scope.context())?;
    let native_config = EncoderConfig {
        input: FrameKind::DmaBuf,
        ..config.clone()
    };
    let mut native = provider.open("fixture", &native_config, &scope.context())?;
    // A real worker can explain its own failure even when its diagnostic
    // channel drops the record. A later local failure has its own decision.
    let mut submission = Decision::default();
    let error = cpu
        .submit_reported(cpu_frame(5, 87), &mut submission)
        .unwrap_err();
    assert_eq!(error.reason(), "Fixture could not import the frame");
    submission.check_result(false).unwrap();
    let warning = submission.explanation().unwrap();
    assert_eq!(warning.audit_id, Some(37));
    assert_eq!(warning.outcome, "The next frame can still be submitted.");
    let EncoderFrame::Cpu(mut invalid) = cpu_frame(6, 88) else {
        unreachable!()
    };
    invalid.bytes.clear();
    let error = cpu
        .submit_reported(EncoderFrame::Cpu(invalid), &mut submission)
        .unwrap_err();
    assert_eq!(error.kind(), EncoderErrorKind::InvalidInput);
    submission.check_result(false).unwrap();
    assert_eq!(submission.explanation().unwrap().audit_id, None);
    assert_eq!(submission.explanation().unwrap().reason, error.reason());
    let frame = cpu_frame(7, 91);
    let SubmitResult::Busy(frame) = cpu.submit_reported(frame, &mut submission)? else {
        panic!("fixture should return the original frame once")
    };
    assert_eq!(submission, Decision::fulfilled());
    assert!(matches!(cpu.submit(frame)?, SubmitResult::Accepted));
    assert!(cpu.poll()?.is_none());
    assert!(
        !cpu.output_due()?,
        "protocol 1.3 must preserve the provider's lookahead hint"
    );
    assert!(
        !cpu.output_due()?,
        "the readiness snapshot must remain stable until the next operation"
    );
    let output = cpu.poll()?.expect("worker returned an access unit");
    assert_eq!(output.sequence, 7);
    assert_eq!(output.timestamp_ns, 91);
    assert_eq!(output.bytes, bytes);

    let mut no_hint_config = config.clone();
    no_hint_config
        .tuning
        .insert("hint_unavailable".into(), TuningValue::Bool(true));
    let mut no_hint = provider.open("fixture", &no_hint_config, &scope.context())?;
    assert!(no_hint.poll()?.is_none());
    assert!(!no_hint.output_due()?);
    let input = EncoderFrame::Cpu(CpuFrame {
        width: dimensions.0,
        height: dimensions.1,
        format: PixelFormat::Bgra8,
        color: None,
        sequence: 8,
        timestamp_ns: 90,
        bytes: bytes.clone(),
        planes: vec![CpuPlane {
            offset: 0,
            stride: 256 * 4,
        }],
    });
    let SubmitResult::Busy(input) = no_hint.submit(input)? else {
        panic!("expected first attempt to be busy")
    };
    assert!(matches!(no_hint.submit(input)?, SubmitResult::Accepted));
    assert_eq!(no_hint.poll()?.unwrap().sequence, 8);
    no_hint.cleanup().unwrap();

    let mut due_config = config.clone();
    due_config
        .tuning
        .insert("output_due".into(), TuningValue::Bool(true));
    let mut due_cpu = provider.open("fixture", &due_config, &scope.context())?;
    let due_frame = EncoderFrame::Cpu(CpuFrame {
        width: dimensions.0,
        height: dimensions.1,
        format: PixelFormat::Bgra8,
        color: None,
        sequence: 9,
        timestamp_ns: 92,
        bytes: bytes.clone(),
        planes: vec![CpuPlane {
            offset: 0,
            stride: 256 * 4,
        }],
    });
    let SubmitResult::Busy(due_frame) = due_cpu.submit(due_frame)? else {
        panic!("fixture should return the original frame once")
    };
    assert!(matches!(due_cpu.submit(due_frame)?, SubmitResult::Accepted));
    assert!(due_cpu.poll()?.is_none());
    assert!(
        due_cpu.output_due()? && due_cpu.output_due()?,
        "protocol 1.3 must preserve a true provider readiness hint"
    );
    let output = due_cpu.poll()?.expect("worker returned a due access unit");
    assert_eq!(output.sequence, 9);
    assert_eq!(output.timestamp_ns, 92);
    assert_eq!(output.bytes, bytes);
    assert!(matches!(due_cpu.drain()?, DrainResult::Complete));
    due_cpu.cleanup().unwrap();

    let settings = RtxHdrSettings {
        enabled: true,
        peak_brightness: 1400,
        ..Default::default()
    };
    let context = scope.context();
    let mut control_decision = Decision::default();
    assert_eq!(
        cpu.control_reported(
            EncoderControl::SetRtxHdr(RtxHdrSettings {
                peak_brightness: 1200,
                ..settings
            }),
            context.logger(),
            &mut control_decision,
        )?,
        ControlResult::Applied
    );
    assert_eq!(
        control_decision.disposition(),
        Disposition::Changed(FailureAction::UseFallback)
    );
    let explanation = control_decision.explanation().unwrap();
    assert_eq!(
        explanation.reason,
        "The fixture cannot use the requested HDR path"
    );
    assert_eq!(
        explanation.outcome,
        "A compatible HDR path applies the settings."
    );
    assert_eq!(explanation.audit_id, Some(41));
    assert!(matches!(
        cpu.submit(cpu_frame(10, 93))?,
        SubmitResult::Accepted
    ));
    let output = cpu
        .poll()?
        .expect("fallback worker returned a coded access unit");
    assert_eq!((output.sequence, output.timestamp_ns), (10, 93));
    assert_eq!(output.bytes[..2], 1000i16.to_le_bytes());

    let error = cpu
        .control_reported(
            EncoderControl::SetRtxHdr(RtxHdrSettings {
                peak_brightness: 1300,
                ..settings
            }),
            context.logger(),
            &mut Decision::default(),
        )
        .unwrap_err();
    assert_eq!(error.kind(), EncoderErrorKind::Failed);
    assert_eq!(
        error.reason(),
        "The operation returned without a disposition"
    );
    assert_violation("encoder.control", error.reason());
    assert_eq!(
        cpu.control(EncoderControl::SetRtxHdr(settings))?,
        ControlResult::Applied
    );
    assert!(matches!(
        cpu.submit(cpu_frame(11, 94))?,
        SubmitResult::Accepted
    ));
    let output = cpu
        .poll()?
        .expect("recovered worker returned a coded access unit");
    assert_eq!((output.sequence, output.timestamp_ns), (11, 94));
    assert_eq!(output.bytes[..2], 1400i16.to_le_bytes());
    let invalid = RtxHdrSettings {
        peak_brightness: 2001,
        ..settings
    };
    assert_eq!(
        cpu.control(EncoderControl::SetRtxHdr(invalid))
            .unwrap_err()
            .kind(),
        EncoderErrorKind::InvalidInput
    );
    assert!(matches!(cpu.drain()?, DrainResult::Complete));

    let payload = |bytes: &[u8]| -> std::io::Result<_> {
        let mut file = File::from(memfd_create("encoder-plane-fixture", MemfdFlags::CLOEXEC)?);
        file.write_all(bytes)?;
        file.rewind()?;
        Ok(file.into())
    };
    let dma_frame = || -> std::io::Result<_> {
        Ok(EncoderFrame::DmaBuf(DmaBufFrame {
            width: 256,
            height: 256,
            fourcc: u32::from_le_bytes(*b"AR24"),
            modifier: 71,
            sequence: 8,
            timestamp_ns: 92,
            color: FrameColor::Bt2020Pq([17; 32]),
            gamma_lut: GammaLut::new(
                GammaLutSource {
                    drm_card: 2,
                    crtc_id: 34,
                    blob_id: 57,
                },
                vec![[0; 3], [40_000, 45_000, 50_000]],
            ),
            planes: vec![DmaBufPlane {
                dma_buf: payload(b"plane")?,
                acquire_fence: Some(payload(b"fence")?),
                pitch: 1024,
                offset: 0,
            }],
        }))
    };
    assert!(matches!(
        native.submit(dma_frame()?)?,
        SubmitResult::Accepted
    ));
    let output = native.poll()?.expect("worker returned an access unit");
    assert_eq!(output.sequence, 8);
    assert_eq!(output.timestamp_ns, 92);
    assert_eq!(output.bytes, b"planefence");

    assert_eq!(
        cpu.control(EncoderControl::RequestKeyframe)?,
        ControlResult::Applied
    );
    let start = Instant::now();
    cpu.cleanup().unwrap();
    assert!(start.elapsed() < Duration::from_millis(500));
    let error = cpu
        .control_reported(
            EncoderControl::RequestKeyframe,
            context.logger(),
            &mut control_decision,
        )
        .unwrap_err();
    control_decision.check_result(false).unwrap();
    assert_eq!(
        control_decision.explanation().unwrap().reason,
        error.reason()
    );
    assert_eq!(control_decision.explanation().unwrap().audit_id, None);
    assert!(matches!(
        native.submit(dma_frame()?)?,
        SubmitResult::Accepted
    ));
    assert_eq!(native.poll()?.unwrap().bytes, b"planefence");
    playback::exercise(&scope.context(), &native_config, dma_frame)?;
    scope.finish();
    println!(
        "Signed encoder control, CPU frames, descriptor ownership and bounded retirement passed."
    );
    Ok(())
}

#[cfg(target_os = "linux")]
use vibeshine_sdk::{
    encoder::*,
    lifecycle::{CleanupResult, ProviderContext},
};

#[cfg(target_os = "linux")]
#[derive(Default)]
struct Fixture {
    phase: std::sync::atomic::AtomicU8,
}
#[cfg(target_os = "linux")]
impl EncoderProvider for Fixture {
    fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
        self.phase.store(1, std::sync::atomic::Ordering::Relaxed);
        Ok(vec![EncoderCandidate {
            id: "fixture".into(),
            name: "Transport test encoder".into(),
            hardware: false,
            codecs: vec![Codec::H264],
            inputs: vec![FrameKind::Cpu(PixelFormat::Bgra8), FrameKind::DmaBuf],
        }])
    }
    fn probe(
        &self,
        candidate: &str,
        config: &EncoderConfig,
        context: &ProviderContext,
    ) -> EncoderResult<()> {
        assert_eq!(candidate, "fixture");
        if config.tuning.contains_key("require_handoff") {
            assert_eq!(self.phase.swap(2, std::sync::atomic::Ordering::Relaxed), 1);
        }
        if config.tuning.contains_key("failed_probe_cleanup") {
            context.defer_cleanup(|| {
                Err(vibeshine_sdk::lifecycle::CleanupFailure::new(
                    "probe cleanup failed",
                ))
            });
        }
        if config.tuning.contains_key("slow_probe_cleanup") {
            context.defer_cleanup(|| {
                std::thread::sleep(std::time::Duration::from_secs(3));
                Ok(())
            });
        }
        config.validate()
    }
    fn open(
        &self,
        candidate: &str,
        config: &EncoderConfig,
        context: &ProviderContext,
    ) -> EncoderResult<Box<dyn EncoderSession>> {
        assert_eq!(candidate, "fixture");
        config.validate()?;
        if config.tuning.contains_key("require_handoff") {
            assert_eq!(self.phase.load(std::sync::atomic::Ordering::Relaxed), 2);
        } else {
            assert_eq!(self.phase.load(std::sync::atomic::Ordering::Relaxed), 0);
        }
        if config.tuning.contains_key("fail_open") {
            context.defer_cleanup(|| {
                std::thread::sleep(std::time::Duration::from_secs(3));
                Ok(())
            });
            return Err(EncoderError::new(
                EncoderErrorKind::Failed,
                "Fixture open failed after acquisition",
            )
            .with_audit_id(73));
        }
        Ok(Box::new(Session {
            output: None,
            effective_peak: None,
            busy: config.input == FrameKind::Cpu(PixelFormat::Bgra8),
            missing_submit_disposition: config.tuning.contains_key("missing_submit_disposition"),
            hint_unavailable: config.tuning.contains_key("hint_unavailable"),
            output_due: matches!(
                config.tuning.get("output_due"),
                Some(TuningValue::Bool(true))
            ),
            hold_first_poll: config.input == FrameKind::Cpu(PixelFormat::Bgra8),
            stall_retirement: false,
        }))
    }
}
#[cfg(target_os = "linux")]
struct Session {
    output: Option<AccessUnit>,
    effective_peak: Option<i16>,
    busy: bool,
    missing_submit_disposition: bool,
    output_due: bool,
    hint_unavailable: bool,
    hold_first_poll: bool,
    stall_retirement: bool,
}
#[cfg(target_os = "linux")]
impl EncoderSession for Session {
    fn submit_reported(
        &mut self,
        frame: EncoderFrame,
        decision: &mut vibeshine_sdk::outcome::Decision,
    ) -> EncoderResult<SubmitResult> {
        if frame.sequence() == 5 {
            use vibeshine_sdk::logging::{FailureAction, Logger};
            let error = EncoderError::new(
                EncoderErrorKind::InvalidInput,
                "Fixture could not import the frame",
            );
            *decision = vibeshine_sdk::outcome::Decision::explained(
                &Logger::with_diagnostics(|_| Err(std::io::ErrorKind::BrokenPipe.into())),
                error
                    .warning(
                        "encoder.submit",
                        FailureAction::FailOperation,
                        "Skipped fixture frame",
                        "The next frame can still be submitted.",
                    )
                    .with_audit_id(37),
            );
            return Err(error);
        }
        if std::mem::take(&mut self.busy) {
            if self.missing_submit_disposition {
                return Ok(SubmitResult::Busy(frame));
            }
            return Ok(decision.fulfill(SubmitResult::Busy(frame)));
        }
        let (mut bytes, sequence, timestamp_ns) = match frame {
            EncoderFrame::Cpu(frame) => (frame.bytes, frame.sequence, frame.timestamp_ns),
            EncoderFrame::DmaBuf(frame) => {
                use std::{fs::File, io::Read};
                use vibeshine_sdk::stream::dmabuf::FrameColor;
                assert_eq!(frame.color, FrameColor::Bt2020Pq([17; 32]));
                assert_eq!(frame.modifier, 71);
                let gamma = frame
                    .gamma_lut
                    .as_ref()
                    .expect("worker received the calibrated LUT");
                assert_eq!(
                    (
                        gamma.source().drm_card,
                        gamma.source().crtc_id,
                        gamma.source().blob_id
                    ),
                    (2, 34, 57)
                );
                assert_eq!(gamma.entries(), &[[0; 3], [40_000, 45_000, 50_000]]);
                let plane = frame.planes.into_iter().next().unwrap();
                assert_eq!(plane.pitch, 1024);
                let mut bytes = Vec::new();
                File::from(plane.dma_buf).read_to_end(&mut bytes).unwrap();
                File::from(plane.acquire_fence.unwrap())
                    .read_to_end(&mut bytes)
                    .unwrap();
                (bytes, frame.sequence, frame.timestamp_ns)
            }
            _ => unreachable!(),
        };
        if let Some(peak) = self.effective_peak {
            bytes[..2].copy_from_slice(&peak.to_le_bytes());
        }
        self.output = Some(AccessUnit {
            bytes,
            sequence,
            timestamp_ns,
            keyframe: true,
            after_reference_invalidation: false,
            pyrowave: None,
        });
        Ok(decision.fulfill(SubmitResult::Accepted))
    }
    fn poll(&mut self) -> EncoderResult<Option<AccessUnit>> {
        if std::mem::take(&mut self.hold_first_poll) {
            return Ok(None);
        }
        Ok(self.output.take())
    }
    fn output_due(&mut self) -> EncoderResult<bool> {
        if self.hint_unavailable {
            return Err(EncoderError::new(
                EncoderErrorKind::Failed,
                "Fixture readiness unavailable",
            ));
        }
        Ok(self.output_due)
    }
    fn control(&mut self, command: EncoderControl) -> EncoderResult<ControlResult> {
        match command {
            EncoderControl::RequestKeyframe => (),
            EncoderControl::SetRtxHdr(settings) => {
                assert!(settings.enabled);
                assert_eq!(settings.peak_brightness, 1400);
                self.effective_peak = Some(settings.peak_brightness);
            }
            _ => panic!("unexpected fixture control"),
        }
        self.stall_retirement = true;
        Ok(ControlResult::Applied)
    }
    fn control_reported(
        &mut self,
        command: EncoderControl,
        _: &vibeshine_sdk::logging::Logger,
        decision: &mut vibeshine_sdk::outcome::Decision,
    ) -> EncoderResult<ControlResult> {
        use vibeshine_sdk::logging::{FailureAction, Logger, Warning};
        use vibeshine_sdk::outcome::Decision;
        if let EncoderControl::SetRtxHdr(settings) = command {
            if settings.peak_brightness == 1200 {
                self.effective_peak = Some(1000);
                *decision = Decision::explained(
                    &Logger::with_diagnostics(|_| Err(std::io::ErrorKind::BrokenPipe.into())),
                    Warning::new(
                        "Applied the settings through a fallback",
                        "The fixture cannot use the requested HDR path",
                        "A compatible HDR path applies the settings.",
                    )
                    .for_operation("encoder.control", FailureAction::UseFallback)
                    .with_audit_id(41),
                );
                return Ok(ControlResult::Applied);
            }
            if settings.peak_brightness == 1300 {
                return Ok(ControlResult::Applied);
            }
        }
        self.control(command).map(|result| decision.fulfill(result))
    }
    fn drain(&mut self) -> EncoderResult<DrainResult> {
        Ok(self
            .output
            .take()
            .map_or(DrainResult::Complete, DrainResult::Output))
    }
    fn cleanup(&mut self) -> CleanupResult {
        if self.stall_retirement {
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
        Ok(())
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {}
