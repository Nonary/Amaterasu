//! The operator assigns one display to this graph. A signed worker receives
//! only an opaque lease on its private service channel, never a selector,
//! process handle, device descriptor or authority over the rest of the desktop.
mod native;
#[cfg(test)]
mod tests;

use super::{Access, Grant, SessionInterfaces};
use crate::Error;
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
use vibeshine::stream_layers::ServiceLayer;
use vibeshine_sdk::{
    interfaces::{
        Descriptor, InterfaceError, ReportedCall, Requirement,
        display::{ID, Lease, PREPARE, RELEASE},
        worker::encode,
    },
    lifecycle::ProviderContext,
    logging::{FailureAction, Logger, Warning},
    outcome::{Completion, Decision, report_violation},
};

/// Return native display configurations for operator review. Listing does
/// not claim an output or authorize a mode change.
#[cfg(windows)]
pub fn active_targets() -> Result<impl Serialize, Error> {
    native::active()
}

pub(crate) fn reserved(id: &str) -> bool {
    id == ID
}

pub(crate) fn supported(g: &Grant) -> bool {
    g.major == PREPARE.major
        && [PREPARE.operation, RELEASE.operation].contains(&g.operation.as_str())
}

/// Only local, trusted registration can supply an alternative display adapter.
/// The entire target is included in the deployment scope before approval.
#[derive(Deserialize, Serialize)]
#[serde(untagged)]
pub(crate) enum Target {
    Native(native::Output),
    #[serde(skip_deserializing)]
    Assigned {
        provider: String,
        resource: String,
    },
}

impl Target {
    pub(crate) fn validate(&self) -> Result<(), Error> {
        match self {
            Self::Native(output) => output.validate(),
            Self::Assigned { provider, resource } => {
                crate::module::validate_id(provider)?;
                crate::module::validate_id(resource)
            }
        }
    }
}

type Prepare = dyn Fn(&ProviderContext, &dyn Fn() -> bool, &mut Decision) -> Result<(), InterfaceError>
    + Send
    + Sync;
pub(super) struct Broker {
    pub(super) target: Target,
    prepare: Arc<Prepare>,
}

impl SessionInterfaces {
    pub(crate) fn register_display(&mut self, target: Target) -> Result<(), Error> {
        let Target::Native(output) = &target else {
            return Err("expected a configured native output".into());
        };
        let output = output.clone();
        self.install_display(Broker {
            target,
            prepare: Arc::new(move |ctx, cancelled, decision| {
                output.prepare(ctx, cancelled, decision)
            }),
        })
    }

    /// Bind a trusted deployment-specific display provider to one immutable
    /// resource. Use a new resource identity whenever its assignment changes.
    /// Reserve before mutation and register restoration with defer_cleanup.
    /// The host cancels and retires the scope on disconnect or withdrawal.
    pub fn register_display_adapter(
        &mut self,
        provider: &str,
        resource: &str,
        prepare: impl Fn(
            &ProviderContext,
            &dyn Fn() -> bool,
            &mut Decision,
        ) -> Result<(), InterfaceError>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), Error> {
        self.install_display(Broker {
            target: Target::Assigned {
                provider: provider.into(),
                resource: resource.into(),
            },
            prepare: Arc::new(prepare),
        })
    }

    fn install_display(&mut self, broker: Broker) -> Result<(), Error> {
        broker.target.validate()?;
        let slot = &mut self.configuring()?.display;
        if slot.is_some() {
            return Err("a display is already assigned to this graph".into());
        }
        *slot = Some(broker);
        Ok(())
    }
}

type DisplayLayer = ServiceLayer<(), Completion<Result<(), InterfaceError>>>;

/// This belongs to the outbound broker channel, not the routes or endpoint.
/// Losing the worker retires its lease even if the host retains a stale graph.
#[derive(Default)]
pub(super) struct Connection(Mutex<Option<(Lease, vibeshine_sdk_security::Binding, DisplayLayer)>>);

impl Connection {
    /// Freeze the original lease selector before accepting a deferred release.
    /// The actual release repeats the ownership check under the slot lock.
    pub(super) fn validate_job(
        &self,
        origin: &vibeshine_sdk_security::Binding,
        operation: &str,
        payload: &str,
    ) -> Result<(), InterfaceError> {
        if operation == PREPARE.operation {
            return serde_json::from_str::<()>(payload).map_err(|_| InterfaceError::InvalidPayload);
        }
        let lease: Lease =
            serde_json::from_str(payload).map_err(|_| InterfaceError::InvalidPayload)?;
        let slot = self.0.try_lock().map_err(|_| InterfaceError::Busy)?;
        if slot
            .as_ref()
            .is_some_and(|(id, owner, _)| *id == lease && owner == origin)
        {
            Ok(())
        } else {
            Err(InterfaceError::Denied)
        }
    }
}

