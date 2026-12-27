//! Outbound calls by serving workers. Publish the complete graph atomically
//! after all mandatory layers have been reserved. A worker controls neither
//! its grant set nor its caller identity.
mod deferred;
use super::{Access, Backend, Grant, Routes, SessionInterfaces, WorkerMedia, authority::Channel};
use crate::permissions::{Activation, Deployment};
use crate::{Error, PluginSettings, VerifiedModule, module::backend::Resources};
use std::sync::{Arc, OnceLock, Weak};
use vibeshine::stream_layers::{LayerError, ServiceLayer};
use vibeshine_sdk::interfaces::{
    DeferredId, Descriptor, InterfaceError, ReportedCall, Requirement, Services,
};
use vibeshine_sdk::{
    interfaces::worker::{CallId, Invocation, Router},
    lifecycle::ProviderContext,
    logging::Logger,
    stream::ProviderResult,
};

/// Extra capabilities of a specific signed provider or layer. All default off.
/// Elevated effects also require the caller chain or an exact host delegation.
#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkerAccess {
    pub grants: Vec<Grant>,
    pub private_state: bool,
}

pub(super) fn validate(grants: &[Grant]) -> Result<(), Error> {
    for grant in grants {
        Requirement::new(&grant.interface, grant.major, 0).validate_call(&grant.operation, "")?;
    }
    Ok(())
}

// The registry owns the workers. Their broker threads only hold weak links to
// this publication, even when two workers can call each other.
pub(super) type Published = Arc<OnceLock<Arc<Routes>>>;

impl Routes {
    pub(super) fn admin(&self, target: &Requirement, operation: &str) -> bool {
        self.admin_operations.iter().any(|grant| {
            grant.interface == target.id
                && grant.major == target.major
                && grant.operation == operation
        })
    }
}

impl SessionInterfaces {
    pub(crate) fn set_admin_operations(&mut self, elevated: &[Grant]) -> Result<(), Error> {
        self.configuring()?.admin_operations = elevated.to_vec();
        Ok(())
    }

    /// Check an effect requested by a provider reply against the live
    /// provider and every layer that could have supplied that reply.
    /// The host must separately authorize the resource for this owner.
    pub fn permits_callback_service<I, O>(
        &self,
        origin: &str,
        method: vibeshine_sdk::interfaces::Method<I, O>,
        owner: &str,
        target: &Requirement,
        operation: &str,
    ) -> bool {
        let Some(provider) = self
            .routes
            .providers
            .get(method.interface)
            .and_then(|versions| versions.get(&method.major))
        else {
            return false;
        };
        if !origin.starts_with("builtin:")
            || provider.owner != owner
            || provider.descriptor.minor < method.min_minor
            || !provider
                .descriptor
                .operations
                .iter()
                .any(|op| op == method.operation)
            || target.validate_call(operation, "").is_err()
            || target.id == vibeshine_sdk_security::WORKER_INTERFACE
            || super::display::reserved(&target.id)
            || operation.starts_with(vibeshine_sdk::settings::peer::PREFIX)
        {
            return false;
        }
        let floor = if self.routes.admin(target, operation) {
            super::Floor::Admin
        } else {
            super::Floor::Ordinary
        };
        provider.permits_reply(
            &self.routes,
            origin,
            &Grant::method(method),
            &Grant {
                interface: target.id.clone(),
                major: target.major,
                operation: operation.into(),
            },
            floor,
        )
    }

    pub(super) fn configuring(&mut self) -> Result<&mut Routes, Error> {
        Arc::get_mut(&mut self.routes).ok_or_else(|| "The active worker graph is pinned".into())
    }

    /// Enable nested calls only after the operator's entire graph is ready.
    /// A session using nested calls cannot change its routes after activation.
    /// Ordinary consumer dispatch activates it automatically.
    pub fn activate(&self) {
        if Arc::weak_count(&self.published) != 0 {
            self.published.get_or_init(|| self.routes.clone());
        }
    }

