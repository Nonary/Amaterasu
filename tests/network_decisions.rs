use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};

use streaming_host_network_reporting::{Classification, Condition, ReasonCode};
use vibeshine::{
    AuditEvent, AuditRecorder, Decision, EmergencyLogger, Enforcement, Evidence,
    FallbackAssessment, FallbackCandidate, FallbackStatus, HostEvidence, ManagedTarget,
    MemoryAuditRecorder, NetworkHost, Origin, POLICY_VERSION, RecordError, StderrEmergencyLog,
    TargetKind,
};

const SECURITY: [ReasonCode; 7] = [
    ReasonCode::AuthInvalid,
    ReasonCode::AuthorizationDenied,
    ReasonCode::EncryptionRequired,
    ReasonCode::HttpInvalidRequest,
    ReasonCode::RtspInvalidFrame,
    ReasonCode::RtspDeadlineExceeded,
    ReasonCode::ControlDeadlineExceeded,
];
const CRITICAL: [ReasonCode; 9] = [
    ReasonCode::CaptureNoViableBackend,
    ReasonCode::InputNoViableBackend,
    ReasonCode::EncoderNoViableBackend,
    ReasonCode::StreamCapacityExhausted,
    ReasonCode::VideoProbeDeadlineExceeded,
    ReasonCode::ApplicationExitedUnsuccessfully,
    ReasonCode::StreamProfileIncompatible,
    ReasonCode::StreamTargetUnavailable,
    ReasonCode::StreamPrerequisiteUnavailable,
];

fn harness() -> (NetworkHost, Arc<MemoryAuditRecorder>) {
    let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(64).unwrap()));
    let host = NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog));
    (host, audit)
}

fn target(
    host: &NetworkHost,
    kind: TargetKind,
    action: impl FnOnce(Enforcement) + Send + 'static,
) -> ManagedTarget {
    match kind {
        TargetKind::Request => host.manage_request(action),
        TargetKind::Session => host.manage_session(action),
    }
}

fn forbidden_action(_: Enforcement) {
    panic!("advisory assessment reached the executor");
}

fn request_only(reason: ReasonCode) -> bool {
    matches!(
        reason,
        ReasonCode::HttpInvalidRequest | ReasonCode::StreamPrerequisiteUnavailable
    )
}

fn assess(target: &mut ManagedTarget, reason: ReasonCode, evidence: HostEvidence) -> Decision {
    target
        .assess(
            Origin::component("network service"),
            Condition::new(reason),
            evidence,
        )
        .decision
}

fn candidate(name: &str, status: FallbackStatus) -> FallbackCandidate {
    FallbackCandidate {
        name: name.into(),
        status,
    }
}

#[test]
fn every_registered_blocking_reason_has_policy_coverage() {
    let mut critical = CRITICAL.to_vec();
    critical.push(ReasonCode::StreamPreparationDeadlineExceeded);
    for (classification, covered) in [
        (Classification::SecurityPolicy, SECURITY.as_slice()),
        (Classification::Critical, critical.as_slice()),
    ] {
        let registered = ReasonCode::ALL
            .iter()
            .copied()
            .filter(|reason| reason.classification() == classification)
            .collect::<Vec<_>>();
        assert_eq!(registered, covered);
    }
}

#[test]
fn only_an_elapsed_preparation_deadline_can_end_its_request() {
    use std::time::{Duration, Instant};
    let (host, audit) = harness();
    let reason = ReasonCode::StreamPreparationDeadlineExceeded;
    let now = Instant::now();
    let expired = HostEvidence::PreparationDeadline {
        deadline: now,
        pending: None,
    };
    let mut session = host.manage_session(forbidden_action);
    assert_eq!(
        assess(&mut session, reason, expired.clone()),
        Decision::NeedsEvidence
    );
    let (send, received) = std::sync::mpsc::channel();
    let mut request = host.manage_request({
        let audit = audit.clone();
        move |action| {
            assert_eq!(
                audit.snapshot().unwrap().last().unwrap().id,
                action.audit_id()
            );
            send.send(action).unwrap();
        }
    });
    for insufficient in [
        HostEvidence::Observation,
        HostEvidence::VerifiedSecurityViolation,
        HostEvidence::Fallbacks(FallbackAssessment::Complete(vec![])),
        HostEvidence::PreparationDeadline {
            deadline: now + Duration::from_secs(60),
            pending: None,
        },
    ] {
        assert_eq!(
            assess(&mut request, reason, insufficient),
            Decision::NeedsEvidence
        );
    }
    assert!(received.try_recv().is_err());
    assert_eq!(
        assess(&mut request, reason, expired.clone()),
        Decision::Reject
    );
    let action = received.try_recv().unwrap();
    assert_eq!(action.target(), request.id());
    assert_eq!(action.reason(), reason);
    assert_eq!(
        assess(&mut request, reason, expired),
        Decision::AlreadyEnforced
    );
    assert!(received.try_recv().is_err());
}

