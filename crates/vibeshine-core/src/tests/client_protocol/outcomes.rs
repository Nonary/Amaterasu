//! Verify both the provider's disposition and the actual TLS response.
use super::*;
use vibeshine_sdk::{
    logging::{Diagnostic, FailureAction, Warning},
    outcome::contract::{self, Effect, Scenario},
};

struct Echo;
impl api::Protocol for Echo {
    fn manifest(&self) -> api::Manifest {
        api::Manifest {
            routes: vec![api::Route {
                source: api::Source::Get("/sample".into()),
                operation: "sample.read".into(),
                scope: api::Scope::Paired,
                max_body: 0,
                target: api::Target::Service {
                    interface: vibeshine_sdk::interfaces::Requirement::new("example.sample", 1, 0),
                    operation: "read".into(),
                },
            }],
            ..Default::default()
        }
    }
}

struct Sample(Arc<Mutex<Option<Scenario>>>);
impl api::Service for Sample {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: "example.sample".into(),
            major: 1,
            minor: 0,
            client_crate: None,
            operations: vec!["read".into()],
        }
    }

    fn invoke(
        &self,
        request: api::Invocation<'_>,
        logger: &Logger,
        d: &mut Reply,
    ) -> Result<String, api::ServiceError> {
        use Scenario::*;
        assert_eq!(
            (request.caller, request.operation),
            ("example.echo", "read")
        );
        let scenario = self
            .0
            .lock()
            .unwrap()
            .take()
            .expect("operation was replayed");
        match scenario {
            Fulfilled | Recovery => d.fulfill(Ok("delivered".into())),
            Idle => d.fulfill(Ok(String::new())),
            Unanswered => Ok("unconfirmed".into()),
            _ => {
                let action = if matches!(scenario, Failed | ContradictoryDisposition) {
                    FailureAction::FailOperation
                } else {
                    FailureAction::UseFallback
                };
                let mut warning = Warning::new(
                    "Sample unavailable",
                    "The device is offline",
                    if action == FailureAction::FailOperation {
                        "No sample is returned"
                    } else {
                        "A cached sample is returned"
                    },
                )
                .for_operation("client.service", action);
                if scenario == UnexplainedFallback {
                    warning.reason.clear();
                }
                *d = Reply::explained(logger, warning);
                if scenario == Failed {
                    Err(api::ServiceError::Unavailable)
                } else {
                    Ok("cached".into())
                }
            }
        }
    }
}

#[test]
fn service_results_require_a_matching_explanation_even_when_the_log_sink_fails() {
    let db = Database::new();
    let (tx, rx) = mpsc::channel();
    let state = Arc::new(Mutex::new(None));
    let s = Service::configure(&db, |p| {
        let mut p = p
            .with_client_extension("example.echo", Echo)
            .unwrap()
            .with_client_service(
                Sample(state.clone()),
                [api::ServiceGrant::new("example.echo", &["read"])],
            )
            .unwrap();
        p.protocol.logger = Logger::with_diagnostics(move |event| {
            if let Diagnostic::Warning(w) = event
                && w.operation == "client.service"
            {
                tx.send(w.warning.clone()).unwrap();
            }
            Err(std::io::Error::other("diagnostics offline"))
        });
        p
    });
    let device = Device::new();
    s.pairing.host.trust(&device.cert, None).unwrap();
    contract::verify(|scenario| {
        *state.lock().unwrap() = Some(scenario);
        let reply = get(&s, &device, "/sample");
        let (head, text) = reply.split_once("\r\n\r\n").unwrap();
        let effect = match (head.split_whitespace().nth(1), text) {
            (Some("200"), "delivered") => Effect::Delivered,
            (Some("200"), "") => Effect::Idle,
            (Some("200"), "cached") => Effect::Fallback,
            (Some("500"), "") => Effect::Failed,
            _ => panic!("unexpected response to {scenario:?}: {reply}"),
        };
        assert!(state.lock().unwrap().is_none());
        let reported = rx.try_iter().any(|w| w.contains("violated its contract"));
        (effect, reported)
    });
    assert_eq!(field(&get(&s, &device, "/serverinfo"), "PairStatus"), "1");
}