    pub(super) fn resources_with_access<'a>(
        &self,
        module: &VerifiedModule,
        media: &'a WorkerMedia,
        access: &WorkerAccess,
        role: String,
        plans: Vec<&'static str>,
    ) -> Result<Resources<'a>, Error> {
        validate(&access.grants)?;
        let activation = Deployment::new(role, self.account)
            .services(&access.grants)
            .display(self.routes.display.as_ref().map(|b| &b.target))
            .media(media)
            .channel("state", access.private_state && self.settings.is_some())
            .channel("settings", self.settings.is_some())
            .plans(plans, &self.routes.extensions.processing)
            .authorize(module, self.settings.as_ref().map(PluginSettings::database))?;
        let mut resources = self.resources(module, media, activation.clone())?;
        if resources.state.is_none()
            && access.private_state
            && activation.as_ref().is_none_or(|a| a.allows_worker("state"))
        {
            let db = self
                .settings
                .as_ref()
                .map(PluginSettings::database)
                .ok_or("A private state grant requires a session database")?;
            resources.state = Some(Arc::new(db.worker_store(module)));
        }
        if activation
            .as_ref()
            .is_some_and(|a| a.has_files() || a.has_peers())
            || access
                .grants
                .iter()
                .any(|g| activation.as_ref().is_none_or(|a| a.allows_service(g)))
        {
            resources.services =
                Some(self.dependencies(module.owner(), &access.grants, activation));
        }
        Ok(resources)
    }

    fn dependencies(
        &self,
        owner: &str,
        grants: &[Grant],
        activation: Option<Activation>,
    ) -> Arc<Dependencies> {
        Arc::new(Dependencies {
            channel: Channel::new(owner, grants, activation.as_ref()),
            queue: deferred::queue(),
            display: Default::default(),
            activation,
            published: Arc::downgrade(&self.published),
            caller: owner.into(),
            grants: grants.to_vec(),
        })
    }

    /// Install a trusted, thread-affine Rust provider behind the same grants,
    /// layer stack, hooks and typed methods as a signed worker. The factory
    /// executes on its own supervised thread. Capture the supplied service
    /// handle for outbound calls after activation. Use the provider context
    /// to claim resources and register releases during initialization.
    pub fn register_builtin(
        &mut self,
        owner: &str,
        interface: &str,
        major: u16,
        grants: &[Grant],
        init: impl FnOnce(&ProviderContext, Arc<dyn Services>) -> ProviderResult<Router<'static>>
        + Send
        + 'static,
    ) -> Result<(), Error> {
        crate::module::validate_id(owner)?;
        validate(grants)?;
        self.check_registration(interface, major)?;
        let settings = self.settings.as_ref().and_then(|s| s.peer_builtin(owner));
        let owner = format!("builtin:{owner}");
        let services = self.dependencies(&owner, grants, None);
        let logger = crate::diagnostic_logger(&owner);
        let layer = InterfaceLayer::start_with_context(
            &logger,
            services.channel.clone(),
            move |context| init(context, services),
        )?;
        let descriptor = layer.descriptor.clone();
        self.insert_provider(
            interface,
            major,
            owner,
            descriptor,
            Backend::Builtin(Box::new(layer)),
            settings,
        )
    }
}

/// The module-state adapter owns protocol types and validation. The base
/// service supervisor never needs a JSON or worker transport dependency.
pub(super) struct InterfaceLayer {
    descriptor: Descriptor,
    pub(super) channel: Arc<Channel>,
    calls: ServiceLayer<(Option<CallId>, Invocation), ReportedCall<String>>,
}