#[test]
fn every_blocking_reason_is_audited_before_enforcement_on_its_intended_targets() {
    let (host, audit) = harness();
    let exhausted = HostEvidence::Fallbacks(FallbackAssessment::Complete(vec![
        candidate(
            "primary",
            FallbackStatus::Failed("initialization failed".into()),
        ),
        candidate(
            "secondary",
            FallbackStatus::Incompatible("format unsupported".into()),
        ),
    ]));
    for (classification, reasons, evidence) in [
        (
            Classification::SecurityPolicy,
            SECURITY.as_slice(),
            HostEvidence::VerifiedSecurityViolation,
        ),
        (Classification::Critical, CRITICAL.as_slice(), exhausted),
    ] {
        for &reason in reasons {
            for (kind, decision) in [
                (TargetKind::Request, Decision::Reject),
                (TargetKind::Session, Decision::Terminate),
            ] {
                if kind == TargetKind::Session && request_only(reason) {
                    let mut session = host.manage_session(forbidden_action);
                    assert_eq!(
                        assess(&mut session, reason, evidence.clone()),
                        Decision::NeedsEvidence
                    );
                    assert_eq!(
                        audit.snapshot().unwrap().last().unwrap().classification,
                        Classification::Warning
                    );
                    continue;
                }
                let applied = Arc::new(Mutex::new(None));
                let mut target = target(&host, kind, {
                    let applied = applied.clone();
                    let audit = audit.clone();
                    let expected = decision.clone();
                    move |enforcement| {
                        let event = audit.snapshot().unwrap().pop().unwrap();
                        assert_eq!(event.id, enforcement.audit_id());
                        assert_eq!(event.target, enforcement.target());
                        assert_eq!(event.condition.reason, enforcement.reason());
                        assert_eq!(event.decision, expected);
                        *applied.lock().unwrap() = Some(enforcement);
                    }
                });
                let origin = Origin::component("service adapter");
                let condition = Condition::new(reason).with_error("sanitized details");
                let receipt = target.assess(origin.clone(), condition.clone(), evidence.clone());

                assert_eq!(receipt.decision, decision);
                let enforcement = applied.lock().unwrap().expect("adapter called");
                assert_eq!(enforcement.target(), target.id());
                assert_eq!(enforcement.target().kind(), kind);
                assert_eq!(enforcement.audit_id(), receipt.audit_id);
                assert_eq!(enforcement.reason(), reason);

                let event = audit.snapshot().unwrap().pop().unwrap();
                assert_eq!(event.classification, classification);
                assert_eq!(event.origin, origin);
                assert_eq!(event.condition, condition);
                assert_eq!(event.evidence, Evidence::Host(evidence.clone()));
                assert_eq!(event.policy_version, POLICY_VERSION);
                assert!(event.location.file().ends_with("network_decisions.rs"));
            }
        }
    }
}

#[test]
fn security_denials_require_host_verification() {
    let (host, audit) = harness();
    for kind in [TargetKind::Request, TargetKind::Session] {
        let mut target = target(&host, kind, forbidden_action);
        for reason in SECURITY {
            for evidence in [
                HostEvidence::Observation,
                HostEvidence::Fallbacks(FallbackAssessment::Complete(vec![])),
            ] {
                assert_eq!(
                    assess(&mut target, reason, evidence),
                    Decision::NeedsEvidence
                );
                assert_eq!(
                    audit.snapshot().unwrap().last().unwrap().classification,
                    Classification::Warning,
                );
            }
        }
    }
}

