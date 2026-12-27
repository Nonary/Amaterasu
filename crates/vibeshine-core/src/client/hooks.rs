//! Request hooks share the existing session interface graph. Extensions may
//! ask for a host check. Only the host verifies evidence and enforces it.
use super::*;
use crate::pairing::Failure;
use std::{cell::RefCell, collections::BTreeSet};
use vibeshine::stream_layers::ServiceLayer;
use vibeshine_network_reporting::ReasonCode;
use vibeshine_sdk::client::hooks::{Advice, Event, Listener, Outcome, Requirement, Stage};
use vibeshine_sdk::interfaces::extensions::{HOOKS, MAJOR};
use vibeshine_sdk_security::{Mediator, Operation};

#[derive(Default)]
pub(crate) struct Listeners {
    native: Vec<Native>,
    subscribers: Vec<Arc<Installed>>,
    guards: Vec<vibeshine_sdk::client::hooks::Guard>,
    #[cfg(target_os = "linux")]
    graphs: Vec<Arc<vibeshine_module_state::interfaces::SessionInterfaces>>,
}

struct Native {
    authority: Mediator,
    layer: ServiceLayer<Event, Option<Completion<Advice>>>,
    logger: Logger,
}

impl Pairing {
    /// Subscribe an independent, bounded request listener. Multiple listeners
    /// compose. No listener receives a continuation or the credentials.
    pub fn with_client_hooks(
        mut self,
        id: &str,
        stages: &[Stage],
        listener: impl Listener,
    ) -> Result<Self, Error> {
        vibeshine_sdk::interfaces::Requirement::new(id, 1, 0).validate()?;
        if stages.is_empty() || self.protocol.hooks.native.len() >= 8 {
            return Err("Invalid hook count or empty subscription".into());
        }
        let operations = stages
            .iter()
            .map(|stage| Operation::hook(&stage.hook()))
            .collect::<BTreeSet<_>>();
        let authority = Mediator::callbacks(id, operations)?;
        let active = authority.clone();
        let logger = vibeshine_module_state::diagnostic_logger(id);
        let layer = ServiceLayer::start_with_context(&logger, move |context| {
            Ok(move |event: Event| {
                active
                    .allows(HOOKS, MAJOR, event.stage.hook().name())
                    .then(|| {
                        Completion::run(|decision| {
                            listener.event(&event, context.logger(), decision)
                        })
                    })
            })
        })?;
        self.protocol.hooks.native.push(Native {
            authority,
            layer,
            logger,
        });
        Ok(self)
    }
}