impl InterfaceLayer {
    fn start_with_context(
        logger: &Logger,
        channel: Arc<Channel>,
        init: impl FnOnce(&ProviderContext) -> ProviderResult<Router<'static>> + Send + 'static,
    ) -> Result<Self, LayerError> {
        let (announce, descriptor) = std::sync::mpsc::channel();
        let serving = channel.clone();
        let calls = ServiceLayer::start_with_context(logger, move |context| {
            let mut router = init(&context)?;
            router.descriptor().validate()?;
            announce.send(router.descriptor().clone())?;
            Ok(move |(id, request): (Option<CallId>, Invocation)| {
                let dispatch = || router.dispatch_reported(request, &context);
                match id {
                    Some(id) => id.run(|| {
                        // Resolve on the owner thread, after the handoff.
                        let chain = serving.parent()?;
                        if chain.is_deferred() && !chain.refresh() {
                            return Err(InterfaceError::Denied);
                        }
                        dispatch()
                    }),
                    None => dispatch(),
                }
            })
        })?;
        Ok(Self {
            channel,
            descriptor: descriptor.try_recv().map_err(|_| LayerError::Interrupted)?,
            calls,
        })
    }

    pub(super) fn invoke(
        &self,
        request: Invocation,
        id: Option<CallId>,
        deadline: std::time::Instant,
    ) -> ReportedCall<String> {
        self.calls
            .invoke((id, request), deadline)
            .map_err(|error| match error {
                LayerError::Busy(_) => InterfaceError::Busy,
                _ => InterfaceError::Unavailable,
            })?
    }
}

pub(crate) struct Dependencies {
    pub(super) channel: Arc<Channel>,
    queue: deferred::Queue,
    display: super::display::Connection,
    activation: Option<Activation>,
    published: Weak<OnceLock<Arc<Routes>>>,
    caller: String,
    grants: Vec<Grant>,
}

impl Dependencies {
    pub(crate) fn permits_file(&self, op: &Grant) -> bool {
        self.authorize_resource(op).is_some()
    }

    /// Sockets keep this exact exchange as a lease. Reusing the channel for a
    /// later call never renews a previously acquired sender.
    pub(crate) fn authorize_resource(
        &self,
        op: &Grant,
    ) -> Option<vibeshine_sdk_security::CallChain> {
        self.with_routes(|access| {
            if access.chain.refresh()
                && access.permits_effect(
                    &Requirement::new(&op.interface, op.major, 0),
                    &op.operation,
                    super::Floor::Ordinary,
                )
            {
                Ok(access.chain)
            } else {
                Err(InterfaceError::Denied)
            }
        })
        .ok()
    }

    fn routes(&self) -> Result<Arc<Routes>, InterfaceError> {
        self.published
            .upgrade()
            .and_then(|p| p.get().cloned())
            .ok_or(InterfaceError::Unavailable)
    }

    fn access<'a>(
        &'a self,
        routes: &'a Routes,
        chain: vibeshine_sdk_security::CallChain,
    ) -> Access<'a> {
        Access {
            play: None,
            chain,
            display: Some(&self.display),
            activation: self.activation.as_ref(),
            request_deadline: None,
            routes,
            caller: &self.caller,
            grants: &self.grants,
        }
    }

    fn with_routes<T>(
        &self,
        call: impl FnOnce(Access<'_>) -> Result<T, InterfaceError>,
    ) -> Result<T, InterfaceError> {
        let routes = self.routes()?;
        call(self.access(&routes, self.channel.parent()?))
    }
}

impl Services for Dependencies {
    fn defer(
        &self,
        interface: &Requirement,
        operation: &str,
        payload: &str,
    ) -> Result<DeferredId, InterfaceError> {
        self.submit(interface, operation, payload)
    }

    fn run_deferred(
        &self,
        interface: &Requirement,
        operation: &str,
        id: DeferredId,
    ) -> ReportedCall<String> {
        self.execute(interface, operation, id)
    }

    fn resolve(&self, interface: &Requirement) -> Result<Descriptor, InterfaceError> {
        self.with_routes(|access| access.resolve(interface))
    }

    fn invoke(
        &self,
        interface: &Requirement,
        operation: &str,
        payload: &str,
    ) -> Result<String, InterfaceError> {
        self.invoke_reported(interface, operation, payload)?.result
    }

    fn invoke_reported(
        &self,
        interface: &Requirement,
        operation: &str,
        payload: &str,
    ) -> ReportedCall<String> {
        self.with_routes(|access| access.invoke_reported(interface, operation, payload))
    }
}

#[cfg(test)]
#[path = "builtin_tests.rs"]
mod tests;
