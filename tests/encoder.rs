use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use streaming_host_network_reporting::{Condition, ReasonCode};
use streaming_host_sdk::encoder::{
    AccessUnit, Codec, ColorInfo, ControlResult, CpuFrame, CpuPlane, DrainResult, EncoderCandidate,
    EncoderConfig, EncoderControl, EncoderError, EncoderErrorKind, EncoderFrame, EncoderHooks,
    EncoderProvider, EncoderResult, EncoderSession, FrameKind, FrameRate, PixelFormat,
    SubmitResult,
};
use streaming_host_sdk::lifecycle::{
    CleanupResult, ProviderContext, ResourceReuse,
    contract::{self, Fixture},
};
use streaming_host_sdk::logging::{Diagnostic, FailureAction, Logger, Warning};
use streaming_host_sdk::outcome::{Decision as OperationDecision, Disposition};
use vibeshine::encoder::{EncoderFailure, EncoderRegistry, EncoderSelection};
use vibeshine::stream_layers::LayerError;
use vibeshine::{Decision, HostEvidence, MemoryAuditRecorder, NetworkHost, StderrEmergencyLog};

const INPUT: FrameKind = FrameKind::Cpu(PixelFormat::Rgba8);

fn config() -> EncoderConfig {
    EncoderConfig::new(
        Codec::H264,
        16,
        16,
        FrameRate {
            numerator: 60,
            denominator: 1,
        },
        400_000,
        INPUT,
    )
}

fn frame(sequence: u64) -> EncoderFrame {
    EncoderFrame::Cpu(CpuFrame {
        width: 16,
        height: 16,
        format: PixelFormat::Rgba8,
        sequence,
        timestamp_ns: sequence * 100,
        color: Some(ColorInfo::default()),
        bytes: vec![0; 16 * 16 * 4],
        planes: vec![CpuPlane {
            offset: 0,
            stride: 16 * 4,
        }],
    })
}

fn authority() -> (NetworkHost, Arc<MemoryAuditRecorder>) {
    let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(64).unwrap()));
    (
        NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog)),
        audit,
    )
}

fn silent() -> Logger {
    Logger::new(|_| Ok(()))
}

#[test]
fn withdrawn_playback_hints_reopen_the_encoder_and_unsupported_hints_keep_the_baseline() {
    use streaming_host_sdk::session::ColorMatrix;
    use vibeshine::encoder::EncoderHints;

    struct Inspect {
        provider: Arc<Provider>,
        refuse: Option<&'static str>,
        opened: mpsc::Sender<EncoderConfig>,
    }
    impl EncoderProvider for Inspect {
        fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
            self.provider.enumerate()
        }
        fn resource_reuse(&self, _: &str, _: &EncoderConfig) -> ResourceReuse {
            ResourceReuse::Independent
        }
        fn probe(&self, id: &str, cfg: &EncoderConfig, ctx: &ProviderContext) -> EncoderResult<()> {
            if !cfg.low_latency && self.refuse == Some("probe") {
                return Err(EncoderError::new(
                    EncoderErrorKind::Unsupported,
                    "Latency mode unsupported",
                ));
            }
            self.provider.probe(id, cfg, ctx)
        }
        fn open(
            &self,
            id: &str,
            cfg: &EncoderConfig,
            ctx: &ProviderContext,
        ) -> EncoderResult<Box<dyn EncoderSession>> {
            if !cfg.low_latency && self.refuse == Some("open") {
                return Err(EncoderError::new(
                    EncoderErrorKind::Unavailable,
                    "Latency mode unavailable",
                ));
            }
            self.opened.send(cfg.clone()).unwrap();
            self.provider.open(id, cfg, ctx)
        }
    }
    for refuse in [None, Some("probe"), Some("open")] {
        let (host, _) = authority();
        let (opened, configs) = mpsc::channel();
        let mut registry = EncoderRegistry::default();
        let provider = Inspect {
            provider: Provider::new(None, false),
            refuse,
            opened,
        };
        registry.add_builtin(
            "test",
            Arc::new(provider),
            Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into())),
        );
        registry.set_color_matrix_support(|_, _| true);
        let mut cfg = config();
        let matrix = ColorMatrix::new([[500, 0, 0, 500], [0, 500, 0, 0], [0, 0, 500, 0]]).unwrap();
        matrix.write_tuning(&mut cfg.tuning);
        let live = Arc::new(AtomicBool::new(true));
        let gate = live.clone();
        registry.set_hint_source(move || {
            let allowed = gate.load(Ordering::Acquire);
            EncoderHints {
                low_latency: allowed.then_some(false),
                intra_refresh: allowed.then_some(true),
                withdraw_color: !allowed,
            }
        });
        let video = registry
            .start(cfg, host.manage_request(|_| panic!("unexpected denial")))
            .unwrap();
        video
            .activate(host.manage_session(|_| panic!("unexpected termination")))
            .unwrap();
        let first = configs.try_recv().unwrap();
        assert_eq!(first.low_latency, refuse.is_some());
        assert_eq!(first.intra_refresh, refuse.is_none());
        assert_eq!(ColorMatrix::from_tuning(&first.tuning), Some(matrix));
        assert_eq!(video.encode(frame(1)).unwrap().unwrap()[0].sequence, 1);
        assert!(configs.try_recv().is_err());
        live.store(false, Ordering::Release);
        assert_eq!(video.encode(frame(2)).unwrap().unwrap()[0].sequence, 2);
        let restored = configs.try_recv().unwrap();
        assert!(restored.low_latency && !restored.intra_refresh);
        assert!(ColorMatrix::from_tuning(&restored.tuning).is_none());
        assert_eq!(video.encode(frame(3)).unwrap().unwrap()[0].sequence, 3);
        assert!(configs.try_recv().is_err());
    }
}

#[derive(Clone, Copy)]
enum FaultyBusyReply {
    MissingDisposition,
    ChangedTimestamp,
}

struct Provider {
    reuse: ResourceReuse,
    lifecycle: Option<Fixture>,
    probe_error: Option<EncoderErrorKind>,
    probe_reason: &'static str,
    probes: AtomicUsize,
    hardware: bool,
    input: FrameKind,
    fail_encode: bool,
    submit_error: std::sync::Mutex<Option<EncoderErrorKind>>,
    submit_reason: &'static str,
    busy_first_frame: AtomicBool,
    faulty_busy_once: std::sync::Mutex<Option<FaultyBusyReply>>,
    accepted_without_output: AtomicBool,
    interrupt_once: AtomicBool,
    corrupt_timing: AtomicBool,
    hint_unavailable: AtomicBool,
    reorder_output: AtomicBool,
    stalled_probe_cleanup: std::sync::Mutex<Option<mpsc::Receiver<()>>>,
    stalled_cleanup: std::sync::Mutex<Option<mpsc::Receiver<()>>>,
}

impl Provider {
    fn new(probe_error: Option<EncoderErrorKind>, fail_encode: bool) -> Arc<Self> {
        Arc::new(Self {
            reuse: ResourceReuse::Independent,
            lifecycle: None,
            probe_error,
            probe_reason: "The fixture device could not complete its probe",
            probes: AtomicUsize::new(0),
            hardware: false,
            input: INPUT,
            fail_encode,
            submit_error: Default::default(),
            submit_reason: "The fixture device stopped producing output",
            busy_first_frame: AtomicBool::new(false),
            faulty_busy_once: Default::default(),
            accepted_without_output: AtomicBool::new(false),
            interrupt_once: AtomicBool::new(false),
            corrupt_timing: AtomicBool::new(false),
            hint_unavailable: AtomicBool::new(false),
            reorder_output: AtomicBool::new(false),
            stalled_probe_cleanup: Default::default(),
            stalled_cleanup: Default::default(),
        })
    }
}

impl EncoderProvider for Provider {
    fn resource_reuse(&self, _: &str, _: &EncoderConfig) -> ResourceReuse {
        self.reuse.clone()
    }

    fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
        Ok(vec![EncoderCandidate {
            id: "h264".into(),
            name: "Fixture encoder".into(),
            hardware: self.hardware,
            codecs: vec![Codec::H264],
            inputs: vec![self.input],
        }])
    }

    fn probe(&self, _: &str, _: &EncoderConfig, ctx: &ProviderContext) -> EncoderResult<()> {
        self.probes.fetch_add(1, Ordering::Relaxed);
        if let Some(blocked) = self.stalled_probe_cleanup.lock().unwrap().take() {
            ctx.defer_cleanup(move || {
                let _ = blocked.recv_timeout(Duration::from_secs(3));
                Ok(())
            });
        }
        if let Some(kind) = self.probe_error {
            let error = EncoderError::new(kind, self.probe_reason).with_audit_id(123);
            error.warn(
                ctx.logger(),
                "fixture.probe",
                "Probe failed",
                "This test backend is unavailable.",
            );
            return Err(error);
        }
        Ok(())
    }

    fn open(
        &self,
        _: &str,
        _: &EncoderConfig,
        ctx: &ProviderContext,
    ) -> EncoderResult<Box<dyn EncoderSession>> {
        if let Some(fixture) = &self.lifecycle {
            fixture
                .prepare_with_cleanup_hook(ctx)
                .and_then(|()| fixture.start())
                .map_err(|e| EncoderError::new(EncoderErrorKind::Interrupted, e.to_string()))?;
        }
        Ok(Box::new(Session {
            lifecycle: self.lifecycle.clone(),
            submit_reason: self.submit_reason,
            encode_error: if let Some(kind) = *self.submit_error.lock().unwrap() {
                Some(kind)
            } else if self.interrupt_once.swap(false, Ordering::Relaxed) {
                Some(EncoderErrorKind::Interrupted)
            } else {
                self.fail_encode.then_some(EncoderErrorKind::Failed)
            },
            corrupt_timing: self.corrupt_timing.load(Ordering::Relaxed),
            busy_first_frame: self.busy_first_frame.load(Ordering::Relaxed),
            faulty_busy_once: self.faulty_busy_once.lock().unwrap().take(),
            accepted_without_output: self.accepted_without_output.load(Ordering::Relaxed),
            accepted_without_output_seen: false,
            hint_unavailable: self.hint_unavailable.load(Ordering::Relaxed),
            reorder_output: self.reorder_output.load(Ordering::Relaxed),
            stalled_cleanup: self.stalled_cleanup.lock().unwrap().take(),
            output: None,
            delayed: None,
            logger: ctx.logger().clone(),
        }))
    }
}

