//! Signed session plugins use the host's interface registry. The launcher
//! grants each worker only the services selected for its deployment.
use super::events::merge;
use crate::Pairing;
use std::{path::Path, sync::Arc};
use vibeshine_module_state::interfaces::{Grant, SessionInterfaces};
use vibeshine_sdk::{
    interfaces::{InterfaceError, extensions::Answer},
    lifecycle::ProviderContext,
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    session::{
        ColorMatrix, EVENT, FRAME_PLAN, PREPARE, SessionEvent, SessionHooks, StreamInfo, StreamPlan,
    },
    stream::ProviderResult,
};

pub(super) const CALLER: &str = "moonlight";

impl Pairing {
    /// Load the operator-composed session hooks. The configuration path
    /// and package pins must come from a trusted operator. Streaming remains
    /// available if optional hooks cannot be loaded.
    pub fn with_session_workers(self, config: &Path, host: vibeshine::NetworkHost) -> Self {
        let graph = self.load_worker_graph(config, host);
        self.attach_session_interfaces(graph)
    }

    /// Install a programmatically composed graph of signed workers and
    /// trusted built-ins. The host adds its read-only session view before
    /// activating the graph. Each service still needs a grant to read it.
    pub fn with_session_interfaces(self, interfaces: SessionInterfaces) -> Self {
        self.attach_session_interfaces(Ok(interfaces))
    }

    pub(crate) fn register_client_monitor(
        &mut self,
        graph: &mut SessionInterfaces,
    ) -> Result<(), crate::Error> {
        let monitor = self.extensions.listeners.monitor.get_or_insert_default();
        graph.register_session_monitor(monitor.clone())
    }

    pub(crate) fn attach_graph(
        &mut self,
        graph: Arc<SessionInterfaces>,
    ) -> Result<(), crate::Error> {
        // Signed client request hooks remain a separate, Linux-only route.
        #[cfg(target_os = "linux")]
        self.protocol.hooks.attach(graph.clone());
        if let Some(source) = super::processing::Source::bind(&graph)? {
            Arc::make_mut(&mut self.extensions.listeners.processors).push(source);
        }
        if let Some(grants) = graph.hook_grants(FRAME_PLAN.name()) {
            graph.builtin(CALLER, &grants)?;
            Arc::make_mut(&mut self.extensions.listeners.frames).push(FramePlanSource {
                graph: graph.clone(),
                grants,
            });
        }
        if graph.hook_grants(PREPARE.name()).is_some() || graph.hook_grants(EVENT.name()).is_some()
        {
            let hooks = SessionPlugins::from_shared(graph)?;
            let logger = vibeshine_module_state::diagnostic_logger("vibeshine-core.session");
            self.extensions.listeners.add(hooks, &logger);
        }
        Ok(())
    }

    fn attach_session_interfaces(mut self, graph: Result<SessionInterfaces, crate::Error>) -> Self {
        let load = graph.and_then(|mut graph| {
            let client_hooks = vibeshine_sdk::client::hooks::Stage::ALL
                .iter()
                .any(|s| graph.hook_grants(s.hook().name()).is_some());
            let session_hooks = super::processing::Source::configured(&graph)
                || graph.hook_grants(FRAME_PLAN.name()).is_some()
                || graph.hook_grants(PREPARE.name()).is_some()
                || graph.hook_grants(EVENT.name()).is_some();
            if !(session_hooks || (cfg!(target_os = "linux") && client_hooks)) {
                return Err("No recognized hooks are configured".into());
            }
            #[cfg(windows)]
            if client_hooks {
                let logger = vibeshine_module_state::diagnostic_logger("vibeshine-core.session");
                let _ = logger.log_warning(
                    "Signed client request hooks are unavailable",
                    "The Windows session adapter only subscribes to session preparation, frame plans and events",
                    "The host skips request callbacks and continues with the configured session hooks",
                );
            }
            self.register_client_monitor(&mut graph)?;
            self.attach_graph(Arc::new(graph))
        });
        if load.is_err() {
            let logger = vibeshine_module_state::diagnostic_logger("vibeshine-core.session");
            let _ = logger.log_warning(
                "Could not load the Moonlight session hooks",
                "The configuration, signed packages or session hook registrations were unavailable or invalid",
                "Streams continue without this group of optional session hooks",
            );
        }
        self
    }
}

/// A distinct hook prevents legacy preparation replies from gaining effect
/// authority. It shares the original PLAY deadline and the same graph lifetime.
#[derive(Clone)]
pub(super) struct FramePlanSource {
    graph: Arc<SessionInterfaces>,
    grants: Vec<Grant>,
}

