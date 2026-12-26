use super::*;
use std::{sync::atomic::AtomicBool, time::Duration};
use vibeshine_sdk::{
    lifecycle::contract,
    outcome::contract::{Effect, Scenario},
};

#[test]
fn display_owner_retirement_and_recovery() {
    contract::verify(Duration::from_millis(500), |fixture| {
        let (_owner, reply) = acquire(
            &fixture.logger(),
            Instant::now() + Duration::from_secs(2),
            || true,
            Arc::new(move |ctx, _, decision| {
                fixture
                    .prepare(ctx)
                    .and_then(|_| fixture.start())
                    .and_then(|_| fixture.operate())
                    .map_err(|error| fail(ctx, decision, &error.to_string()))?;
                decision.fulfill(Ok(()))
            }),
        )
        .map_err(|error| error.to_string())?;
        reply
            .result
            .map_err(|_| reply.decision.explanation().unwrap().reason.clone())
    });
}

#[test]
fn display_authority_preserves_dispositions_and_rejects_missing_evidence() {
    let logger = Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into()));
    vibeshine_sdk::outcome::contract::verify(|scenario| {
        let applied = Arc::new(AtomicBool::new(false));
        let observed_output = applied.clone();
        let reply = acquire(
            &logger,
            Instant::now() + Duration::from_secs(2),
            || true,
            Arc::new(move |ctx, _, decision| {
                let explain = |action, cause| {
                    Decision::explained(
                        ctx.logger(),
                        Warning::new("Display unavailable", cause, "No new mode was applied")
                            .for_operation("display.prepare", action)
                            .with_audit_id(83),
                    )
                };
                match scenario {
                    Scenario::Failed => {
                        *decision = explain(FailureAction::FailOperation, "Device busy");
                        return Err(InterfaceError::ProviderFailed);
                    }
                    Scenario::ExplainedFallback => {
                        *decision =
                            explain(FailureAction::UseFallback, "Using a host-approved mode")
                    }
                    Scenario::Unanswered => (),
                    Scenario::UnexplainedFallback => {
                        *decision = explain(FailureAction::UseFallback, "")
                    }
                    Scenario::ContradictoryDisposition => {
                        return decision.fulfill(Err(InterfaceError::Busy));
                    }
                    Scenario::Idle => *decision = Decision::fulfilled(),
                    _ => {
                        applied.store(true, Ordering::Release);
                        *decision = Decision::fulfilled();
                    }
                }
                Ok(())
            }),
        );
        let completion = match reply {
            Err(InterfaceError::ProviderFailed) => return (Effect::Failed, true),
            other => other.unwrap().1,
        };
        if let Some(warning) = completion.decision.explanation() {
            assert_eq!(warning.audit_id, Some(83));
        }
        let observed = match completion.result {
            Err(_) => Effect::Failed,
            Ok(()) if completion.decision.explanation().is_some() => Effect::Fallback,
            Ok(()) if observed_output.load(Ordering::Acquire) => Effect::Delivered,
            _ => Effect::Idle,
        };
        (observed, false)
    });
}

#[test]
fn graph_cannot_install_a_linked_display_adapter() {
    assert!(serde_json::from_str::<Target>(r#"{"provider":"test","resource":"seat1"}"#).is_err());
    #[cfg(target_os = "linux")]
    let json = r#"{"card":1,"connector":7,"width":1280,"height":720,"refresh_millihz":60000}"#;
    #[cfg(windows)]
    let json = r#"{"device_name":"DISPLAY1","monitor_interface":"monitor","width":1280,"height":720,"refresh_millihz":60000}"#;
    let target: Target = serde_json::from_str(json).unwrap();
    target.validate().unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(serde_json::to_string(&target).unwrap(), json);
    #[cfg(windows)]
    {
        let normalized = serde_json::to_string(&target).unwrap();
        let explicit = json.replace(r#""width""#, r#""allow_temporary_mode":false,"width""#);
        assert_eq!(normalized, explicit);
        let opted_in: Target = serde_json::from_str(&explicit.replace("false", "true")).unwrap();
        assert_ne!(serde_json::to_string(&opted_in).unwrap(), normalized);
    }
    let invalid = json.replace("60000", "0");
    assert!(
        serde_json::from_str::<Target>(&invalid)
            .unwrap()
            .validate()
            .is_err()
    );
}