struct Session {
    lifecycle: Option<Fixture>,
    encode_error: Option<EncoderErrorKind>,
    submit_reason: &'static str,
    corrupt_timing: bool,
    busy_first_frame: bool,
    faulty_busy_once: Option<FaultyBusyReply>,
    accepted_without_output: bool,
    accepted_without_output_seen: bool,
    hint_unavailable: bool,
    reorder_output: bool,
    output: Option<AccessUnit>,
    delayed: Option<AccessUnit>,
    stalled_cleanup: Option<mpsc::Receiver<()>>,
    logger: Logger,
}

impl EncoderSession for Session {
    fn submit_reported(
        &mut self,
        frame: EncoderFrame,
        decision: &mut OperationDecision,
    ) -> EncoderResult<SubmitResult> {
        if let Some(fixture) = &self.lifecycle {
            let result = fixture
                .operate()
                .map_err(|e| EncoderError::new(EncoderErrorKind::InvalidInput, e.to_string()));
            if let Err(error) = result {
                *decision = OperationDecision::explained(
                    &self.logger,
                    Warning::new(
                        "Fixture operation failed",
                        "The controlled operation failed",
                        "The fixture does not accept the submitted frame.",
                    )
                    .for_operation("fixture.submit", FailureAction::FailOperation),
                );
                return Err(error);
            }
        }
        match self.faulty_busy_once.take() {
            Some(FaultyBusyReply::MissingDisposition) => return Ok(SubmitResult::Busy(frame)),
            Some(FaultyBusyReply::ChangedTimestamp) => {
                let EncoderFrame::Cpu(mut frame) = frame else {
                    panic!("the fixture accepts CPU frames");
                };
                frame.timestamp_ns += 1;
                return Ok(decision.fulfill(SubmitResult::Busy(EncoderFrame::Cpu(frame))));
            }
            None => {}
        }
        if self.busy_first_frame && frame.sequence() == 1 {
            return Ok(decision.fulfill(SubmitResult::Busy(frame)));
        }
        if self.accepted_without_output && self.accepted_without_output_seen {
            return Ok(decision.fulfill(SubmitResult::Busy(frame)));
        }
        if self.accepted_without_output {
            self.accepted_without_output_seen = true;
        }
        if let Some(kind) = self.encode_error {
            let mut error = EncoderError::new(kind, self.submit_reason);
            if kind == EncoderErrorKind::Unsupported {
                error = error.with_requirement("Preserve the requested source color space");
            }
            let mut warning = error.warning(
                "fixture.submit",
                FailureAction::FailOperation,
                "Encode failed",
                "This frame is unavailable.",
            );
            if kind == EncoderErrorKind::Unsupported {
                // The provider's explanation can be the only source of correlation.
                warning = warning.with_audit_id(77);
            }
            *decision = OperationDecision::explained(&self.logger, warning);
            return Err(error);
        }
        let output = AccessUnit {
            bytes: vec![0, 0, 0, 1, 0x65],
            sequence: frame.sequence(),
            timestamp_ns: frame.timestamp_ns() + u64::from(self.corrupt_timing),
            keyframe: true,
            after_reference_invalidation: false,
            pyrowave: None,
        };
        if !self.accepted_without_output {
            if self.reorder_output && output.sequence == 2 {
                self.delayed = Some(output);
            } else {
                self.output = Some(output);
            }
        }
        Ok(decision.fulfill(SubmitResult::Accepted))
    }
    fn poll(&mut self) -> EncoderResult<Option<AccessUnit>> {
        let output = self.output.take();
        if output.as_ref().is_some_and(|unit| unit.sequence == 3) {
            self.output = self.delayed.take();
        }
        Ok(output)
    }

    fn control_reported(
        &mut self,
        control: EncoderControl,
        logger: &Logger,
        decision: &mut OperationDecision,
    ) -> EncoderResult<ControlResult> {
        match control {
            EncoderControl::InvalidateReferences { .. } => {
                *decision = OperationDecision::explained(
                    logger,
                    Warning::new(
                        "Fixture could not invalidate references",
                        "The current reference range cannot be invalidated",
                        "The next frame will be a keyframe.",
                    )
                    .for_operation("encoder.control", FailureAction::UseFallback)
                    .with_audit_id(54),
                );
                Ok(ControlResult::Applied)
            }
            EncoderControl::SetBitrate(550_000) => {
                *decision = OperationDecision::explained(
                    logger,
                    Warning::new(
                        "Fixture could not set bitrate",
                        "The mock driver cannot settle this change",
                        "The existing bitrate stays active.",
                    )
                    .for_operation("encoder.control", FailureAction::FailOperation)
                    .with_audit_id(55),
                );
                Err(EncoderError::new(
                    EncoderErrorKind::Unsupported,
                    "Driver refused the control",
                ))
            }
            EncoderControl::SetBitrate(600_000) => {
                let reason = format!("{}⚠️{}", "é".repeat(127), "é".repeat(91));
                *decision = OperationDecision::explained(
                    logger,
                    Warning::new("Reopen needed", &reason, "Host can reopen.")
                        .for_operation("encoder.control", FailureAction::Degrade)
                        .with_audit_id(56),
                );
                Ok(ControlResult::Reopen)
            }
            EncoderControl::SetBitrate(_) => Ok(ControlResult::Applied),
            _ => Ok(decision.fulfill(ControlResult::Applied)),
        }
    }
    fn output_due(&mut self) -> EncoderResult<bool> {
        if self.hint_unavailable {
            return Err(EncoderError::new(
                EncoderErrorKind::Failed,
                "Fixture readiness query failed",
            ));
        }
        Ok(true)
    }
    fn drain(&mut self) -> EncoderResult<DrainResult> {
        Ok(DrainResult::Complete)
    }
    fn cleanup(&mut self) -> CleanupResult {
        if let Some(release) = self.stalled_cleanup.take() {
            let _ = release.recv_timeout(Duration::from_secs(3));
        }
        if let Some(fixture) = &self.lifecycle {
            fixture.cleanup()?;
        }
        Ok(())
    }
}

struct BlockingProvider {
    inner: Arc<Provider>,
    entered: mpsc::Sender<()>,
    release: std::sync::Mutex<Option<mpsc::Receiver<()>>>,
}

impl EncoderProvider for BlockingProvider {
    fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
        self.inner.enumerate()
    }
    fn probe(
        &self,
        candidate: &str,
        config: &EncoderConfig,
        ctx: &ProviderContext,
    ) -> EncoderResult<()> {
        self.inner.probe(candidate, config, ctx)
    }
    fn open(
        &self,
        candidate: &str,
        config: &EncoderConfig,
        ctx: &ProviderContext,
    ) -> EncoderResult<Box<dyn EncoderSession>> {
        Ok(Box::new(BlockingSession {
            inner: self.inner.open(candidate, config, ctx)?,
            entered: self.entered.clone(),
            release: self.release.lock().unwrap().take(),
        }))
    }
}

struct BlockingSession {
    inner: Box<dyn EncoderSession>,
    entered: mpsc::Sender<()>,
    release: Option<mpsc::Receiver<()>>,
}

impl EncoderSession for BlockingSession {
    fn submit_reported(
        &mut self,
        frame: EncoderFrame,
        decision: &mut streaming_host_sdk::outcome::Decision,
    ) -> EncoderResult<SubmitResult> {
        if let Some(release) = self.release.take() {
            self.entered.send(()).unwrap();
            let _ = release.recv_timeout(Duration::from_secs(3));
        }
        self.inner.submit_reported(frame, decision)
    }
    fn poll(&mut self) -> EncoderResult<Option<AccessUnit>> {
        self.inner.poll()
    }
    fn drain(&mut self) -> EncoderResult<DrainResult> {
        self.inner.drain()
    }
    fn cleanup(&mut self) -> CleanupResult {
        self.inner.cleanup()
    }
}

#[test]
fn output_poll_receipt_is_bounded_while_video_worker_is_busy() {
    let (host, _) = authority();
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let mut registry = EncoderRegistry::default();
    registry.add(
        "blocking",
        Arc::new(BlockingProvider {
            inner: Provider::new(None, false),
            entered: entered_tx,
            release: std::sync::Mutex::new(Some(release_rx)),
        }),
        silent(),
    );
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected denial")),
        )
        .unwrap();
    let encode = video.video().encode(frame(1)).unwrap();
    entered.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(matches!(
        encode.wait_timeout(Duration::from_millis(10)),
        Err(LayerError::TimedOut(_))
    ));

    let started = Instant::now();
    let pending = video.request_output().unwrap();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(matches!(
        pending.wait_timeout(Duration::from_millis(10)),
        Err(LayerError::TimedOut(_))
    ));
    let started = Instant::now();
    assert!(matches!(
        video.request_output(),
        Err(LayerError::Busy("video"))
    ));
    assert!(started.elapsed() < Duration::from_secs(1));
    let Err((LayerError::Busy("video"), returned)) = video.video().try_encode(frame(2)) else {
        panic!("a full queue must return the unaccepted frame");
    };
    assert_eq!(returned.sequence(), 2);
    release.send(()).unwrap();
    // Synchronize with both accepted operations before dropping their provider.
    assert_eq!(video.selected().unwrap(), "blocking/h264");
}