impl Listeners {
    pub(super) fn subscribe(&mut self, provider: &Arc<Installed>) {
        self.guards.extend_from_slice(&provider.manifest.guards);
        // Access masks protect catalog visibility, launch, stream and
        // per-packet input. Routes check their own operation before dispatch.
        // Bind other host operations where their true target is known, e.g.
        // a terminate tile and a wire /cancel share the same check.
        use sdk::operations as op;
        for rule in &provider.manifest.device.rules {
            let stage = match rule.operation.as_str() {
                op::PAIR => Stage::BeforePair,
                op::FORGET | op::PROBE => Stage::BeforeDispatch,
                op::DISCOVER => Stage::BeforeDiscovery,
                op::ASSET => Stage::BeforeCatalog,
                op::RESUME | op::INPUT => Stage::BeforeLaunch,
                op::CANCEL => Stage::BeforeCancel,
                _ => continue,
            };
            self.guards.push(sdk::hooks::Guard {
                stage,
                operation: Some(rule.operation.clone()),
                app_id: None,
                require: Requirement::Permission(rule.operation.clone()),
            });
        }
        if !provider.manifest.listen.is_empty() {
            self.subscribers.push(provider.clone());
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn attach(
        &mut self,
        graph: Arc<vibeshine_module_state::interfaces::SessionInterfaces>,
    ) -> bool {
        let active = Stage::ALL
            .iter()
            .any(|s| graph.hook_grants(s.hook().name()).is_some());
        if active {
            graph.activate();
            self.graphs.push(graph);
        }
        active
    }

    pub(crate) fn enabled(&self) -> bool {
        #[cfg(target_os = "linux")]
        if !self.graphs.is_empty() {
            return true;
        }
        !self.guards.is_empty() || !self.native.is_empty() || !self.subscribers.is_empty()
    }

    fn notify(&self, event: &Event, logger: &Logger) -> Vec<Requirement> {
        #[cfg(not(target_os = "linux"))]
        let _ = logger;
        let point = event.stage.hook();
        let mut checks: Vec<_> = self
            .guards
            .iter()
            .filter(|g| g.applies(event))
            .map(|g| g.require.clone())
            .collect();
        let warn = |logger: &Logger, cause: &str, audit_id| {
            use vibeshine_sdk::logging::{FailureAction, Warning};
            let mut warning = Warning::new(
                "A client hook was skipped",
                cause,
                "The host keeps the registered permissions and continues with other hooks",
            )
            .for_operation(point.name(), FailureAction::Degrade);
            warning.audit_id = audit_id;
            let _ = logger.record_warning(warning);
        };
        let mut apply = |reply: Completion<Advice>, log: &Logger| {
            if let Err(cause) = reply.decision.check_result(true) {
                report_violation(
                    log,
                    point.name(),
                    cause,
                    "This client hook contribution is ignored",
                );
            } else if !event.stage.accepts_checks() && !reply.result.require.is_empty() {
                warn(
                    log,
                    "A completion notification cannot change a finished operation",
                    None,
                );
            } else if reply.result.require.len() > 16
                || reply
                    .result
                    .require
                    .iter()
                    .any(|r| matches!(r,Requirement::Permission(name) if name.len()>128))
            {
                warn(log, "A hook returned too many or oversized checks", None);
            } else {
                checks.extend(reply.result.require);
            }
        };
        for provider in &self.subscribers {
            if !provider.manifest.listen.contains(&event.stage) {
                continue;
            }
            match provider.settings() {
                Ok(s) if !s.enabled => continue,
                Ok(_) => (),
                Err(_) => {
                    warn(
                        &provider.logger,
                        "Unable to verify the listener settings",
                        None,
                    );
                    continue;
                }
            }
            if let Some(reply) = provider.reported(sdk::EVENT, event) {
                apply(reply, &provider.logger);
            }
        }
        for listener in &self.native {
            let deadline = Instant::now() + Duration::from_millis(100);
            if listener.authority.allows(HOOKS, MAJOR, point.name()) {
                match listener.layer.invoke_when_ready(event.clone(), deadline) {
                    Ok(Some(reply)) if listener.authority.active() => {
                        apply(reply, &listener.logger)
                    }
                    Ok(_) => warn(
                        &listener.logger,
                        "The listener's permission was withdrawn",
                        None,
                    ),
                    Err(_) => warn(
                        &listener.logger,
                        "The listener is unavailable, busy or past its deadline",
                        None,
                    ),
                }
            }
        }
        #[cfg(target_os = "linux")]
        for graph in &self.graphs {
            let Some(grants) = graph.hook_grants(point.name()) else {
                continue;
            };
            let result = graph
                .builtin_until(
                    "moonlight",
                    &grants,
                    Instant::now() + Duration::from_millis(100),
                )
                .map_err(|_| vibeshine_sdk::interfaces::InterfaceError::Unavailable)
                .and_then(|caller| point.broadcast(&caller, event));
            match result {
                Ok(answers) => {
                    for answer in answers {
                        match answer.reply {
                            Ok(reply) => match reply.result {
                                Ok(value) => apply(
                                    Completion {
                                        result: value,
                                        decision: reply.decision,
                                    },
                                    logger,
                                ),
                                Err(error) => warn(
                                    logger,
                                    error.reason(),
                                    reply.decision.explanation().and_then(|w| w.audit_id),
                                ),
                            },
                            Err(error) => warn(logger, error.reason(), None),
                        }
                    }
                }
                Err(error) => warn(logger, error.reason(), None),
            }
        }
        checks
    }
}

/// Passed by reference from one wire request to its resolved operation.
/// Each stage may add checks. No stage may discard an earlier requirement.
/// Nothing is shared between requests or held across a provider callback.
#[derive(Default)]
struct Checks {
    encrypted: bool,
    paired: bool,
    connected: bool,
    permissions: BTreeSet<String>,
}

pub(crate) struct RequestContext {
    id: u64,
    checks: RefCell<Checks>,
}

impl RequestContext {
    pub(crate) fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            checks: RefCell::default(),
        }
    }
}