#[test]
fn critical_failures_prefer_fallbacks_and_require_a_complete_inventory() {
    let (host, audit) = harness();
    for kind in [TargetKind::Request, TargetKind::Session] {
        for reason in CRITICAL {
            if kind == TargetKind::Session && request_only(reason) {
                continue;
            }
            let mut target = target(&host, kind, forbidden_action);
            for evidence in [
                HostEvidence::Observation,
                HostEvidence::VerifiedSecurityViolation,
                HostEvidence::Fallbacks(FallbackAssessment::Incomplete(vec![candidate(
                    "primary",
                    FallbackStatus::Failed("failed".into()),
                )])),
                HostEvidence::Fallbacks(FallbackAssessment::Complete(vec![candidate(
                    "secondary",
                    FallbackStatus::Untested,
                )])),
            ] {
                assert_eq!(
                    assess(&mut target, reason, evidence),
                    Decision::NeedsEvidence
                );
            }
            let candidates = vec![
                candidate("primary", FallbackStatus::Failed("failed".into())),
                candidate("preferred", FallbackStatus::Available),
                candidate("other", FallbackStatus::Available),
            ];
            for assessment in [
                FallbackAssessment::Complete(candidates.clone()),
                FallbackAssessment::Incomplete(candidates),
            ] {
                assert_eq!(
                    assess(&mut target, reason, HostEvidence::Fallbacks(assessment)),
                    Decision::UseFallback {
                        candidate: "preferred".into()
                    },
                );
            }
        }
    }
    assert!(
        audit
            .snapshot()
            .unwrap()
            .iter()
            .all(|event| { event.classification == Classification::Warning })
    );
}

#[test]
fn an_unexplained_candidate_failure_keeps_core_recovery_open() {
    let (host, _) = harness();
    for kind in [TargetKind::Request, TargetKind::Session] {
        for unexplained in [
            FallbackStatus::Failed(String::new()),
            FallbackStatus::Incompatible(" \t".into()),
            FallbackStatus::Failed("unsafe\nreason".into()),
        ] {
            let mut target = target(&host, kind, forbidden_action);
            let plugin = candidate("plugin encoder", unexplained);
            let core = candidate("core encoder", FallbackStatus::Available);
            let complete =
                |candidates| HostEvidence::Fallbacks(FallbackAssessment::Complete(candidates));
            assert_eq!(
                assess(
                    &mut target,
                    ReasonCode::EncoderNoViableBackend,
                    complete(vec![plugin.clone()])
                ),
                Decision::NeedsEvidence,
            );
            assert_eq!(
                assess(
                    &mut target,
                    ReasonCode::EncoderNoViableBackend,
                    complete(vec![plugin, core])
                ),
                Decision::UseFallback {
                    candidate: "core encoder".into()
                },
            );
        }
    }
}

#[test]
fn only_identifiable_candidates_can_establish_exhaustion_or_authorize_a_fallback() {
    let (host, _) = harness();
    for kind in [TargetKind::Request, TargetKind::Session] {
        let mut target = target(&host, kind, forbidden_action);
        let failure = FallbackStatus::Failed("unavailable".into());
        for mut routes in [
            vec![candidate("  ", failure.clone())],
            vec![
                candidate("route", failure.clone()),
                candidate("route", failure.clone()),
            ],
            vec![candidate("line\nbreak", FallbackStatus::Available)],
            vec![
                candidate("route", failure.clone()),
                candidate("route", FallbackStatus::Available),
            ],
        ] {
            let evidence = |routes| HostEvidence::Fallbacks(FallbackAssessment::Complete(routes));
            let reason = ReasonCode::CaptureNoViableBackend;
            assert_eq!(
                assess(&mut target, reason, evidence(routes.clone())),
                Decision::NeedsEvidence
            );
            routes.push(candidate("independent", FallbackStatus::Available));
            assert_eq!(
                assess(&mut target, reason, evidence(routes)),
                Decision::UseFallback {
                    candidate: "independent".into()
                }
            );
        }
    }
}