#[test]
fn a_timed_out_encoder_cannot_reject_a_later_play_attempt() {
    use std::io::{self, Read, Write};
    use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpStream};
    use streaming_host_sdk::{
        network::Purpose,
        rtsp::{RtspResponse, RtspServer},
    };
    use vibeshine::{PluginNetworkGrants, RtspExchangeCodec, RtspExchangeReply};

    struct Loopback;
    impl RtspExchangeCodec for Loopback {
        fn open(&mut self, wire: &mut dyn Read) -> io::Result<Option<Vec<u8>>> {
            let mut payload = Vec::new();
            wire.read_to_end(&mut payload)?;
            Ok(Some(payload))
        }
        fn seal(&mut self, response: &[u8]) -> io::Result<Vec<u8>> {
            Ok(response.to_vec())
        }
    }

    let (host, audit) = authority();
    let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    let mut grants = PluginNetworkGrants::default();
    grants.allow_rtsp(bind, [bind.ip()]);
    let server = host
        .plugin_network("encoder retry fixture", grants)
        .serve_governed_rtsp(bind, &Purpose::new("Negotiate PLAY").unwrap())
        .unwrap();
    let mut wire = TcpStream::connect(server.local_addr()).unwrap();
    wire.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    wire.write_all(b"PLAY / RTSP/1.0\r\nCSeq: 1\r\n\r\n")
        .unwrap();
    wire.shutdown(Shutdown::Write).unwrap();
    let served = server.serve_exchange(
        |_| Ok(Box::new(Loopback)),
        |_, _, request| {
            let first = request
                .begin_exchange_attempt("Preparing captured video")
                .unwrap();
            let mut first_target = first.target();
            let (entered_tx, entered) = mpsc::channel();
            let (release, release_rx) = mpsc::channel();
            let mut old = EncoderRegistry::default();
            old.add(
                "old",
                Arc::new(BlockingProvider {
                    inner: Provider::new(None, true),
                    entered: entered_tx,
                    release: std::sync::Mutex::new(Some(release_rx)),
                }),
                silent(),
            );
            let old = old
                .start_for_request(
                    config(),
                    &mut first_target,
                    EncoderSelection::Auto,
                    silent(),
                    |_| EncoderHooks::default(),
                )
                .unwrap();
            old.bind_admission(first_target).unwrap();
            let pending = old.video().encode(frame(1)).unwrap();
            entered.recv_timeout(Duration::from_secs(1)).unwrap();
            assert!(matches!(
                pending.wait_timeout(Duration::ZERO),
                Err(LayerError::TimedOut(_))
            ));
            first.retire();
            drop(old);

            let second = request
                .begin_exchange_attempt("Preparing captured video")
                .unwrap();
            let mut second_target = second.target();
            let mut replacement = EncoderRegistry::default();
            replacement.add("replacement", Provider::new(None, false), silent());
            let replacement = replacement
                .start_for_request(
                    config(),
                    &mut second_target,
                    EncoderSelection::Auto,
                    silent(),
                    |_| EncoderHooks::default(),
                )
                .unwrap();
            replacement.bind_admission(second_target).unwrap();
            assert!(replacement.encode(frame(2)).unwrap().unwrap()[0].keyframe);
            release.send(()).unwrap();

            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if audit.snapshot().unwrap().iter().any(|event| {
                    event.target == request.id()
                        && event.condition.reason == ReasonCode::EncoderNoViableBackend
                }) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "the retired worker must reach assessment"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
            // Probe the exchange lock so the old assessment has finished
            // publishing its decision before the handler returns.
            assert!(request.exchange_is_pending());
            Ok(RtspExchangeReply::Success(RtspResponse::ok()))
        },
    );
    let mut reply = String::new();
    wire.read_to_string(&mut reply).unwrap();
    assert!(matches!(served, Ok(true)), "{served:?}, {reply}");
    assert!(reply.starts_with("RTSP/1.0 200"), "{reply}");
    assert!(audit.snapshot().unwrap().iter().any(|event| {
        event.condition.reason == ReasonCode::EncoderNoViableBackend
            && event.decision == Decision::NeedsEvidence
    }));
}

#[test]
fn missing_optional_hint_preserves_reordered_output_on_the_only_backend() {
    let (host, audit) = authority();
    let mut registry = EncoderRegistry::default();
    let provider = Provider::new(None, false);
    provider.reorder_output.store(true, Ordering::Relaxed);
    provider.hint_unavailable.store(true, Ordering::Relaxed);
    let (sent, events) = mpsc::channel();
    registry.add(
        "only",
        provider.clone(),
        Logger::with_diagnostics(move |event| {
            sent.send(event.clone()).unwrap();
            Ok(())
        }),
    );
    let mut config = config();
    config.low_latency = false;
    let video = registry
        .start(config, host.manage_request(|_| panic!("unexpected denial")))
        .unwrap();
    video
        .activate(host.manage_session(|_| panic!("unexpected termination")))
        .unwrap();
    assert_eq!(video.encode(frame(1)).unwrap().unwrap()[0].sequence, 1);
    assert!(video.encode(frame(2)).unwrap().is_none());
    assert!(video.poll().unwrap().is_empty());
    let output = video.encode(frame(3)).unwrap().unwrap();
    assert_eq!(
        output.iter().map(|unit| unit.sequence).collect::<Vec<_>>(),
        [3, 2]
    );
    assert_eq!(provider.probes.load(Ordering::Relaxed), 1);
    assert!(audit.snapshot().unwrap().is_empty());
    assert_eq!(events.try_iter().filter(|event| matches!(event,
        Diagnostic::Warning(warning) if warning.operation == "encoder.output_due" && warning.action == FailureAction::Degrade)).count(), 1);
}

#[test]
fn coding_order_may_differ_from_frame_submission_order() {
    let (host, audit) = authority();
    let mut registry = EncoderRegistry::default();
    let provider = Provider::new(None, false);
    provider.reorder_output.store(true, Ordering::Relaxed);
    registry.add("fixture", provider, silent());
    let mut config = config();
    config.low_latency = false;
    let video = registry
        .start(config, host.manage_request(|_| panic!("unexpected denial")))
        .unwrap();
    video
        .activate(host.manage_session(|_| panic!("unexpected termination")))
        .unwrap();
    assert_eq!(video.encode(frame(1)).unwrap().unwrap()[0].sequence, 1);
    assert!(video.encode(frame(2)).unwrap().is_none());
    let output = video.encode(frame(3)).unwrap().unwrap();
    assert_eq!((output[0].sequence, output[0].timestamp_ns), (3, 300));
    assert_eq!((output[1].sequence, output[1].timestamp_ns), (2, 200));
    assert!(audit.snapshot().unwrap().is_empty());
}

fn failure(error: &LayerError) -> &EncoderFailure {
    match error {
        LayerError::Provider(_, error) => error.downcast_ref().expect("encoder decision"),
        other => panic!("expected encoder decision, got {other}"),
    }
}

#[test]
fn unresolved_gpu_preference_audits_cpu_fallback_without_probing_a_different_gpu() {
    let (host, audit) = authority();
    let mut registry = EncoderRegistry::default();
    let mut gpu = Provider::new(None, false);
    Arc::get_mut(&mut gpu).unwrap().hardware = true;
    registry.add("preferred", gpu.clone(), silent());
    registry.add("software", Provider::new(None, false), silent());
    let video = registry
        .start_with_selection(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
            EncoderSelection::WithoutVerifiedAdapter {
                selection: Box::new(EncoderSelection::Auto),
                reason: "The saved Windows adapter is ambiguous",
                inventory_incomplete: false,
            },
        )
        .unwrap();
    assert_eq!(gpu.probes.load(Ordering::Relaxed), 0);
    assert_eq!(video.selected().unwrap(), "software/h264");
    let events = audit.snapshot().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].decision,
        Decision::UseFallback {
            candidate: "software/h264".into()
        }
    );
}

#[test]
fn incomplete_gpu_identity_leaves_admission_unresolved_even_for_a_software_native_route() {
    let (host, audit) = authority();
    let mut registry = EncoderRegistry::default();
    let mut native = Provider::new(None, false);
    let mut config = config();
    config.input = FrameKind::Native(streaming_host_sdk::encoder::NativeFormat::D3d11Texture(
        PixelFormat::Bgra8,
    ));
    Arc::get_mut(&mut native).unwrap().input = config.input;
    registry.add("native", native.clone(), silent());
    let request = host.manage_request(|_| panic!("incomplete adapter inventory cannot reject"));
    let id = request.id();
    let Err(error) = registry.start_with_selection(
        config,
        request,
        EncoderSelection::WithoutVerifiedAdapter {
            selection: Box::new(EncoderSelection::Auto),
            reason: "Windows adapter inventory could not establish an identity",
            inventory_incomplete: true,
        },
    ) else {
        panic!("an unverified native input was selected")
    };
    assert_eq!(native.probes.load(Ordering::Relaxed), 0);
    assert_eq!(failure(&error).receipt.decision, Decision::NeedsEvidence);
    let events = audit.snapshot().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].target, id);
    assert_eq!(events[0].decision, Decision::NeedsEvidence);
}