/// Evidence is always read by the host. Listeners only see the public event.
pub(crate) struct Observation<'a> {
    pairing: &'a Pairing,
    context: &'a RequestContext,
    event: Event,
    cert: Option<&'a [u8]>,
}

impl<'a> Observation<'a> {
    pub(crate) fn begin(
        pairing: &'a Pairing,
        context: &'a RequestContext,
        operation: &str,
        encrypted: bool,
    ) -> Self {
        Self {
            pairing,
            context,
            cert: None,
            event: Event {
                request_id: context.id,
                stage: Stage::BeforeAuth,
                operation: operation.into(),
                encrypted,
                device: None,
                connected: false,
                app_id: None,
                outcome: None,
            },
        }
    }

    pub(crate) fn verified(&mut self, cert: &'a [u8], connected: bool) {
        self.cert = Some(cert);
        self.event.device = Some(client_id(&HEXLOWER.encode(&hash(&[cert]))));
        self.event.connected = connected;
    }

    pub(crate) fn authenticate(&mut self, leaf: Option<&'a [u8]>) -> Result<(), Failure> {
        let hooks = &self.pairing.protocol.hooks;
        let mut checks = hooks.notify(&self.event, &self.pairing.protocol.logger);
        if let Some(cert) = leaf
            && self.pairing.host.trusted(cert)?
        {
            self.cert = Some(cert);
            self.event.device = Some(client_id(&HEXLOWER.encode(&hash(&[cert]))));
            self.event.connected = self.pairing.connected(cert);
        }
        self.event.stage = Stage::AfterAuth;
        checks.extend(hooks.notify(&self.event, &self.pairing.protocol.logger));
        self.verify(checks)
    }

    pub(crate) fn check(&mut self, stage: Stage, app: Option<u32>) -> Result<(), Failure> {
        self.event.stage = stage;
        self.event.app_id = app;
        self.verify(
            self.pairing
                .protocol
                .hooks
                .notify(&self.event, &self.pairing.protocol.logger),
        )
    }

    pub(crate) fn finish(&mut self, stage: Stage, outcome: Outcome) {
        self.event.stage = stage;
        self.event.outcome = Some(outcome);
        self.pairing
            .protocol
            .hooks
            .notify(&self.event, &self.pairing.protocol.logger);
    }

    fn verify(&self, requirements: Vec<Requirement>) -> Result<(), Failure> {
        for check in requirements {
            match check {
                Requirement::Encrypted => self.context.checks.borrow_mut().encrypted = true,
                Requirement::Paired => self.context.checks.borrow_mut().paired = true,
                Requirement::Connected => self.context.checks.borrow_mut().connected = true,
                Requirement::Permission(op) => {
                    if self.pairing.protocol.declared(&op) {
                        self.context.checks.borrow_mut().permissions.insert(op);
                    } else {
                        let _ = self.pairing.protocol.logger.log_warning(
                            "Client permission check ignored",
                            "No operator policy declares this permission",
                            "The host keeps all installed access checks",
                        );
                    }
                }
            }
        }
        self.revalidate()
    }

    /// Check current host evidence without calling the listeners again.
    /// Call outside the stream lock, in particular after a wait for a slot.
    pub(crate) fn revalidate(&self) -> Result<(), Failure> {
        let checks = self.context.checks.borrow();
        if checks.encrypted && !self.event.encrypted {
            return Err(Failure::Deny(
                ReasonCode::EncryptionRequired,
                "The requested operation requires an encrypted connection",
            ));
        }
        if !checks.paired && !checks.connected && checks.permissions.is_empty() {
            return Ok(());
        }
        let denied = || {
            Failure::Deny(
                ReasonCode::AuthorizationDenied,
                "The host verified that a required client permission is missing",
            )
        };
        let cert = self.cert.ok_or_else(denied)?;
        if !self.pairing.host.trusted(cert)? || (checks.connected && !self.pairing.connected(cert))
        {
            return Err(denied());
        }
        if !checks.permissions.is_empty() {
            let record = self.pairing.device_record(cert)?;
            if !checks
                .permissions
                .iter()
                .all(|op| self.pairing.protocol.permits(&record, op))
            {
                return Err(denied());
            }
        }
        Ok(())
    }
}
