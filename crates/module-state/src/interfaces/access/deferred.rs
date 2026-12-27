//! Jobs belong to the serving worker's private broker. A background thread
//! selects when to run a receipt. All inputs and authority stay in the host.
use super::{
    Access, Backend, DeferredId, Dependencies, Grant, InterfaceError, ReportedCall, Requirement,
    Services,
};
use crate::interfaces::{CallStage, display};
use std::{
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use vibeshine_sdk_security::{Decision, DeferredQueue, DeferredState};

pub(super) type Queue = Mutex<DeferredQueue<(u16, String)>>;

pub(super) fn queue() -> Queue {
    Mutex::new(DeferredQueue::new(NonZeroUsize::new(16).unwrap()))
}

impl Dependencies {
    // Recheck the pinned graph, role and exact target at both points. An
    // endpoint with the same owner in a different role cannot use this rule.
    fn authorize_job(
        &self,
        access: &Access<'_>,
        target: &Requirement,
        op: &Grant,
    ) -> Option<Duration> {
        let routes = access.routes;
        let lifetime = routes.authority.lifetime(&access.chain, op)?;
        let entry = access.chain.hops()[1].entry.as_ref()?;
        let provider = routes.providers.get(&entry.interface)?.get(&entry.major)?;
        let Backend::Signed(endpoint) = &provider.endpoint else {
            return None;
        };
        if !Arc::ptr_eq(endpoint.channel.as_ref()?, &self.channel)
            || !access.authority().permits_service(
                &self.caller,
                &self.grants,
                target,
                Some(&op.operation),
            )
        {
            return None;
        }
        if display::reserved(&target.id) {
            routes.display.as_ref()?;
            return (target.min_minor == 0 && display::supported(op)).then_some(lifetime);
        }
        let effect = routes.providers.get(&target.id)?.get(&target.major)?;
        (routes.admin(target, &op.operation)
            && effect.descriptor.minor >= target.min_minor
            && effect.descriptor.operations.contains(&op.operation)
            && !effect.missing_layer(&op.operation)
            && !matches!(&effect.endpoint, Backend::Signed(ep) if !ep.activation.as_ref().is_some_and(super::Activation::refresh)))
            .then_some(lifetime)
    }

    pub(super) fn submit(
        &self,
        target: &Requirement,
        operation: &str,
        payload: &str,
    ) -> Result<DeferredId, InterfaceError> {
        target.validate_call(operation, payload)?;
        self.with_routes(|access| {
            let op = Grant {
                interface: target.id.clone(),
                major: target.major,
                operation: operation.into(),
            };
            let chain = &access.chain;
            let result = (|| {
                let ttl = self
                    .authorize_job(&access, target, &op)
                    .ok_or(InterfaceError::Denied)?;
                if display::reserved(&target.id) {
                    self.display
                        .validate_job(chain.origin().binding(), operation, payload)?;
                }
                let job = chain.defer(
                    &chain.actor().binding().scope,
                    &op,
                    Instant::now() + ttl,
                    (target.min_minor, payload.to_owned()),
                )?;
                let mut bytes = [0; 16];
                getrandom::fill(&mut bytes).map_err(|_| InterfaceError::Unavailable)?;
                let id = DeferredId::new(bytes);
                self.queue
                    .lock()
                    .map_err(|_| InterfaceError::Denied)?
                    .push(id, job)?;
                Ok(id)
            })();
            let decision = if result.is_ok() {
                Decision::Granted
            } else {
                Decision::Unapproved
            };
            access.routes.authority.record(
                chain,
                &op,
                CallStage::Submission,
                decision,
                result.is_ok(),
            );
            result
        })
    }

    pub(super) fn execute(
        &self,
        target: &Requirement,
        operation: &str,
        id: DeferredId,
    ) -> ReportedCall<String> {
        target.validate_call(operation, "")?;
        let routes = self.routes()?;
        if !self.channel.0.idle() {
            return Err(InterfaceError::Busy);
        }
        let job = self
            .queue
            .lock()
            .map_err(|_| InterfaceError::Denied)?
            .take(id)?;
        let source = job.source().clone();
        let effect = job.effect().clone();
        let cancelled = job.state() == DeferredState::Cancelled;
        let actor = self.channel.0.principal();
        let mut dispatched = false;
        let result = job.run(
            actor,
            &actor.binding().scope,
            |original, op| {
                target.id == op.interface
                    && target.major == op.major
                    && operation == op.operation
                    && self
                        .authorize_job(&self.access(&routes, original.clone()), target, op)
                        .is_some()
            },
            |chain, op, (minor, payload)| {
                if minor != target.min_minor {
                    return Err(InterfaceError::Denied);
                }
                dispatched = true;
                self.access(&routes, chain.clone())
                    .invoke_reported(target, &op.operation, &payload)
            },
        );
        if !dispatched {
            routes.authority.record(
                &source,
                &effect,
                CallStage::Execution,
                if cancelled {
                    Decision::Revoked
                } else {
                    Decision::Unapproved
                },
                true,
            );
        }
        result
    }
}