#[test]
fn a_missing_submit_reason_cannot_terminate_the_active_session() {
    let (host, audit) = authority();
    let mut registry = EncoderRegistry::default();
    let mut provider = Provider::new(None, false);
    Arc::get_mut(&mut provider).unwrap().submit_reason = "invalid\nreason";
    *provider.submit_error.lock().unwrap() = Some(EncoderErrorKind::Failed);
    registry.add("primary", provider.clone(), silent());
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
        )
        .unwrap();
    let session = host.manage_session(|_| panic!("unexplained failure terminated the session"));
    let target = session.id();
    video.activate(session).unwrap();
    *provider.submit_error.lock().unwrap() = None;
    assert!(video.encode(frame(1)).unwrap().is_none());
    let units = video.encode(frame(2)).unwrap().unwrap();
    assert!(units[0].keyframe);
    assert_eq!(units[0].sequence, 2);
    let events = audit.snapshot().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].target, target);
    assert!(
        matches!(&events[0].decision, Decision::UseFallback { candidate } if candidate == "primary/h264")
    );
}

#[test]
fn interrupted_encoder_can_reopen_and_prefers_an_independent_replacement() {
    for alternate in [false, true] {
        let (host, audit) = authority();
        let mut registry = EncoderRegistry::default();
        let interrupted = Provider::new(None, false);
        interrupted.interrupt_once.store(true, Ordering::Relaxed);
        registry.add("primary", interrupted, silent());
        if alternate {
            registry.add("independent", Provider::new(None, false), silent());
        }
        let video = registry
            .start(
                config(),
                host.manage_request(|_| panic!("unexpected rejection")),
            )
            .unwrap();
        assert_eq!(video.selected().unwrap(), "primary/h264");
        let session = host.manage_session(|_| panic!("unexpected termination"));
        let target = session.id();
        video.activate(session).unwrap();
        assert!(video.encode(frame(1)).unwrap().is_none());
        let candidate = if alternate {
            "independent/h264"
        } else {
            "primary/h264"
        };
        assert_eq!(video.selected().unwrap(), candidate);
        assert!(video.encode(frame(2)).unwrap().unwrap()[0].keyframe);
        let events = audit.snapshot().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].target, target);
        assert_eq!(
            events[0].decision,
            Decision::UseFallback {
                candidate: candidate.into()
            }
        );
    }
}

#[test]
fn first_captured_frame_recovers_on_the_original_admission_target() {
    for alternate in [false, true] {
        let (host, audit) = authority();
        let primary = Provider::new(None, false);
        *primary.submit_error.lock().unwrap() = Some(EncoderErrorKind::Unsupported);
        let mut registry = EncoderRegistry::default();
        registry.add("primary", primary, silent());
        if alternate {
            registry.add("alternate", Provider::new(None, false), silent());
        }
        let (enforce, observed) = mpsc::channel();
        let mut request = host.manage_request(move |action| enforce.send(action).unwrap());
        let request_id = request.id();
        let video = registry
            .start_for_request(
                config(),
                &mut request,
                EncoderSelection::Auto,
                silent(),
                |_| EncoderHooks::default(),
            )
            .unwrap();
        let unrelated = host.manage_request(|_| panic!("unrelated admission rejected"));
        assert!(video.bind_admission(unrelated).is_err());
        video.bind_admission(request).unwrap();
        let first = video.encode(frame(1));
        if alternate {
            assert!(first.unwrap().is_none());
            assert!(video.encode(frame(2)).unwrap().unwrap()[0].keyframe);
            assert!(observed.try_recv().is_err());
            let session = host.manage_session(|_| panic!("unexpected termination"));
            let session_id = session.id();
            video.activate(session).unwrap();
            let receipt = video
                .assess_target(
                    Condition::new(ReasonCode::SessionEndedNormally),
                    HostEvidence::Observation,
                )
                .unwrap();
            assert!(
                audit
                    .snapshot()
                    .unwrap()
                    .iter()
                    .any(|event| event.id == receipt.audit_id && event.target == session_id)
            );
        } else {
            assert!(first.is_err());
            let action = observed.try_recv().unwrap();
            assert_eq!(action.target(), request_id);
            assert_eq!(action.reason(), ReasonCode::EncoderNoViableBackend);
            assert!(
                video
                    .activate(host.manage_session(|_| panic!(
                        "refused admission cannot become an active session"
                    )))
                    .is_err()
            );
        }
        assert!(audit.snapshot().unwrap().iter().any(|event| {
            event.target == request_id && if alternate {
                matches!(&event.decision, Decision::UseFallback { candidate } if candidate == "alternate/h264")
            } else {
                event.decision == Decision::Reject
            }
        }));
    }
}

#[test]
fn unsupported_frame_format_is_logged_and_assessed_for_fallback() {
    let (host, audit) = authority();
    let primary = Provider::new(None, false);
    *primary.submit_error.lock().unwrap() = Some(EncoderErrorKind::Unsupported);
    let (warnings, received) = mpsc::channel();
    let mut registry = EncoderRegistry::default();
    let logger = Logger::with_diagnostics(move |diagnostic| {
        if let Diagnostic::Warning(warning) = diagnostic {
            let _ = warnings.send(warning.clone());
        }
        Err(std::io::ErrorKind::BrokenPipe.into())
    });
    registry.add("primary", primary, logger.clone());
    registry.add("alternative", Provider::new(None, false), silent());
    let video = registry
        .start_with_logger_and_hooks(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
            EncoderSelection::Auto,
            logger,
            |_| EncoderHooks::default(),
        )
        .unwrap();
    let session = host.manage_session(|_| panic!("unexpected termination"));
    let target = session.id();
    video.activate(session).unwrap();

    assert!(video.encode(frame(1)).unwrap().is_none());
    assert_eq!(video.selected().unwrap(), "alternative/h264");
    assert!(video.encode(frame(2)).unwrap().is_some());
    assert!(audit.snapshot().unwrap().iter().any(|event| {
        event.target == target
            && matches!(&event.decision, Decision::UseFallback { candidate } if candidate == "alternative/h264")
    }));
    let warnings: Vec<_> = received.try_iter().collect();
    for operation in ["fixture.submit", "encoder.recover"] {
        let warning = warnings.iter().find(|w| w.operation == operation).unwrap();
        assert_eq!(warning.audit_id, Some(77));
        assert!(
            warning
                .reason
                .contains("The fixture device stopped producing output")
        );
        assert!(
            warning
                .reason
                .contains("Preserve the requested source color space")
        );
    }
}

#[test]
fn unready_frame_does_not_trigger_encoder_failure_or_session_termination() {
    let (host, audit) = authority();
    let provider = Provider::new(None, false);
    provider.busy_first_frame.store(true, Ordering::Relaxed);
    let mut registry = EncoderRegistry::default();
    registry.add("fence-busy", provider.clone(), silent());
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
        )
        .unwrap();
    video
        .activate(host.manage_session(|_| panic!("unexpected termination")))
        .unwrap();
    assert_eq!(provider.probes.load(Ordering::Relaxed), 1);
    assert!(video.encode(frame(1)).unwrap().is_none());
    assert_eq!(provider.probes.load(Ordering::Relaxed), 1);
    assert!(audit.snapshot().unwrap().is_empty());
    assert_eq!(video.encode(frame(2)).unwrap().unwrap()[0].sequence, 2);
    assert_eq!(provider.probes.load(Ordering::Relaxed), 1);
    assert!(audit.snapshot().unwrap().is_empty());
}

#[test]
fn submission_without_disposition_is_checked_before_retrying_a_busy_frame() {
    let (host, audit) = authority();
    let provider = Provider::new(None, false);
    *provider.faulty_busy_once.lock().unwrap() = Some(FaultyBusyReply::MissingDisposition);
    let (warnings, received) = mpsc::channel();
    let mut registry = EncoderRegistry::default();
    registry.add(
        "primary",
        provider,
        Logger::with_diagnostics(move |diagnostic| {
            if let Diagnostic::Warning(warning) = diagnostic {
                let _ = warnings.send(warning.clone());
            }
            Ok(())
        }),
    );
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
        )
        .unwrap();
    video
        .activate(host.manage_session(|_| panic!("unexpected termination")))
        .unwrap();

    assert_eq!(video.encode(frame(1)).unwrap().unwrap()[0].sequence, 1);
    let warning = received.try_recv().unwrap();
    assert_eq!(warning.operation, "encoder.submit");
    assert!(warning.reason.contains("without a disposition"));
    assert!(warning.outcome.contains("retains the returned frame"));
    assert_eq!(video.encode(frame(2)).unwrap().unwrap()[0].sequence, 2);
    assert!(received.try_recv().is_err());
    assert!(audit.snapshot().unwrap().is_empty());
}

#[test]
fn busy_reply_cannot_substitute_a_differently_timed_frame() {
    let (host, audit) = authority();
    let primary = Provider::new(None, false);
    *primary.faulty_busy_once.lock().unwrap() = Some(FaultyBusyReply::ChangedTimestamp);
    let (warnings, received) = mpsc::channel();
    let mut registry = EncoderRegistry::default();
    registry.add(
        "primary",
        primary,
        Logger::with_diagnostics(move |diagnostic| {
            if let Diagnostic::Warning(warning) = diagnostic {
                let _ = warnings.send(warning.clone());
            }
            Ok(())
        }),
    );
    registry.add("alternative", Provider::new(None, false), silent());
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
        )
        .unwrap();
    let session = host.manage_session(|_| panic!("unexpected termination"));
    let target = session.id();
    video.activate(session).unwrap();

    assert!(video.encode(frame(1)).unwrap().is_none());
    assert!(received.try_iter().any(|warning| {
        warning.operation == "encoder.submit"
            && warning.reason.contains("different frame timing or format")
            && warning.outcome.contains("drops the returned frame")
    }));
    assert_eq!(video.selected().unwrap(), "alternative/h264");
    let output = video.encode(frame(2)).unwrap().unwrap();
    assert_eq!((output[0].sequence, output[0].timestamp_ns), (2, 200));
    assert!(audit.snapshot().unwrap().iter().any(|event| {
        event.target == target
            && matches!(&event.decision, Decision::UseFallback { candidate } if candidate == "alternative/h264")
    }));
}