#[test]
fn complete_empty_inventory_can_block_and_a_target_is_enforced_once() {
    let (host, audit) = harness();
    for (kind, decision) in [
        (TargetKind::Request, Decision::Reject),
        (TargetKind::Session, Decision::Terminate),
    ] {
        for reason in CRITICAL {
            if kind == TargetKind::Session && request_only(reason) {
                continue;
            }
            let applied = Arc::new(Mutex::new(Vec::new()));
            let mut target = target(&host, kind, {
                let applied = applied.clone();
                move |enforcement| applied.lock().unwrap().push(enforcement)
            });
            let empty = HostEvidence::Fallbacks(FallbackAssessment::Complete(vec![]));
            assert_eq!(assess(&mut target, reason, empty.clone()), decision);
            assert_eq!(
                assess(&mut target, reason, empty),
                Decision::AlreadyEnforced
            );
            let events = audit.snapshot().unwrap();
            let attempts = &events[events.len() - 2..];
            assert_ne!(attempts[0].id, attempts[1].id);
            let actions = applied.lock().unwrap();
            assert_eq!(actions.len(), 1);
            assert_eq!(actions[0].audit_id(), attempts[0].id);
        }
    }
}

#[test]
fn advisory_reasons_never_block_even_with_blocking_evidence() {
    let (host, _) = harness();
    for kind in [TargetKind::Request, TargetKind::Session] {
        let mut target = target(&host, kind, forbidden_action);
        for &reason in ReasonCode::ALL {
            let classification = reason.classification();
            if !matches!(
                classification,
                Classification::Warning | Classification::Informational
            ) {
                continue;
            }
            for evidence in [
                HostEvidence::Observation,
                HostEvidence::VerifiedSecurityViolation,
                HostEvidence::Fallbacks(FallbackAssessment::Complete(vec![])),
            ] {
                assert_eq!(assess(&mut target, reason, evidence), Decision::Continue);
            }
            let evidence = HostEvidence::Fallbacks(FallbackAssessment::Complete(vec![candidate(
                "SDR",
                FallbackStatus::Available,
            )]));
            let expected = match classification {
                Classification::Warning if reason != ReasonCode::PluginCleanupFailed => {
                    Decision::UseFallback {
                        candidate: "SDR".into(),
                    }
                }
                _ => Decision::Continue,
            };
            assert_eq!(assess(&mut target, reason, evidence), expected);
        }
    }
}

#[test]
fn component_reports_are_audited_with_bound_origin_and_never_enforce() {
    let (host, audit) = harness();
    for kind in [TargetKind::Request, TargetKind::Session] {
        let target = target(&host, kind, forbidden_action);
        let origin = Origin::plugin("capture service", "third-party capture");
        let reporter = target.reporter(origin.clone());
        for &reason in ReasonCode::ALL {
            let condition = Condition::new(reason).with_error("component observation");
            let source_line = line!() + 1;
            reporter.report(condition.clone());
            let event = audit.snapshot().unwrap().pop().unwrap();
            assert_eq!(event.target, target.id());
            assert_eq!(event.origin, origin);
            assert_eq!(event.condition, condition);
            assert_eq!(event.evidence, Evidence::ComponentReport);
            assert_eq!(event.location.line(), source_line);
            match reason.classification() {
                Classification::Critical | Classification::SecurityPolicy => {
                    assert_eq!(event.decision, Decision::NeedsEvidence);
                    assert_eq!(event.classification, Classification::Warning);
                }
                classification => {
                    assert_eq!(event.decision, Decision::Continue);
                    assert_eq!(event.classification, classification);
                }
            }
        }
    }
}

#[test]
fn bounded_audit_keeps_the_most_recent_events() {
    let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(2).unwrap()));
    let host = NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog));
    let mut request = host.manage_request(forbidden_action);
    let audit_ids = [
        ReasonCode::HdrUnavailable,
        ReasonCode::VrrUnavailable,
        ReasonCode::DisplayConfigFailed,
    ]
    .map(|reason| {
        request
            .assess(
                Origin::component("display"),
                Condition::new(reason),
                HostEvidence::Observation,
            )
            .audit_id
    });
    let retained: Vec<_> = audit
        .snapshot()
        .unwrap()
        .iter()
        .map(|event| event.id)
        .collect();
    assert_eq!(retained, audit_ids[1..]);
}

