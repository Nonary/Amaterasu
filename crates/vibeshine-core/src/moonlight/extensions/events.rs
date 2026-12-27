//! One bounded mailbox per listener. Neither provider code nor a blocking
//! send runs under a session lock. All plans share one slice of PLAY time.
use crate::Pairing;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use vibeshine::{
    plugin_cleanup::worker_logger,
    stream_layers::{LayerError, SessionLayer},
};
use vibeshine_sdk::{
    lifecycle::ProviderContext,
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    session::{Phase, SessionEvent, SessionHooks, StreamInfo, StreamPlan},
    stream::ProviderResult,
};
use vibeshine_sdk_security::callbacks::{Callback, Callbacks};

const PREPARE_BUDGET: Duration = Duration::from_millis(100);

#[derive(Default, Clone)]
pub(super) struct Listeners {
    active: Arc<Vec<Listener>>,
    pub(super) subject: vibeshine_sdk_security::session::Subject,
    #[cfg(any(target_os = "linux", windows))]
    pub(super) processors: Arc<Vec<super::processing::Source>>,
    #[cfg(any(target_os = "linux", windows))]
    pub(super) frames: Arc<Vec<super::graph::FramePlanSource>>,
    #[cfg(any(target_os = "linux", windows))]
    pub(super) monitor: Option<vibeshine_module_state::interfaces::SessionMonitor>,
}

#[derive(Clone)]
struct Listener {
    callbacks: Callbacks,
    layer: Arc<SessionLayer>,
    logger: Logger,
}

impl Pairing {
    /// Subscribe a trusted session listener. It cannot veto a launch. A
    /// stalled listener does not block another listener or the media loop.
    pub fn with_session_hooks(mut self, hooks: impl SessionHooks) -> Self {
        let logger = vibeshine_module_state::diagnostic_logger("vibeshine-core.session");
        self.extensions.listeners.add(hooks, &logger);
        self
    }

    /// Register a trusted listener under host-selected, revocable permissions.
    pub fn with_mediated_session_hooks(
        mut self,
        hooks: impl SessionHooks,
        callbacks: Callbacks,
    ) -> Self {
        let logger = vibeshine_module_state::diagnostic_logger("vibeshine-core.session");
        self.extensions
            .listeners
            .start_mediated(&logger, callbacks, move |_| Ok(hooks));
        self
    }

    /// Construct a trusted listener on its owner thread. Startup, callbacks
    /// and destruction share that thread. A failed or late factory leaves
    /// the other listeners intact. The distribution supplies its scoped log.
    pub fn with_session_hook_factory<S: SessionHooks>(
        mut self,
        logger: &Logger,
        factory: impl FnOnce(ProviderContext) -> ProviderResult<S> + Send + 'static,
    ) -> Self {
        self.extensions.listeners.start(logger, factory);
        self
    }
}

fn warn(logger: &Logger, reason: &'static str) {
    let _ = logger.log_warning(
        "A session hook could not complete",
        reason,
        "The host skips this contribution or notification and continues the stream lifecycle",
    );
}

impl Listeners {
    pub(super) fn add(&mut self, hooks: impl SessionHooks, logger: &Logger) {
        self.start(logger, move |_| Ok(hooks));
    }

    fn start<S: SessionHooks>(
        &mut self,
        logger: &Logger,
        factory: impl FnOnce(ProviderContext) -> ProviderResult<S> + Send + 'static,
    ) {
        let owner = format!("builtin:session-{}", self.active.len());
        let callbacks =
            Callbacks::new(owner, &Callback::SESSION).expect("valid host callback list");
        self.start_mediated(logger, callbacks, factory);
    }

    fn start_mediated<S: SessionHooks>(
        &mut self,
        logger: &Logger,
        callbacks: Callbacks,
        factory: impl FnOnce(ProviderContext) -> ProviderResult<S> + Send + 'static,
    ) {
        let logger = worker_logger(logger);
        let listener = callbacks.clone();
        match SessionLayer::start_with_context(logger.clone(), move |context| {
            factory(context).map(|hooks| listener.session(hooks))
        }) {
            Ok(layer) => Arc::make_mut(&mut self.active).push(Listener {
                callbacks,
                layer: Arc::new(layer),
                logger,
            }),
            Err(error) => {
                let _ = logger.log_warning(
                    "Could not start a session listener",
                    match error {
                        LayerError::TimedOut(_) => "Listener startup missed the 250 ms deadline",
                        LayerError::Provider(..) => "The listener factory reported an error",
                        _ => "The session listener thread was unavailable",
                    },
                    "Streams continue without this listener's preferences and notifications",
                );
            }
        }
    }

    pub(super) fn send(&self, event: SessionEvent) {
        #[cfg(any(target_os = "linux", windows))]
        if event.phase != Phase::Preparing
            && let Some(monitor) = &self.monitor
        {
            monitor.record(event);
        }
        for listener in self.active.iter() {
            if listener.callbacks.permits(Callback::Event)
                && let Err(error) = listener.layer.notify(event)
            {
                listener.unavailable(error);
            }
        }
    }

    pub(super) fn needs_watch(&self) -> bool {
        // A client graph may read CURRENT without subscribing to events.
        #[cfg(any(target_os = "linux", windows))]
        if self.monitor.is_some() {
            return true;
        }
        #[cfg(any(target_os = "linux", windows))]
        if !self.frames.is_empty() || !self.processors.is_empty() {
            return true;
        }
        !self.active.is_empty()
    }