#[test]
fn live_bitrate_receipt_reports_only_the_effective_acknowledged_value() {
    let (host, audit) = authority();
    let provider = Provider::new(None, false);
    let mut registry = EncoderRegistry::default();
    registry.add(
        "primary",
        provider,
        Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into())),
    );
    let registry =
        registry.with_bitrate_ceiling(std::num::NonZeroU64::new(600_000).unwrap(), "primary");
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
        )
        .unwrap();
    video
        .activate(host.manage_session(|_| panic!("unexpected termination")))
        .unwrap();
    let send = |rate| {
        video
            .request_bitrate(rate)
            .unwrap()
            .wait_timeout(Duration::from_secs(2))
            .unwrap()
    };
    // This test provider gives no disposition for 500k, fails 550k and
    // requests reopen for 600k. A higher request hits the operator ceiling.
    assert!(send(500_000).result.is_err());
    let refused = send(550_000);
    assert!(refused.result.is_err());
    assert_eq!(refused.decision.explanation().unwrap().audit_id, Some(55));
    let applied = send(800_000);
    assert_eq!(applied.result.unwrap(), Some(600_000));
    assert_eq!(applied.decision.explanation().unwrap().audit_id, Some(56));
    assert_eq!(video.encode(frame(1)).unwrap().unwrap()[0].sequence, 1);
    assert!(audit.snapshot().unwrap().is_empty());
}

#[test]
fn control_reply_carries_fallback_and_healthy_control_follows_a_missing_explanation() {
    let (host, audit) = authority();
    let provider = Provider::new(None, false);
    let (warnings, received) = mpsc::channel();
    let mut registry = EncoderRegistry::default();
    registry.add(
        "primary",
        provider.clone(),
        Logger::with_diagnostics(move |diagnostic| {
            if let Diagnostic::Warning(warning) = diagnostic {
                let _ = warnings.send(warning.clone());
            }
            Err(std::io::ErrorKind::BrokenPipe.into())
        }),
    );
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
        )
        .unwrap();
    video
        .activate(host.manage_session(|_| panic!("unexpected termination")))
        .unwrap();

    let result = video
        .control_reported(EncoderControl::InvalidateReferences { first: 1, last: 2 })
        .unwrap();
    assert_eq!(result.result.unwrap(), ControlResult::Applied);
    let explanation = result.decision.explanation().unwrap();
    assert_eq!(explanation.action, FailureAction::UseFallback);
    assert_eq!(
        explanation.reason,
        "The current reference range cannot be invalidated"
    );
    assert_eq!(explanation.outcome, "The next frame will be a keyframe.");
    assert_eq!(explanation.audit_id, Some(54));

    let error = video
        .control(EncoderControl::SetBitrate(500_000))
        .unwrap_err();
    assert!(matches!(error, LayerError::Provider("encoder", cause)
    if cause.downcast_ref::<EncoderError>().is_some_and(|error| {
        error.kind() == EncoderErrorKind::Failed && error.reason().contains("without a disposition")
    })));
    assert!(received.try_iter().any(|warning| {
        warning.operation == "encoder.control"
            && warning.warning == "Plugin operation outcome violated its contract"
            && warning.reason.contains("without a disposition")
    }));
    let result = video
        .control_reported(EncoderControl::SetBitrate(550_000))
        .unwrap();
    let error = result.result.unwrap_err();
    assert_eq!(
        error.downcast_ref::<EncoderError>().unwrap().reason(),
        "Driver refused the control"
    );
    let explanation = result.decision.explanation().unwrap();
    assert_eq!(explanation.action, FailureAction::FailOperation);
    assert_eq!(
        explanation.reason,
        "The mock driver cannot settle this change"
    );
    assert_eq!(explanation.outcome, "The existing bitrate stays active.");
    assert_eq!(explanation.audit_id, Some(55));
    let result = video
        .control_reported(EncoderControl::RequestKeyframe)
        .unwrap();
    assert_eq!(result.result.unwrap(), ControlResult::Applied);
    assert_eq!(result.decision.disposition(), Disposition::Fulfilled);
    assert_eq!(provider.probes.load(Ordering::Relaxed), 1);
    assert!(audit.snapshot().unwrap().is_empty());
}

#[test]
fn encoder_reopen_preserves_the_audit_id_and_bounds_the_composed_reason() {
    let (host, audit) = authority();
    let provider = Provider::new(None, false);
    let (warnings, received) = mpsc::channel();
    let mut registry = EncoderRegistry::default();
    registry.add("primary", provider.clone(), silent());
    let video = registry
        .start_with_logger_and_hooks(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
            EncoderSelection::Auto,
            Logger::with_diagnostics(move |diagnostic| {
                if let Diagnostic::Warning(warning) = diagnostic {
                    let _ = warnings.send(warning.clone());
                }
                Ok(())
            }),
            |_| Default::default(),
        )
        .unwrap();
    let result = video
        .control_reported(EncoderControl::SetBitrate(600_000))
        .unwrap();
    assert_eq!(result.result.unwrap(), ControlResult::Applied);
    assert!(result.decision.validate().is_ok());
    let explanation = result.decision.explanation().unwrap();
    assert_eq!(explanation.action, FailureAction::UseFallback);
    assert_eq!(explanation.reason, format!("{}…", "é".repeat(127)));
    assert_eq!(explanation.audit_id, Some(56));
    assert_eq!(received.try_recv().unwrap(), *explanation);
    assert_eq!(provider.probes.load(Ordering::Relaxed), 2);
    assert_eq!(video.encode(frame(1)).unwrap().unwrap()[0].sequence, 1);
    assert!(audit.snapshot().unwrap().is_empty());
}

#[test]
fn runtime_recovery_keeps_prior_failures_until_a_route_produces_output() {
    let (host, audit) = authority();
    let mut registry = EncoderRegistry::default();
    let primary = Provider::new(None, true);
    let fallback = Provider::new(None, true);
    let compatible = Provider::new(None, false);
    registry.add("primary", primary.clone(), silent());
    registry.add("fallback", fallback.clone(), silent());
    registry.add("compatible", compatible.clone(), silent());
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
        )
        .unwrap();
    let session = host.manage_session(|_| panic!("unexpected termination"));
    let target = session.id();
    video.activate(session).unwrap();

    assert_eq!(video.selected().unwrap(), "primary/h264");
    assert!(video.encode(frame(1)).unwrap().is_none());
    assert_eq!(video.selected().unwrap(), "fallback/h264");
    assert!(video.poll().unwrap().is_empty());
    assert!(video.encode(frame(2)).unwrap().is_none());
    assert_eq!(video.selected().unwrap(), "compatible/h264");
    let output = video.encode(frame(3)).unwrap().unwrap();
    assert_eq!(output[0].sequence, 3);
    assert_eq!(output[0].timestamp_ns, 300);
    for provider in [&primary, &fallback, &compatible] {
        assert_eq!(provider.probes.load(Ordering::Relaxed), 1);
    }

    let events = audit.snapshot().unwrap();
    assert_eq!(events.len(), 2);
    for (event, candidate) in events.iter().zip(["fallback/h264", "compatible/h264"]) {
        assert_eq!(event.target, target);
        assert_eq!(event.condition.reason, ReasonCode::EncoderNoViableBackend);
        assert_eq!(
            event.decision,
            Decision::UseFallback {
                candidate: candidate.into()
            }
        );
    }
    let vibeshine::Evidence::Host(vibeshine::HostEvidence::Fallbacks(
        vibeshine::FallbackAssessment::Complete(routes),
    )) = &events[1].evidence
    else {
        panic!("expected a complete backend inventory");
    };
    for name in ["primary/h264", "fallback/h264"] {
        assert!(routes.iter().any(|route| route.name == name
            && route.status
                == vibeshine::FallbackStatus::Failed(
                    "The fixture device stopped producing output".into()
                )));
    }
}

#[test]
fn stalled_accepted_output_logs_failure_and_recovers_to_fallback() {
    let (host, audit) = authority();
    let primary = Provider::new(None, false);
    primary
        .accepted_without_output
        .store(true, Ordering::Relaxed);
    let (warnings, received) = mpsc::channel();
    let logger = Logger::with_diagnostics(move |diagnostic| {
        if let Diagnostic::Warning(warning) = diagnostic {
            let _ = warnings.send(warning.clone());
        }
        Ok(())
    });
    let mut registry = EncoderRegistry::default();
    registry.add("silent-output", primary, silent());
    registry.add("fallback", Provider::new(None, false), silent());
    let mut request = host.manage_request(|_| panic!("unexpected rejection"));
    let video = registry
        .start_for_request(
            config(),
            &mut request,
            EncoderSelection::Auto,
            logger,
            |_| Default::default(),
        )
        .unwrap();
    let session = host.manage_session(|_| panic!("unexpected termination"));
    let target = session.id();
    video.activate(session).unwrap();

    assert!(video.encode(frame(1)).unwrap().is_none());
    assert_eq!(video.selected().unwrap(), "silent-output/h264");
    assert!(video.encode(frame(2)).unwrap().is_none());
    std::thread::sleep(Duration::from_millis(2_050));

    for sequence in 3..=33 {
        assert!(video.encode(frame(sequence)).unwrap().is_none());
        if video.selected().unwrap() == "fallback/h264" {
            break;
        }
    }
    assert_eq!(video.selected().unwrap(), "fallback/h264");
    assert_eq!(video.encode(frame(34)).unwrap().unwrap()[0].sequence, 34);

    let warning = received
        .try_iter()
        .find(|warning| warning.operation == "encoder.recover")
        .expect("stalled output recovery warning");
    assert_eq!(warning.operation, "encoder.recover");
    assert_eq!(warning.action, FailureAction::FailOperation);
    assert!(
        warning
            .reason
            .contains("produced no output after its accepted frame became due")
    );
    assert_eq!(
        warning.outcome,
        "The failed operation ends. The host can assess a replacement encoder."
    );
    assert!(audit.snapshot().unwrap().iter().any(|event| {
        event.target == target
            && matches!(&event.decision, Decision::UseFallback { candidate } if candidate == "fallback/h264")
    }));
}