struct FailedRecorder;

impl AuditRecorder for FailedRecorder {
    fn record(&self, _: &AuditEvent) -> Result<(), RecordError> {
        Err(RecordError::new("storage unavailable"))
    }
}

#[derive(Default)]
struct EmergencyCapture(Mutex<Vec<(AuditEvent, RecordError)>>);

impl EmergencyLogger for EmergencyCapture {
    fn record_failure(&self, event: &AuditEvent, error: &RecordError) {
        self.0.lock().unwrap().push((event.clone(), error.clone()));
    }
}

#[test]
fn audit_failure_uses_emergency_log_before_security_enforcement() {
    let emergency = Arc::new(EmergencyCapture::default());
    let host = NetworkHost::new(Arc::new(FailedRecorder), emergency.clone());
    let invoked = Arc::new(Mutex::new(Vec::new()));

    for (kind, expected) in [
        (TargetKind::Request, Decision::Reject),
        (TargetKind::Session, Decision::Terminate),
    ] {
        let mut target = target(&host, kind, {
            let emergency = emergency.clone();
            let expected = expected.clone();
            let invoked = invoked.clone();
            move |enforcement| {
                let logs = emergency.0.lock().unwrap();
                let (event, error) = logs.last().expect("emergency audit precedes enforcement");
                assert_eq!(event.id, enforcement.audit_id());
                assert_eq!(event.decision, expected);
                assert_eq!(event.classification, Classification::SecurityPolicy);
                assert_eq!(error.to_string(), "storage unavailable");
                invoked.lock().unwrap().push(enforcement.target().kind());
            }
        });
        assert_eq!(
            assess(
                &mut target,
                ReasonCode::AuthInvalid,
                HostEvidence::VerifiedSecurityViolation
            ),
            expected,
        );
    }
    assert_eq!(emergency.0.lock().unwrap().len(), 2);
    assert_eq!(
        *invoked.lock().unwrap(),
        [TargetKind::Request, TargetKind::Session]
    );
}

#[test]
fn emergency_logger_panic_preserves_warning_and_single_use_enforcement() {
    struct PanicLog;
    impl EmergencyLogger for PanicLog {
        fn record_failure(&self, _: &AuditEvent, _: &RecordError) {
            panic!("emergency diagnostic unavailable");
        }
    }
    let host = NetworkHost::new(Arc::new(FailedRecorder), Arc::new(PanicLog));
    let (send, received) = std::sync::mpsc::channel();
    let mut target = host.manage_request(move |event| send.send(event).unwrap());
    assert_eq!(
        assess(
            &mut target,
            ReasonCode::PluginCleanupFailed,
            HostEvidence::Observation
        ),
        Decision::Continue
    );
    assert!(received.try_recv().is_err());
    let receipt = target.assess(
        Origin::component("test"),
        Condition::new(ReasonCode::AuthInvalid),
        HostEvidence::VerifiedSecurityViolation,
    );
    assert_eq!(receipt.decision, Decision::Reject);
    let effect = received.try_recv().unwrap();
    assert_eq!(effect.audit_id(), receipt.audit_id);
    assert_eq!(effect.target(), target.id());
    assert_eq!(effect.reason(), ReasonCode::AuthInvalid);
    assert_eq!(
        assess(
            &mut target,
            ReasonCode::AuthInvalid,
            HostEvidence::VerifiedSecurityViolation
        ),
        Decision::AlreadyEnforced
    );
    assert!(received.try_recv().is_err());
}

#[test]
fn failed_cleanup_is_warning_only_for_start_and_end_even_with_blocking_evidence() {
    let (host, audit) = harness();
    for kind in [TargetKind::Request, TargetKind::Session] {
        let mut target = target(&host, kind, forbidden_action);
        for evidence in [
            HostEvidence::VerifiedSecurityViolation,
            HostEvidence::Fallbacks(FallbackAssessment::Complete(vec![])),
            HostEvidence::Fallbacks(FallbackAssessment::Complete(vec![candidate(
                "replacement",
                FallbackStatus::Available,
            )])),
        ] {
            assert_eq!(
                assess(&mut target, ReasonCode::PluginCleanupFailed, evidence),
                Decision::Continue
            );
        }
    }
    assert!(
        audit
            .snapshot()
            .unwrap()
            .iter()
            .all(|e| e.classification == Classification::Warning)
    );
}