impl FramePlanSource {
    pub(super) fn prepare(
        &self,
        info: &StreamInfo,
        subject: &vibeshine_sdk_security::session::Subject,
        deadline: std::time::Instant,
    ) -> Option<ColorMatrix> {
        let logger = vibeshine_module_state::diagnostic_logger("vibeshine-core.session");
        let mut selected = None;
        let mut outcome = Decision::fulfilled();
        let replies = self
            .graph
            .builtin_for_play(&self.grants, info, subject, deadline)
            .map_err(|_| InterfaceError::Unavailable)
            .and_then(|host| FRAME_PLAN.broadcast(&host, info));
        SessionPlugins::report(
            &logger,
            FRAME_PLAN.name(),
            &mut outcome,
            replies,
            |matrix, audit, (interface, major, operation)| {
                if self
                    .graph
                    .plan_lease_for_play(
                        FRAME_PLAN.name(),
                        interface,
                        major,
                        operation,
                        info,
                        subject,
                    )
                    .is_none()
                {
                    let mut warning = Warning::new(
                        "Skipped a session frame plan",
                        "The provider or layer no longer holds the required session grant",
                        "The host continues with another approved transform or the original colors",
                    )
                    .for_operation(FRAME_PLAN.name(), FailureAction::Degrade);
                    warning.audit_id = audit;
                    return Some(Decision::explained(&logger, warning));
                }
                selected.get_or_insert(matrix);
                None
            },
        );
        if std::time::Instant::now() >= deadline {
            let _ = logger.log_warning(
                "A frame plan arrived too late",
                "The shared PLAY deadline expired",
                "The host skips this cosmetic transform",
            );
            return None;
        }
        selected
    }
}

pub struct SessionPlugins {
    interfaces: Arc<SessionInterfaces>,
    grants: Vec<Grant>,
    prepare: bool,
    event: bool,
}

impl SessionPlugins {
    pub fn new(interfaces: SessionInterfaces) -> Result<Self, crate::Error> {
        Self::from_shared(Arc::new(interfaces))
    }

    fn from_shared(interfaces: Arc<SessionInterfaces>) -> Result<Self, crate::Error> {
        let prepare = interfaces.hook_grants(PREPARE.name());
        let event = interfaces.hook_grants(EVENT.name());
        let enabled = (prepare.is_some(), event.is_some());
        let grants: Vec<_> = prepare.into_iter().chain(event).flatten().collect();
        if grants.is_empty() {
            return Err("No recognized session hooks are configured".into());
        }
        interfaces.builtin(CALLER, &grants)?;
        Ok(Self {
            interfaces,
            grants,
            prepare: enabled.0,
            event: enabled.1,
        })
    }

    pub(super) fn report<T>(
        logger: &Logger,
        operation: &'static str,
        decision: &mut Decision,
        replies: Result<Vec<Answer<T>>, InterfaceError>,
        mut accept: impl FnMut(T, Option<u64>, (&str, u16, &str)) -> Option<Decision>,
    ) {
        let mut failed = false;
        let mut forwarded = None;
        let mut warn = |reason: &str, audit_id| {
            let reason = reason.trim();
            let reason = &reason[..reason.floor_char_boundary(256)];
            let mut warning = Warning::new(
                "A session plugin did not return a usable result",
                reason,
                "The host skips this contribution and keeps the other session hooks",
            )
            .for_operation(operation, FailureAction::Degrade);
            warning.audit_id = audit_id;
            let explanation = Decision::explained(logger, warning);
            if !failed {
                *decision = explanation;
                failed = true;
            }
        };
        match replies {
            Err(error) => warn(error.reason(), None),
            Ok(replies) => {
                for answer in replies {
                    match answer.reply {
                        Err(error) => warn(error.reason(), None),
                        Ok(reply) => {
                            let audit = reply.decision.explanation().and_then(|w| w.audit_id);
                            match reply.result {
                                Err(error) => {
                                    let reason = reply
                                        .decision
                                        .explanation()
                                        .map_or(error.reason(), |warning| warning.reason.as_str());
                                    warn(reason, audit)
                                }
                                Ok(value) => match reply.decision.check_result(true) {
                                    Ok(()) => {
                                        let correction = accept(
                                            value,
                                            audit,
                                            (&answer.interface, answer.major, &answer.operation),
                                        );
                                        if forwarded.is_none() {
                                            forwarded = correction.or_else(|| {
                                                reply
                                                    .decision
                                                    .explanation()
                                                    .is_some()
                                                    .then_some(reply.decision)
                                            });
                                        }
                                    }
                                    Err(cause) => warn(cause, audit),
                                },
                            }
                        }
                    }
                }
            }
        }
        if !failed {
            *decision = forwarded.unwrap_or_else(Decision::fulfilled);
        }
    }
}

impl SessionHooks for SessionPlugins {
    fn prepare(
        &mut self,
        info: &StreamInfo,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<StreamPlan> {
        let mut plan = StreamPlan::default();
        if !self.prepare {
            return decision.fulfill(Ok(plan));
        }
        let replies = self
            .interfaces
            .builtin(CALLER, &self.grants)
            .map_err(|_| InterfaceError::Unavailable)
            .and_then(|host| PREPARE.broadcast(&host, info));
        Self::report(
            context.logger(),
            PREPARE.name(),
            decision,
            replies,
            |contribution, audit, _| merge(&mut plan, contribution, context.logger(), audit),
        );
        Ok(plan)
    }

    fn event(
        &mut self,
        event: &SessionEvent,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<()> {
        if !self.event {
            return decision.fulfill(Ok(()));
        }
        let replies = self
            .interfaces
            .builtin(CALLER, &self.grants)
            .map_err(|_| InterfaceError::Unavailable)
            .and_then(|host| EVENT.broadcast(&host, event));
        Self::report(
            context.logger(),
            EVENT.name(),
            decision,
            replies,
            |(), _, _| None,
        );
        Ok(())
    }
}