#[test]
fn incomplete_encoder_drain_logs_its_reason_action_and_outcome() {
    let (host, _) = authority();
    let provider = Provider::new(None, false);
    provider
        .accepted_without_output
        .store(true, Ordering::Relaxed);
    let (warnings, received) = mpsc::channel();
    let logger = Logger::with_diagnostics(move |diagnostic| {
        if let Diagnostic::Warning(warning) = diagnostic {
            let _ = warnings.send(warning.clone());
        }
        Ok(())
    });
    let mut registry = EncoderRegistry::default();
    registry.add("silent-output", provider, silent());
    let mut request = host.manage_request(|_| panic!("unexpected rejection"));
    let video = registry
        .start_for_request(
            config(),
            &mut request,
            EncoderSelection::Auto,
            logger,
            |_| Default::default(),
        )
        .unwrap();
    video
        .activate(host.manage_session(|_| panic!("unexpected termination")))
        .unwrap();

    assert!(video.encode(frame(1)).unwrap().is_none());
    assert!(video.drain().is_err());

    let warning = received.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(warning.operation, "encoder.drain");
    assert_eq!(warning.action, FailureAction::FailOperation);
    assert!(
        warning
            .reason
            .contains("completed draining before producing every accepted frame")
    );
    assert_eq!(
        warning.outcome,
        "The drain ends with incomplete encoder output."
    );
}

#[test]
fn only_backend_output_timeout_reopens_and_resumes_or_leaves_the_route_unverified() {
    for replacement_stalls in [false, true] {
        let (host, audit) = authority();
        let mut registry = EncoderRegistry::default();
        let provider = Provider::new(None, false);
        provider
            .accepted_without_output
            .store(true, Ordering::Relaxed);
        registry.add("only", provider.clone(), silent());
        let video = registry
            .start(
                config(),
                host.manage_request(|_| panic!("unexpected rejection")),
            )
            .unwrap();
        let session = host.manage_session(|_| panic!("timing alone cannot terminate this stream"));
        let target = session.id();
        video.activate(session).unwrap();

        assert!(video.encode(frame(1)).unwrap().is_none());
        provider
            .accepted_without_output
            .store(replacement_stalls, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(2050));
        assert!(video.poll().unwrap().is_empty());
        assert_eq!(provider.probes.load(Ordering::Relaxed), 2);
        let events = audit.snapshot().unwrap();
        assert!(events.iter().any(|event| event.target == target &&
            matches!(&event.decision, Decision::UseFallback { candidate } if candidate == "only/h264")));

        if replacement_stalls {
            assert!(video.encode(frame(2)).unwrap().is_none());
            std::thread::sleep(Duration::from_millis(2050));
            let error = video.poll().unwrap_err();
            assert_eq!(failure(&error).receipt.decision, Decision::NeedsEvidence);
            let events = audit.snapshot().unwrap();
            let last = events.last().unwrap();
            assert_eq!(last.target, target);
            let vibeshine::Evidence::Host(vibeshine::HostEvidence::Fallbacks(
                vibeshine::FallbackAssessment::Complete(routes),
            )) = &last.evidence
            else {
                panic!("missing route evidence")
            };
            assert_eq!(routes.len(), 1);
            assert_eq!(routes[0].status, vibeshine::FallbackStatus::Untested);
        } else {
            assert_eq!(video.encode(frame(2)).unwrap().unwrap()[0].sequence, 2);
        }
    }
}

#[test]
fn repeated_runtime_interruption_stays_unresolved_until_the_input_changes() {
    let (host, audit) = authority();
    let mut registry = EncoderRegistry::default();
    let primary = Provider::new(None, false);
    primary.interrupt_once.store(true, Ordering::Relaxed);
    registry.add("primary", primary.clone(), silent());
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
        )
        .unwrap();
    video
        .activate(host.manage_session(|_| panic!("unexpected termination")))
        .unwrap();
    // The first replacement of this route is interrupted as well.
    primary.interrupt_once.store(true, Ordering::Relaxed);
    assert!(video.encode(frame(1)).unwrap().is_none());
    for sequence in 2..=3 {
        let error = video.encode(frame(sequence)).unwrap_err();
        assert_eq!(failure(&error).receipt.decision, Decision::NeedsEvidence);
        assert_eq!(primary.probes.load(Ordering::Relaxed), 2);
    }
    let events = audit.snapshot().unwrap();
    assert_eq!(events.len(), 3);
    let vibeshine::Evidence::Host(vibeshine::HostEvidence::Fallbacks(
        vibeshine::FallbackAssessment::Complete(routes),
    )) = &events[2].evidence
    else {
        panic!("expected a complete backend inventory with inconclusive route evidence");
    };
    assert_eq!(routes[0].status, vibeshine::FallbackStatus::Untested);

    let EncoderFrame::Cpu(mut changed) = frame(4) else {
        unreachable!()
    };
    changed.width = 8;
    let output = video.encode(EncoderFrame::Cpu(changed)).unwrap().unwrap();
    assert_eq!(output[0].sequence, 4);
    assert_eq!(primary.probes.load(Ordering::Relaxed), 3);
}

#[test]
fn unrecognized_output_timestamp_never_reaches_the_consumer() {
    let (host, audit) = authority();
    let mut registry = EncoderRegistry::default();
    let primary = Provider::new(None, false);
    primary.corrupt_timing.store(true, Ordering::Relaxed);
    registry.add("primary", primary, silent());
    registry.add("independent", Provider::new(None, false), silent());
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
        )
        .unwrap();
    video
        .activate(host.manage_session(|_| panic!("unexpected termination")))
        .unwrap();
    assert!(video.encode(frame(11)).unwrap().is_none());
    let second = video.encode(frame(12)).unwrap().unwrap();
    assert_eq!(second[0].sequence, 12);
    assert_eq!(second[0].timestamp_ns, 1200);
    assert_eq!(video.selected().unwrap(), "independent/h264");
    assert!(matches!(
        audit.snapshot().unwrap()[0].decision,
        Decision::UseFallback { .. }
    ));
}

#[test]
fn operator_exclusion_preserves_an_independent_provider_with_the_same_backend_name() {
    let (host, audit) = authority();
    let mut registry = EncoderRegistry::default();
    registry.add(
        "legacy",
        Provider::new(Some(EncoderErrorKind::Failed), false),
        silent(),
    );
    registry.add("excluded", Provider::new(None, false), silent());
    registry.add("approved", Provider::new(None, false), silent());
    let video = registry
        .start_with_selection(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
            EncoderSelection::PreferExcluding {
                preferred: "legacy/h264".into(),
                excluded: vec!["excluded/h264".into()],
            },
        )
        .unwrap();
    assert_eq!(video.selected().unwrap(), "approved/h264");
    let event = &audit.snapshot().unwrap()[0];
    let vibeshine::Evidence::Host(vibeshine::HostEvidence::Fallbacks(
        vibeshine::FallbackAssessment::Complete(routes),
    )) = &event.evidence
    else {
        panic!("expected a complete backend inventory");
    };
    assert!(routes.iter().any(|route| route.name == "excluded/h264"
        && matches!(route.status, vibeshine::FallbackStatus::Incompatible(_))));
}

#[test]
fn a_missing_probe_explanation_cannot_close_admission_and_an_independent_route_can_recover() {
    let (host, audit) = authority();
    let (tx, rx) = mpsc::channel();
    let mut request = host.manage_request(move |action| tx.send(action).unwrap());
    let mut provider = Provider::new(Some(EncoderErrorKind::Unsupported), false);
    Arc::get_mut(&mut provider).unwrap().probe_reason = " \n";
    let mut registry = EncoderRegistry::default();
    registry.add(
        "unconfirmed",
        provider,
        Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into())),
    );
    let attempt = |registry: &EncoderRegistry, request: &mut vibeshine::ManagedTarget| {
        registry.start_for_request(config(), request, EncoderSelection::Auto, silent(), |_| {
            EncoderHooks::default()
        })
    };
    let Err(error) = attempt(&registry, &mut request) else {
        panic!("an unqualified backend cannot be opened");
    };
    assert_eq!(failure(&error).receipt.decision, Decision::NeedsEvidence);
    assert!(rx.try_recv().is_err());
    registry.add("healthy", Provider::new(None, false), silent());
    let video = attempt(&registry, &mut request).unwrap();
    assert_eq!(video.encode(frame(9)).unwrap().unwrap()[0].sequence, 9);
    let events = audit.snapshot().unwrap();
    assert!(events.iter().all(|event| event.target == request.id()));
    assert!(
        matches!(&events.last().unwrap().decision, Decision::UseFallback { candidate } if candidate == "healthy/h264")
    );
}