#[test]
fn application_errors_require_a_matching_warning_and_cannot_masquerade_as_success() {
    use Scenario::*;
    use api::{Action, ProblemStatus};
    struct Lookup(Arc<Mutex<Option<Scenario>>>);
    impl api::Protocol for Lookup {
        fn manifest(&self) -> api::Manifest {
            api::Manifest {
                routes: vec![api::Route {
                    source: api::Source::Get("/lookup".into()),
                    operation: "lookup.read".into(),
                    scope: api::Scope::Paired,
                    max_body: 0,
                    target: api::Target::Handler,
                }],
                ..Default::default()
            }
        }
        fn action(&self, _: &api::ActionRequest, logger: &Logger, d: &mut Reply) -> Action {
            let scenario = self
                .0
                .lock()
                .unwrap()
                .take()
                .expect("operation was replayed");
            let conflict = Action::Problem {
                status: ProblemStatus::Conflict,
                body: json!({"error":"conflict"}),
            };
            match scenario {
                Fulfilled | Recovery => d.fulfill(Action::Reply("found".into())),
                Idle => d.fulfill(Action::Reply(String::new())),
                Unanswered => conflict,
                ContradictoryDisposition => d.fulfill(conflict),
                _ => {
                    let mut w = Warning::new(
                        "Lookup conflict",
                        "The requested revision changed",
                        if scenario == Failed {
                            "The client gets a conflict response"
                        } else {
                            "The client gets a cached result"
                        },
                    )
                    .for_operation("client.action", FailureAction::Degrade);
                    if scenario == UnexplainedFallback {
                        w.reason.clear()
                    }
                    *d = Reply::explained(logger, w);
                    if scenario == Failed {
                        conflict
                    } else {
                        Action::Reply("cached".into())
                    }
                }
            }
        }
    }
    let db = Database::new();
    let (tx, rx) = mpsc::channel();
    let state = Arc::new(Mutex::new(None));
    let logger = Logger::with_diagnostics(move |event| {
        if let Diagnostic::Warning(w) = event
            && w.warning.contains("violated its contract")
        {
            let _ = tx.send(w.operation.clone());
        }
        Err(std::io::Error::other("diagnostics offline"))
    });
    let s = Service::configure(&db, |p| {
        p.with_diagnostic_fixture(logger, Lookup(state.clone()))
    });
    let a = Device::new();
    s.pairing.host.trust(&a.cert, None).unwrap();
    contract::verify(|scenario| {
        *state.lock().unwrap() = Some(scenario);
        let reply = get(&s, &a, "/lookup");
        let (head, body) = reply.split_once("\r\n\r\n").unwrap();
        let effect = match (head.split_whitespace().nth(1), body) {
            (Some("200"), "found") => Effect::Delivered,
            (Some("200"), "") => Effect::Idle,
            (Some("200"), "cached") => Effect::Fallback,
            (Some("409"), r#"{"error":"conflict"}"#) if scenario == Failed => {
                assert!(head.starts_with("HTTP/1.1 409 Conflict"));
                assert!(head.contains("Content-Type: application/json"));
                Effect::Failed
            }
            (Some("500"), "") if scenario != Failed => Effect::Failed,
            _ => panic!("unexpected response for {scenario:?}: {reply}"),
        };
        assert!(state.lock().unwrap().is_none());
        let diagnostic = match scenario {
            Unanswered | UnexplainedFallback | ContradictoryDisposition => {
                rx.recv_timeout(std::time::Duration::from_secs(2)).ok()
            }
            _ => rx.try_recv().ok(),
        };
        // The router validates dispositions. Only the host knows that
        // a fulfilled action conflicts with a returned problem body.
        let expected = if scenario == ContradictoryDisposition {
            "client.action"
        } else {
            "interface.dispatch"
        };
        (effect, diagnostic.as_deref() == Some(expected))
    });
}