    pub(super) fn prepare(
        &self,
        info: StreamInfo,
        until: Instant,
    ) -> (
        StreamPlan,
        Option<vibeshine_sdk::session::ColorMatrix>,
        super::processing::Plans,
        Watch,
    ) {
        #[cfg(any(target_os = "linux", windows))]
        if let Some(monitor) = &self.monitor {
            monitor.record(SessionEvent {
                stream: info,
                phase: Phase::Preparing,
            });
        }
        let now = Instant::now();
        let deadline = now + PREPARE_BUDGET;
        let mut replies = Vec::with_capacity(self.active.len());
        for listener in self.active.iter() {
            if !listener.callbacks.permits(Callback::Prepare) {
                continue;
            }
            if deadline >= until {
                // Never spend the last part of a nearly expired launch on
                // optional preferences. Still deliver lifecycle notifications.
                warn(
                    &listener.logger,
                    "Too little PLAY time remains to request a session plan",
                );
                continue;
            }
            match listener.layer.prepare(info, deadline) {
                Ok(receipt) => replies.push((listener, receipt)),
                Err(error) => listener.unavailable(error),
            }
        }
        #[cfg(any(target_os = "linux", windows))]
        let generation = (!self.processors.is_empty()).then(|| Arc::new(AtomicBool::new(true)));
        #[cfg(target_os = "macos")]
        let (generation, color, processing) = (None, None, super::processing::Plans::default());
        let mut watch = Watch(Some(Subscription {
            generation: generation.clone(),
            info,
            listeners: self.clone(),
            phase: Phase::Preparing,
        }));
        watch.notify(Phase::Preparing);
        #[cfg(any(target_os = "linux", windows))]
        let color = self.frames.iter().find_map(|source| {
            if deadline >= until || Instant::now() >= deadline {
                warn(
                    &vibeshine_module_state::diagnostic_logger("vibeshine-core.session"),
                    "Too little PLAY time remains to request a frame plan",
                );
                return None;
            }
            source.prepare(&info, &self.subject, deadline)
        });
        #[cfg(any(target_os = "linux", windows))]
        let mut processing = super::processing::Plans::default();
        #[cfg(any(target_os = "linux", windows))]
        if let Some(generation) = generation {
            for source in self.processors.iter() {
                if deadline >= until || Instant::now() >= deadline {
                    warn(
                        &vibeshine_module_state::diagnostic_logger("vibeshine-core.session"),
                        "Too little PLAY time remains for optional endpoint processing",
                    );
                    break;
                }
                source.prepare(&mut processing, &info, &self.subject, &generation, deadline);
            }
        }
        let mut result = StreamPlan::default();
        for (listener, receive) in replies {
            match receive.wait_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(_) if !listener.callbacks.permits(Callback::Prepare) => {
                    warn(
                        &listener.logger,
                        "The listener's permission was withdrawn during preparation",
                    );
                }
                Ok(plan) => {
                    let _ = merge(&mut result, plan, &listener.logger, None);
                }
                Err(error) => listener.unavailable(error),
            }
        }
        (result, color, processing, watch)
    }
}

impl Listener {
    fn unavailable(&self, error: LayerError) {
        warn(
            &self.logger,
            match error {
                LayerError::Busy(_) => "The session listener queue is full",
                LayerError::TimedOut(_) => "The session plan missed the shared PLAY hook deadline",
                LayerError::Provider(..) => "The listener failed to confirm a session plan",
                _ => "The session listener is unavailable",
            },
        );
    }
}

/// Preserve the first correction for the aggregate reply and warn for
/// every field. Earlier valid contributions retain their own priority.
pub(super) fn merge(
    plan: &mut StreamPlan,
    next: StreamPlan,
    logger: &Logger,
    audit_id: Option<u64>,
) -> Option<Decision> {
    let mut correction = None;
    plan.merge(next, |cause| {
        let mut warning = Warning::new(
            "Ignored an invalid session preference",
            cause,
            "The host keeps the valid fields and can use another suggestion for this setting.",
        )
        .for_operation("session.prepare", FailureAction::Degrade);
        warning.audit_id = audit_id;
        let decision = Decision::explained(logger, warning);
        correction.get_or_insert(decision);
    });
    correction
}

#[derive(Default)]
pub(in crate::moonlight) struct Watch(Option<Subscription>);

struct Subscription {
    generation: Option<Arc<AtomicBool>>,
    info: StreamInfo,
    listeners: Listeners,
    phase: Phase,
}

impl Watch {
    pub(in crate::moonlight) fn session_id(&self) -> Option<u64> {
        self.0.as_ref().map(|s| s.info.session_id)
    }

    fn notify(&mut self, phase: Phase) {
        if let Some(subscription) = self.0.as_mut() {
            subscription.phase = phase;
            let event = SessionEvent {
                stream: subscription.info,
                phase,
            };
            subscription.listeners.send(event);
        }
    }

    pub(in crate::moonlight) fn activate(&mut self) {
        self.notify(Phase::Activated);
    }

    pub(in crate::moonlight) fn connected(&mut self) {
        self.notify(Phase::Connected);
    }

    // Retire generation-local processing before any notification, even
    // if an endpoint or application is still finishing on another thread.
    fn retire(&self) {
        if let Some(gate) = self.0.as_ref().and_then(|s| s.generation.as_ref()) {
            gate.store(false, Ordering::Release);
        }
    }

    pub(in crate::moonlight) fn pause(&mut self) {
        self.retire();
        self.notify(Phase::Paused);
    }

    pub(in crate::moonlight) fn reattach(&mut self) {
        // The new generation now owns the final release notification.
        self.retire();
        self.0.take();
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.retire();
        if let Some(subscription) = &self.0 {
            let aborted = subscription.phase == Phase::Preparing
                || (subscription.info.resuming && subscription.phase == Phase::Activated);
            self.notify(if aborted {
                Phase::Aborted
            } else {
                Phase::Ended
            });
        }
    }
}