#[test]
fn an_offer_checks_the_next_encoder_even_when_diagnostics_are_unavailable() {
    let (send, receive) = mpsc::channel();
    let logger = Logger::with_diagnostics(move |event| {
        if let Diagnostic::Warning(warning) = event
            && warning.operation == "encoder.offer"
        {
            send.send(warning.clone()).unwrap();
        }
        Err(std::io::ErrorKind::BrokenPipe.into())
    });
    let mut registry = EncoderRegistry::default();
    registry.add(
        "preferred",
        Provider::new(Some(EncoderErrorKind::Failed), false),
        logger,
    );
    let alternate = Provider::new(None, false);
    registry.add("compatible", alternate.clone(), silent());
    assert!(registry.qualifies_offer(&config(), &EncoderSelection::Auto, &silent()));
    let warning = receive.try_recv().unwrap();
    assert_eq!(warning.audit_id, Some(123));
    assert!(warning.outcome.contains("other compatible encoders"));
    assert_eq!(alternate.probes.load(Ordering::Relaxed), 1);
}

#[test]
fn a_failed_probe_can_select_a_verified_fallback_with_its_original_warning() {
    let (host, audit) = authority();
    let (send_warning, receive_warning) = mpsc::channel();
    let logger = Logger::with_diagnostics(move |diagnostic| {
        if let Diagnostic::Warning(warning) = diagnostic {
            send_warning.send(warning.clone()).unwrap();
        }
        Ok(())
    });
    let mut registry = EncoderRegistry::default();
    registry.add(
        "preferred",
        Provider::new(Some(EncoderErrorKind::Failed), false),
        logger,
    );
    registry.add("compatible", Provider::new(None, false), silent());
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
        )
        .unwrap();
    assert_eq!(video.selected().unwrap(), "compatible/h264");
    let output = video.encode(frame(42)).unwrap().unwrap();
    assert_eq!(output[0].sequence, 42);
    assert_eq!(output[0].timestamp_ns, 4200);
    let warning = receive_warning.try_recv().unwrap();
    assert_eq!(warning.audit_id, Some(123));
    assert!(warning.outcome.contains("unavailable"));
    assert!(audit.snapshot().unwrap().iter().any(|event| {
        event.condition.reason == ReasonCode::EncoderNoViableBackend
            && event.decision
                == Decision::UseFallback {
                    candidate: "compatible/h264".into(),
                }
    }));
}

#[test]
fn builtin_order_does_not_override_an_approved_provider_with_the_same_backend_id() {
    let (host, _) = authority();
    let mut registry = EncoderRegistry::default();
    registry.set_backend_order(&["builtin/h264"]);
    registry.add("builtin", Provider::new(None, false), silent());
    registry.add("approved", Provider::new(None, false), silent());
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
        )
        .unwrap();
    assert_eq!(video.selected().unwrap(), "approved/h264");
}

#[test]
fn interrupted_probe_leaves_admission_unresolved_and_audits_complete_exhaustion() {
    for (kind, expected) in [
        (EncoderErrorKind::Interrupted, Decision::NeedsEvidence),
        (EncoderErrorKind::Failed, Decision::Reject),
    ] {
        let (host, audit) = authority();
        let (enforced, receive) = mpsc::channel();
        let mut registry = EncoderRegistry::default();
        registry.add("only", Provider::new(Some(kind), false), silent());
        let request = host.manage_request({
            let audit = audit.clone();
            move |effect| {
                assert_eq!(
                    audit.snapshot().unwrap().last().unwrap().id,
                    effect.audit_id()
                );
                enforced.send(effect).unwrap();
            }
        });
        let Err(error) = registry.start(config(), request) else {
            panic!("unexpected startup")
        };
        let failure = failure(&error);
        assert_eq!(failure.receipt.decision, expected);
        assert_eq!(failure.cause.as_ref().unwrap().audit_id(), Some(123));
        if expected == Decision::Reject {
            assert_eq!(
                receive.try_recv().unwrap().audit_id(),
                failure.receipt.audit_id
            );
        } else {
            assert!(receive.try_recv().is_err());
        }
    }
}

#[test]
fn an_unresolved_admission_can_be_retried_on_the_same_target() {
    let (host, audit) = authority();
    let mut request = host.manage_request(|_| panic!("unexpected rejection"));
    let mut registry = EncoderRegistry::default();
    registry.add(
        "interrupted",
        Provider::new(Some(EncoderErrorKind::Interrupted), false),
        silent(),
    );
    let attempt = |registry: &EncoderRegistry, request: &mut vibeshine::ManagedTarget| {
        registry.start_for_request(config(), request, EncoderSelection::Auto, silent(), |_| {
            Default::default()
        })
    };
    let Err(error) = attempt(&registry, &mut request) else {
        panic!("unexpected startup")
    };
    assert_eq!(failure(&error).receipt.decision, Decision::NeedsEvidence);
    registry.add("available", Provider::new(None, false), silent());
    let video = attempt(&registry, &mut request).unwrap();
    assert_eq!(video.selected().unwrap(), "available/h264");
    let events = audit.snapshot().unwrap();
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|event| event.target == request.id()));
    assert!(matches!(events[1].decision, Decision::UseFallback { .. }));
}

#[test]
fn alternate_capture_input_keeps_original_admission_pending() {
    let (host, audit) = authority();
    let mut request = host.manage_request(|_| panic!("an alternate input is available"));
    let mut registry = EncoderRegistry::default();
    registry.add(
        "primary",
        Provider::new(Some(EncoderErrorKind::Unavailable), false),
        silent(),
    );
    let mut alternative = Provider::new(None, false);
    let input = FrameKind::Cpu(PixelFormat::Bgra8);
    Arc::get_mut(&mut alternative).unwrap().input = input;
    registry.add("alternate", alternative, silent());

    let Err(error) = registry.with_pending_input_alternative().start_for_request(
        config(),
        &mut request,
        EncoderSelection::Auto,
        silent(),
        |_| EncoderHooks::default(),
    ) else {
        panic!("the primary input should fail its encoder probe");
    };
    let receipt = &failure(&error).receipt;
    assert_eq!(receipt.decision, Decision::NeedsEvidence);
    let event = audit
        .snapshot()
        .unwrap()
        .into_iter()
        .find(|event| event.id == receipt.audit_id)
        .unwrap();
    assert_eq!(event.target, request.id());
    let mut alternate_config = config();
    alternate_config.input = input;
    let video = registry
        .start_for_request(
            alternate_config,
            &mut request,
            EncoderSelection::Auto,
            silent(),
            |_| EncoderHooks::default(),
        )
        .unwrap();
    let EncoderFrame::Cpu(mut picture) = frame(1) else {
        unreachable!()
    };
    picture.format = PixelFormat::Bgra8;
    let output = video.encode(EncoderFrame::Cpu(picture)).unwrap().unwrap();
    assert_eq!(output[0].sequence, 1);
}

#[test]
fn a_pending_recovery_reports_the_usable_route_without_consuming_input() {
    use streaming_host_sdk::lifecycle::RecoveryRoute;
    for fallback in [false, true] {
        let (host, _) = authority();
        let mut registry = EncoderRegistry::default();
        let provider = Provider::new(None, false);
        provider.interrupt_once.store(true, Ordering::Relaxed);
        registry.add("primary", provider, silent());
        if fallback {
            registry.add("independent", Provider::new(None, false), silent());
        }
        let video = registry
            .start(
                config(),
                host.manage_request(|_| panic!("unexpected refusal")),
            )
            .unwrap();
        assert_eq!(
            video.ensure_available().unwrap(),
            RecoveryRoute::SameInstance
        );
        assert!(video.encode(frame(1)).is_err());
        video
            .activate(host.manage_session(|_| panic!("unexpected termination")))
            .unwrap();
        let expected = if fallback {
            RecoveryRoute::Fallback
        } else {
            RecoveryRoute::NewInstance
        };
        assert_eq!(video.ensure_available().unwrap(), expected);
        assert_eq!(video.encode(frame(2)).unwrap().unwrap()[0].sequence, 2);
    }
}

#[test]
fn encoder_provider_lifecycle() {
    contract::verify(Duration::from_millis(500), |fixture| {
        let (host, audit) = authority();
        let mut registry = EncoderRegistry::default();
        let mut provider = Provider::new(None, false);
        Arc::get_mut(&mut provider).unwrap().lifecycle = Some(fixture.clone());
        registry.add("primary", provider, fixture.logger());
        let video = registry
            .start(
                config(),
                host.manage_request(|_| panic!("cleanup denied admission")),
            )
            .map_err(|error| {
                let failure = failure(&error);
                assert_eq!(failure.receipt.decision, Decision::NeedsEvidence);
                failure.cause.as_ref().unwrap().to_string()
            })?;
        video
            .activate(host.manage_session(|_| panic!("cleanup terminated session")))
            .unwrap();
        let result = video
            .encode(frame(1))
            .map(|_| ())
            .map_err(|e| e.to_string());
        drop(video);
        assert!(audit.snapshot().unwrap().is_empty());
        result
    });
}

#[test]
fn exclusive_probe_still_retiring_skips_open_and_audits_independent_fallback() {
    let (host, audit) = authority();
    let mut registry = EncoderRegistry::default();
    let mut provider = Provider::new(None, false);
    Arc::get_mut(&mut provider).unwrap().reuse =
        ResourceReuse::AfterRelease("exclusive encoder probe".into());
    let (release, gate) = mpsc::channel();
    *provider.stalled_probe_cleanup.lock().unwrap() = Some(gate);
    registry.add("primary", provider.clone(), silent());
    registry.add("secondary", Provider::new(None, false), silent());
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
        )
        .unwrap();
    assert_eq!(provider.probes.load(Ordering::Relaxed), 1);
    assert_eq!(video.selected().unwrap(), "secondary/h264");
    assert!(video.encode(frame(1)).unwrap().unwrap()[0].keyframe);
    assert!(audit.snapshot().unwrap().iter().any(|event|
        matches!(&event.decision, Decision::UseFallback { candidate } if candidate == "secondary/h264")));
    release.send(()).unwrap();
}

