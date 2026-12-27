//! Each private broker is paired with exactly one supervised handler.
//! Ordinary calls require a live exchange. A deferred receipt identifies
//! one sealed request held by that broker.
use super::{
    Access, Activation, Backend, Grant, Provider, Routes, SessionInterfaces, display, extensions,
};
use crate::Error;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use vibeshine_sdk::{
    interfaces::{InterfaceError, Requirement, worker::CallId},
    settings::peer,
};
use vibeshine_sdk_security::{
    Access as Floor, Call, CallChain, CallSlot, Decision, Exchange, Level, Principal,
    WORKER_INTERFACE, WORKER_MAJOR,
};

/// An operator-selected, direct edge of the immutable session graph.
/// Both identities are complete, host-bound owners, never display names.
#[derive(PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delegation {
    pub origin: String,
    pub entry: Grant,
    pub provider: String,
    pub effect: Grant,
}

impl Delegation {
    fn matches(&self, origin: &Principal, provider: &Principal, entry: &Grant) -> bool {
        (origin.is_reviewed() || origin.binding().owner.starts_with("builtin:"))
            && provider.is_reviewed()
            && self.origin == origin.binding().owner
            && self.provider == provider.binding().owner
            && self.entry == *entry
    }

    pub(crate) fn validate(&self, admin: &[Grant]) -> Result<(), Error> {
        for op in [&self.entry, &self.effect] {
            Requirement::new(&op.interface, op.major, 0).validate_call(&op.operation, "")?;
            if op.interface == WORKER_INTERFACE || op.operation.starts_with(peer::PREFIX) {
                return Err(
                    "Worker channels and peer edits cannot be delegated through RPC".into(),
                );
            }
        }
        if self.origin.is_empty()
            || self.provider.is_empty()
            || self.origin == self.provider
            || display::reserved(&self.entry.interface)
            || extensions::reserved(&self.entry.interface, self.entry.major)
            || !(admin.contains(&self.effect)
                || (display::reserved(&self.effect.interface) && display::supported(&self.effect)))
        {
            return Err("Expected a specific provider method and classified Admin effect".into());
        }
        Ok(())
    }
}

/// Deferred effects always require separate local authorization.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeferredDelegation {
    pub rule: Delegation,
    pub ttl_ms: u32,
}