fn acquire(
    logger: &Logger,
    deadline: Instant,
    active: impl Fn() -> bool + Send + 'static,
    prepare: Arc<Prepare>,
) -> Result<(DisplayLayer, Completion<Result<(), InterfaceError>>), InterfaceError> {
    let layer = ServiceLayer::start_with_context(logger, move |ctx| {
        let stop = ctx.cancellation();
        let cancelled = move || !active() || stop.is_cancelled() || Instant::now() >= deadline;
        Ok(move |()| {
            Completion::run(|decision| {
                if cancelled() {
                    return Err(fail(
                        &ctx,
                        decision,
                        "The approved display operation expired",
                    ));
                }
                prepare(&ctx, &cancelled, decision)
            })
        })
    })
    .map_err(|_| InterfaceError::Unavailable)?;
    let reply = layer
        .invoke((), deadline)
        .map_err(|_| InterfaceError::Unavailable)?;
    if let Err(reason) = reply.decision.check_result(reply.result.is_ok()) {
        report_violation(
            logger,
            "display.prepare",
            reason,
            "The display lease is discarded and its resources are retired.",
        );
        return Err(InterfaceError::ProviderFailed);
    }
    Ok((layer, reply))
}

fn fail(ctx: &ProviderContext, decision: &mut Decision, reason: &str) -> InterfaceError {
    *decision = Decision::explained(
        ctx.logger(),
        Warning::new(
            "The assigned display was unavailable",
            reason,
            "This worker receives no display lease. Other approved operations remain available.",
        )
        .for_operation("display.prepare", FailureAction::FailOperation),
    );
    InterfaceError::ProviderFailed
}

impl Access<'_> {
    pub(super) fn resolve_display(
        &self,
        interface: &Requirement,
    ) -> Result<Descriptor, InterfaceError> {
        interface.validate()?;
        if interface.id != ID || interface.major != PREPARE.major || interface.min_minor != 0 {
            return Err(InterfaceError::IncompatibleVersion);
        }
        if !self.activation.is_some_and(|a| a.is_admin()) || self.display.is_none() {
            return Err(InterfaceError::Denied);
        }
        let operations: Vec<_> = [PREPARE.operation, RELEASE.operation]
            .into_iter()
            .filter(|op| self.allowed(interface, Some(op)))
            .map(str::to_string)
            .collect();
        if operations.is_empty() {
            return Err(InterfaceError::Denied);
        }
        self.routes
            .display
            .as_ref()
            .ok_or(InterfaceError::MissingProvider)?;
        Ok(Descriptor {
            id: ID.into(),
            major: PREPARE.major,
            minor: 0,
            client_crate: Some("vibeshine-sdk".into()),
            operations,
        })
    }

    pub(super) fn invoke_display(
        &self,
        interface: &Requirement,
        operation: &str,
        payload: &str,
        deadline: Instant,
    ) -> ReportedCall<String> {
        let descriptor = self.resolve_display(interface)?;
        if !descriptor.operations.iter().any(|op| op == operation) {
            return Err(InterfaceError::Denied);
        }
        let activation = self.activation.ok_or(InterfaceError::Denied)?;
        let context = &self.chain;
        let broker = self
            .routes
            .display
            .as_ref()
            .ok_or(InterfaceError::MissingProvider)?;
        let mut slot = self
            .display
            .ok_or(InterfaceError::Denied)?
            .0
            .try_lock()
            .map_err(|_| InterfaceError::Busy)?;
        if operation == RELEASE.operation {
            let lease: Lease =
                serde_json::from_str(payload).map_err(|_| InterfaceError::InvalidPayload)?;
            if slot
                .as_ref()
                .is_none_or(|(id, origin, _)| *id != lease || origin != context.origin().binding())
            {
                return Err(InterfaceError::Denied);
            }
            if !context.active() || (context.is_deferred() && !context.refresh()) {
                return Err(InterfaceError::Denied);
            }
            drop(slot.take());
            return Ok(Completion {
                result: Ok(encode(&())?),
                decision: Decision::fulfilled(),
            });
        }

        serde_json::from_str::<()>(payload).map_err(|_| InterfaceError::InvalidPayload)?;
        if slot.is_some() {
            return Err(InterfaceError::Busy);
        }
        let logger = crate::diagnostic_logger(self.caller);
        let live = activation.clone();
        let pending = context.clone();
        let (layer, reply) = acquire(
            &logger,
            deadline,
            move || {
                live.is_admin() && pending.active() && (!pending.is_deferred() || pending.refresh())
            },
            broker.prepare.clone(),
        )?;
        if !context.active() || !activation.active() || Instant::now() >= deadline {
            return Err(InterfaceError::Denied);
        }
        let result = reply.result.and_then(|()| {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let lease = Lease(NEXT.fetch_add(1, Ordering::Relaxed));
            *slot = Some((lease, context.origin().binding().clone(), layer));
            encode(&lease)
        });
        Ok(Completion {
            result,
            decision: reply.decision,
        })
    }
}