#[test]
fn verified_probe_opens_encoder_while_probe_resources_are_still_retiring() {
    use streaming_host_sdk::logging::FailureAction;

    let (host, audit) = authority();
    let provider = Provider::new(None, false);
    let (release, blocked) = mpsc::channel();
    *provider.stalled_probe_cleanup.lock().unwrap() = Some(blocked);
    let (report_warning, cleanup_warning) = mpsc::channel();
    let mut registry = EncoderRegistry::default();
    registry.add(
        "primary",
        provider,
        Logger::with_diagnostics(move |diagnostic| {
            if let Diagnostic::Warning(warning) = diagnostic
                && warning.operation == "provider.cleanup"
            {
                let _ = report_warning.send(warning.clone());
            }
            Ok(())
        }),
    );

    let start = Instant::now();
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
        )
        .unwrap();
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(video.selected().unwrap(), "primary/h264");
    video
        .activate(host.manage_session(|_| panic!("unexpected termination")))
        .unwrap();
    assert!(video.encode(frame(1)).unwrap().unwrap()[0].keyframe);
    let warning = cleanup_warning
        .recv_timeout(Duration::from_secs(1))
        .unwrap();
    assert_eq!(warning.warning, "Provider cleanup exceeded its deadline");
    assert_eq!(warning.action, FailureAction::Degrade);
    release.send(()).unwrap();
    assert!(audit.snapshot().unwrap().is_empty());
}

#[test]
fn runtime_replacement_proceeds_while_the_old_provider_is_still_releasing_resources() {
    use streaming_host_sdk::logging::FailureAction;

    let (host, audit) = authority();
    let stalled = Provider::new(None, true);
    let (release, blocked) = mpsc::channel();
    *stalled.stalled_cleanup.lock().unwrap() = Some(blocked);
    let mut registry = EncoderRegistry::default();
    let (report_warning, cleanup_warning) = mpsc::channel();
    registry.add(
        "primary",
        stalled,
        Logger::with_diagnostics(move |diagnostic| {
            if let Diagnostic::Warning(warning) = diagnostic
                && warning.operation == "provider.cleanup"
            {
                let _ = report_warning.send(warning.clone());
            }
            Ok(())
        }),
    );
    registry.add("replacement", Provider::new(None, false), silent());
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
        )
        .unwrap();
    let session = host.manage_session(|_| panic!("unexpected termination"));
    let target = session.id();
    video.activate(session).unwrap();
    let start = Instant::now();
    assert!(video.encode(frame(1)).unwrap().is_none());
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(video.selected().unwrap(), "replacement/h264");
    assert!(video.encode(frame(2)).unwrap().unwrap()[0].keyframe);
    let warning = cleanup_warning
        .recv_timeout(Duration::from_secs(1))
        .unwrap();
    assert_eq!(warning.warning, "Provider cleanup exceeded its deadline");
    assert_eq!(warning.action, FailureAction::Degrade);
    release.send(()).unwrap();
    assert!(audit.snapshot().unwrap().iter().any(|event| {
        event.target == target && matches!(event.decision, Decision::UseFallback { .. })
    }));
}

#[test]
fn runtime_exhaustion_preserves_the_first_termination_receipt_and_other_sessions() {
    let (host, audit) = authority();
    let mut failing = EncoderRegistry::default();
    let primary = Provider::new(None, false);
    primary.corrupt_timing.store(true, Ordering::Relaxed);
    failing.add("primary", primary, silent());
    failing.add("fallback", Provider::new(None, true), silent());
    let (terminate, applied) = mpsc::channel();
    let video = failing
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected rejection")),
        )
        .unwrap();
    video
        .activate(host.manage_session({
            let audit = audit.clone();
            move |effect| {
                assert_eq!(
                    audit.snapshot().unwrap().last().unwrap().id,
                    effect.audit_id()
                );
                terminate.send(effect).unwrap();
            }
        }))
        .unwrap();
    assert!(video.encode(frame(1)).unwrap().is_none());
    let error = video.encode(frame(2)).unwrap_err();
    let first = failure(&error);
    assert_eq!(first.receipt.decision, Decision::Terminate);
    assert_eq!(
        first.cause.as_ref().unwrap().reason(),
        "The encoder output has no matching accepted frame"
    );
    let action = applied.try_recv().unwrap();
    assert_eq!(action.audit_id(), first.receipt.audit_id);
    let EncoderFrame::Cpu(mut changed) = frame(3) else {
        unreachable!()
    };
    changed.width = 8;
    let next = video.encode(EncoderFrame::Cpu(changed)).unwrap_err();
    assert_eq!(failure(&next).receipt, first.receipt);
    assert!(applied.try_recv().is_err());

    let mut other = EncoderRegistry::default();
    other.add("other", Provider::new(None, false), silent());
    let other = other
        .start(
            config(),
            host.manage_request(|_| panic!("unrelated rejection")),
        )
        .unwrap();
    other
        .activate(host.manage_session(|_| panic!("unrelated termination")))
        .unwrap();
    assert!(other.encode(frame(3)).unwrap().is_some());
}

#[test]
fn application_exit_assessment_bypasses_stalled_encoder() {
    let (host, audit) = authority();
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let mut registry = EncoderRegistry::default();
    registry.add(
        "blocking",
        Arc::new(BlockingProvider {
            inner: Provider::new(None, false),
            entered: entered_tx,
            release: std::sync::Mutex::new(Some(release_rx)),
        }),
        silent(),
    );
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected denial")),
        )
        .unwrap();
    video
        .activate(host.manage_session(|_| panic!("unexpected termination")))
        .unwrap();
    let _pending = video.video().encode(frame(1)).unwrap();
    entered.recv_timeout(Duration::from_secs(1)).unwrap();
    let video = Arc::new(video);
    let worker = video.clone();
    let (done, result) = mpsc::channel();
    let assessment = std::thread::spawn(move || {
        done.send(worker.assess_target(
            Condition::new(ReasonCode::SessionEndedNormally),
            HostEvidence::Observation,
        ))
        .unwrap();
    });
    let observed = result.recv_timeout(Duration::from_millis(200));
    release.send(()).unwrap();
    let receipt = observed
        .expect("assessment waited on the stalled encoder")
        .unwrap();
    assert_eq!(receipt.decision, Decision::Continue);
    assert_eq!(audit.snapshot().unwrap().len(), 1);
    assessment.join().unwrap();
}

#[test]
fn stalled_encoder_does_not_hold_retiring_session() {
    let (host, _) = authority();
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let mut registry = EncoderRegistry::default();
    registry.add(
        "blocking",
        Arc::new(BlockingProvider {
            inner: Provider::new(None, false),
            entered: entered_tx,
            release: std::sync::Mutex::new(Some(release_rx)),
        }),
        silent(),
    );
    let video = registry
        .start(
            config(),
            host.manage_request(|_| panic!("unexpected denial")),
        )
        .unwrap();
    video
        .activate(host.manage_session(|_| panic!("unexpected termination")))
        .unwrap();
    let _pending = video.video().encode(frame(1)).unwrap();
    entered.recv_timeout(Duration::from_secs(1)).unwrap();
    let (done, observed) = mpsc::channel();
    let retire = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_millis(250);
        let _ = video.request_drain().and_then(|pending| {
            pending.wait_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
        });
        drop(video);
        done.send(()).unwrap();
    });
    let result = observed.recv_timeout(Duration::from_secs(2));
    release.send(()).unwrap();
    result.expect("retirement waited for stalled encoder");
    retire.join().unwrap();
}

#[test]
fn concurrent_rebind_does_not_block_active_session_assessment() {
    let (host, audit) = authority();
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let mut registry = EncoderRegistry::default();
    registry.add(
        "blocking",
        Arc::new(BlockingProvider {
            inner: Provider::new(None, false),
            entered: entered_tx,
            release: std::sync::Mutex::new(Some(release_rx)),
        }),
        silent(),
    );
    let video = Arc::new(
        registry
            .start(
                config(),
                host.manage_request(|_| panic!("unexpected denial")),
            )
            .unwrap(),
    );
    let active = host.manage_session(|_| panic!("unexpected termination"));
    let active_id = active.id();
    video.activate(active).unwrap();
    let _pending = video.video().encode(frame(1)).unwrap();
    entered.recv_timeout(Duration::from_secs(1)).unwrap();

    let rebinding = video.clone();
    let (started, started_rx) = mpsc::channel();
    let invalid_target = host.manage_session(|_| panic!("invalid session terminated"));
    let rebind = std::thread::spawn(move || {
        started.send(()).unwrap();
        rebinding.activate(invalid_target)
    });
    started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let assessing = video.clone();
    let (done, result) = mpsc::channel();
    let assess = std::thread::spawn(move || {
        done.send(assessing.assess_target(
            Condition::new(ReasonCode::SessionEndedNormally),
            HostEvidence::Observation,
        ))
        .unwrap();
    });
    let observed = result.recv_timeout(Duration::from_millis(200));
    release.send(()).unwrap();
    let receipt = observed
        .expect("rebind blocked the active assessment")
        .unwrap();
    assert_eq!(receipt.decision, Decision::Continue);
    assert_eq!(audit.snapshot().unwrap()[0].target, active_id);
    assert!(rebind.join().unwrap().is_err());
    assess.join().unwrap();
}