impl DeferredDelegation {
    pub(crate) fn validate(&self, admin: &[Grant]) -> Result<(), Error> {
        self.rule.validate(admin)?;
        let op = &self.rule.effect;
        if !(1..=60_000).contains(&self.ttl_ms) || extensions::reserved(&op.interface, op.major) {
            return Err(
                "Deferred work requires a direct effect and a lifetime of 1 to 60000 ms".into(),
            );
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallStage {
    Immediate,
    Submission,
    Execution,
}

#[derive(Clone, Debug)]
pub struct ParticipantAudit {
    pub owner: String,
    pub level: Level,
    pub revision: u64,
    pub entry: Option<Grant>,
}

/// Bounded session-local history. Never retain live authority, arguments,
/// return values, resource selectors or correlation keys in this log.
#[derive(Clone, Debug)]
pub struct CallAudit {
    pub stage: CallStage,
    pub chain: Vec<ParticipantAudit>,
    pub effect: Grant,
    pub delegated: bool,
    pub decision: Decision,
}

#[derive(Default)]
pub(super) struct Authority {
    rules: Vec<Delegation>,
    deferred: Vec<DeferredDelegation>,
    history: Mutex<VecDeque<CallAudit>>,
}

impl SessionInterfaces {
    pub fn delegate_deferred(&mut self, grant: DeferredDelegation) -> Result<(), Error> {
        grant.validate(&self.routes.admin_operations)?;
        let rules = &mut self.configuring()?.authority.deferred;
        if rules.iter().any(|existing| existing.rule == grant.rule) {
            return Err("Duplicate deferred delegation".into());
        }
        rules.push(grant);
        Ok(())
    }

    pub fn delegate_service(&mut self, rule: Delegation) -> Result<(), Error> {
        rule.validate(&self.routes.admin_operations)?;
        self.configuring()?.authority.rules.push(rule);
        Ok(())
    }

    pub fn recent_calls(&self) -> Vec<CallAudit> {
        self.routes
            .authority
            .history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    /// A dedicated media connection is its own host ingress. Its worker
    /// never gets a general Services handle. Check the exact approved channel
    /// once and retain the revocable call beside this connection only.
    pub(super) fn media_call(
        &self,
        activation: &Activation,
        channel: &str,
    ) -> Result<Call, InterfaceError> {
        if !matches!(channel, "encoder" | "observe") {
            return Err(InterfaceError::Denied);
        }
        let effect = Grant {
            interface: WORKER_INTERFACE.into(),
            major: WORKER_MAJOR,
            operation: channel.into(),
        };
        let entry = Grant {
            interface: "vibeshine.media".into(),
            ..effect.clone()
        };
        let host = Principal::configured("builtin:media", std::slice::from_ref(&entry));
        let worker = Principal::reviewed(activation.mediator());
        let mut call = CallChain::start(host).enter(&entry, worker, None)?;
        call.delegate(&activation.mediator().binding().scope, &effect)?;
        if !self
            .routes
            .authority
            .permits(call.chain(), &effect, Floor::Ordinary)
        {
            return Err(InterfaceError::Denied);
        }
        Ok(call)
    }
}

impl Authority {
    fn apply_rules(
        &self,
        call: &mut Call,
        parent: &CallChain,
        provider: &Principal,
        entry: &Grant,
    ) {
        if parent.hops().len() != 1 || !provider.is_reviewed() {
            return;
        }
        for rule in &self.rules {
            if rule.matches(parent.origin(), provider, entry) {
                // An unavailable optional effect must not disable the ordinary entry.
                let _ = call.delegate(&provider.binding().scope, &rule.effect);
            }
        }
    }

    pub(super) fn lifetime(&self, chain: &CallChain, op: &Grant) -> Option<Duration> {
        let [origin, receiver] = chain.hops() else {
            return None;
        };
        let entry = receiver.entry.as_ref()?;
        self.deferred
            .iter()
            .find(|grant| {
                grant.rule.effect == *op
                    && grant
                        .rule
                        .matches(&origin.principal, &receiver.principal, entry)
            })
            .map(|grant| Duration::from_millis(grant.ttl_ms.into()))
    }

    fn permits(&self, chain: &CallChain, op: &Grant, floor: Floor) -> bool {
        let decision = chain.check(&chain.actor().binding().scope, op, floor);
        let stage = if chain.is_deferred() {
            CallStage::Execution
        } else {
            CallStage::Immediate
        };
        self.record(chain, op, stage, decision, chain.delegated(op));
        decision == Decision::Granted && chain.active()
    }

    pub(super) fn record(
        &self,
        chain: &CallChain,
        op: &Grant,
        stage: CallStage,
        decision: Decision,
        delegated: bool,
    ) {
        let record = CallAudit {
            stage,
            chain: chain
                .hops()
                .iter()
                .map(|hop| ParticipantAudit {
                    owner: hop.principal.binding().owner.clone(),
                    level: hop.principal.level(),
                    revision: hop.principal.binding().revision,
                    entry: hop.entry.clone(),
                })
                .collect(),
            effect: op.clone(),
            delegated,
            decision,
        };
        let mut log = self.history.lock().unwrap_or_else(|e| e.into_inner());
        if log.len() >= 256 {
            log.pop_front();
        }
        log.push_back(record);
    }
}

pub(super) fn principal(
    owner: &str,
    grants: &[Grant],
    activation: Option<&Activation>,
) -> Principal {
    match activation {
        Some(a) => {
            let live = a.clone();
            Principal::reviewed_with_refresh(a.mediator(), move || live.refresh())
        }
        None => Principal::configured(owner, grants),
    }
}

impl Access<'_> {
    pub(super) fn permits_effect(
        &self,
        target: &Requirement,
        operation: &str,
        floor: Floor,
    ) -> bool {
        let chain = &self.chain;
        let op = Grant {
            interface: target.id.clone(),
            major: target.major,
            operation: operation.into(),
        };
        chain.actor().binding().owner == self.caller
            && self.routes.authority.permits(chain, &op, floor)
    }
}

impl Provider {
    /// A reply can have been synthesized by any participating layer.
    /// Preserve them all when carrying its data into another operation.
    fn reply_sources(
        &self,
        entry: &Grant,
        ordinary: &[Grant],
    ) -> Result<Vec<Principal>, InterfaceError> {
        let mut sources = Vec::new();
        for layer in self
            .layers
            .iter()
            .filter(|l| l.operations.contains(&entry.operation))
        {
            let endpoint = layer.endpoint.as_ref().ok_or(InterfaceError::Denied)?;
            sources.push(principal(
                &endpoint.owner,
                ordinary,
                endpoint.activation.as_ref(),
            ));
        }
        let activation = match &self.endpoint {
            Backend::Signed(endpoint) => endpoint.activation.as_ref(),
            Backend::Builtin(_) => None,
        };
        sources.push(principal(&self.owner, ordinary, activation));
        Ok(sources)
    }

    pub(super) fn contributed(
        &self,
        chain: &CallChain,
        entry: &Grant,
    ) -> Result<CallChain, InterfaceError> {
        self.reply_sources(entry, &[])?
            .into_iter()
            .try_fold(chain.clone(), |path, source| {
                path.contributed(entry, source)
            })
    }

    /// Only the trusted host can join a protocol action to its original
    /// caller and fixed resource. A worker cannot select either from a reply.
    pub(super) fn permits_reply(
        &self,
        routes: &Routes,
        origin: &str,
        entry: &Grant,
        effect: &Grant,
        floor: Floor,
    ) -> bool {
        let mut parent =
            CallChain::start(Principal::configured(origin, std::slice::from_ref(entry)));
        let Ok(mut sources) = self.reply_sources(entry, std::slice::from_ref(effect)) else {
            return false;
        };
        let Some(provider) = sources.pop() else {
            return false;
        };
        for layer in sources {
            let Ok(call) = parent.enter(entry, layer.clone(), None) else {
                return false;
            };
            if !routes.authority.permits(call.chain(), effect, floor) {
                return false;
            }
            let Ok(path) = parent.contributed(entry, layer) else {
                return false;
            };
            parent = path;
        }
        let Ok(mut call) = parent.enter(entry, provider.clone(), None) else {
            return false;
        };
        routes
            .authority
            .apply_rules(&mut call, &parent, &provider, entry);
        routes.authority.permits(call.chain(), effect, floor)
    }
}

/// The endpoint retains this slot, never its broker's resource handles.
/// Closing the private channel must still release a live display lease.
pub(super) struct Channel(pub(super) CallSlot<CallId>);

impl Channel {
    pub(super) fn new(owner: &str, grants: &[Grant], activation: Option<&Activation>) -> Arc<Self> {
        Arc::new(Self(CallSlot::new(principal(owner, grants, activation))))
    }

    pub(super) fn parent(&self) -> Result<CallChain, InterfaceError> {
        self.0.resolve(CallId::current())
    }

    pub(super) fn bind(
        &self,
        routes: &Routes,
        chain: &CallChain,
        entry: &Grant,
        deadline: Instant,
        provider: bool,
    ) -> Result<Exchange<'_, CallId>, InterfaceError> {
        let mut call = chain.enter(entry, self.0.principal().clone(), Some(deadline))?;
        if provider {
            routes
                .authority
                .apply_rules(&mut call, chain, self.0.principal(), entry);
        }
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| InterfaceError::Unavailable)?;
        self.0.bind(CallId::new(bytes), call)
    }
}