#[test]
fn concurrent_critical_assessment_wins_session_settlement() {
    let (host, audit) = harness();
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let mut target = host.manage_session(move |action| {
        entered_tx.send(action).unwrap();
        wait.recv().unwrap();
    });
    let settlement = target.shared_session().unwrap();
    let worker = std::thread::spawn(move || {
        target.assess(
            Origin::component("encoder"),
            Condition::new(ReasonCode::EncoderNoViableBackend),
            HostEvidence::Fallbacks(FallbackAssessment::Complete(vec![])),
        )
    });
    let action = entered
        .recv_timeout(std::time::Duration::from_secs(1))
        .unwrap();
    let (closed, observed) = std::sync::mpsc::channel();
    let closer = std::thread::spawn(move || {
        settlement.settle();
        closed.send(()).unwrap();
    });
    observed
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("settlement waited for the enforcement callback");
    release.send(()).unwrap();
    let receipt = worker.join().unwrap();
    closer.join().unwrap();
    assert_eq!(receipt.decision, Decision::Terminate);
    assert_eq!(action.audit_id(), receipt.audit_id);
    assert_eq!(audit.snapshot().unwrap()[0].id, receipt.audit_id);
    let mut other = host.manage_session(|_| panic!("unrelated session terminated"));
    assert_eq!(
        other
            .assess(
                Origin::component("media"),
                Condition::new(ReasonCode::SessionEndedNormally),
                HostEvidence::Observation
            )
            .decision,
        Decision::Continue
    );
    assert!(host.manage_request(|_| {}).shared_session().is_none());
}

#[test]
fn enforcement_callback_can_reenter_session_settlement() {
    let (host, _) = harness();
    let slot = std::sync::Arc::new(std::sync::Mutex::new(None::<vibeshine::SharedSession>));
    let callback_slot = slot.clone();
    let (done, observed) = std::sync::mpsc::channel();
    let mut target = host.manage_session(move |action| {
        let session = callback_slot.lock().unwrap().take().unwrap();
        assert_eq!(session.settle().unwrap().audit_id(), action.audit_id());
        done.send(()).unwrap();
    });
    *slot.lock().unwrap() = target.shared_session();
    let worker = std::thread::spawn(move || {
        target.assess(
            Origin::component("encoder"),
            Condition::new(ReasonCode::EncoderNoViableBackend),
            HostEvidence::Fallbacks(FallbackAssessment::Complete(vec![])),
        )
    });
    observed
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("callback could not settle its session");
    assert_eq!(worker.join().unwrap().decision, Decision::Terminate);
}

#[test]
fn operator_disconnect_uses_the_media_target_once_and_cannot_follow_a_replacement() {
    let (host, audit) = harness();
    let (send, recv) = std::sync::mpsc::channel();
    let target = host.manage_session(move |action| send.send(action).unwrap());
    let access = target.shared_session().unwrap();
    let receipt = access.assess_access_withdrawal(Origin::component("device console"));
    let action = recv.try_recv().unwrap();
    assert_eq!(receipt.decision, Decision::Terminate);
    assert_eq!(action.target(), target.id());
    assert_eq!(action.reason(), ReasonCode::AuthorizationDenied);
    assert_eq!(action.audit_id(), receipt.audit_id);
    assert!(
        audit
            .snapshot()
            .unwrap()
            .iter()
            .any(|e| e.target == action.target()
                && e.id == action.audit_id()
                && e.condition.reason == action.reason()
                && e.decision == Decision::Terminate)
    );
    assert_eq!(access.settle().unwrap().audit_id(), action.audit_id());

    let replacement = host.manage_session(|_| panic!("late disconnect followed the device"));
    let late = access.assess_access_withdrawal(Origin::component("late request"));
    assert_ne!(late.decision, Decision::Terminate);
    assert!(recv.try_recv().is_err());
    assert!(replacement.shared_session().unwrap().settle().is_none());
}
