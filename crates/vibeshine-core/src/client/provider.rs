//! Only this adapter knows whether a protocol is local or isolated. The
//! verified owner and grants are bound once, before accepting any traffic.
use super::*;
use serde::{Serialize, de::DeserializeOwned};
use vibeshine::stream_layers::ServiceLayer;
#[cfg(target_os = "linux")]
use vibeshine_module_state::interfaces::SessionInterfaces;
use vibeshine_sdk::interfaces::{ReportedCall, worker::Invocation};
use vibeshine_sdk::{
    client::{self as sdk, Manifest, Operation, Protocol},
    interfaces::{InterfaceError, MAX_PAYLOAD, Method},
    settings::{Reader, Snapshot, Values},
};
use vibeshine_sdk_security::{Mediator, Operation as Grant};

// One host-owned contract for both native and worker protocol callbacks.
fn protocol_grants() -> [Grant; 12] {
    [
        Grant::method(sdk::DESCRIBE.method),
        Grant::method(sdk::VALIDATE.method),
        Grant::method(sdk::INTERPRET.method),
        Grant::method(sdk::EVENT.method),
        Grant::method(sdk::ACTION.method),
        Grant::method(sdk::SEGMENT),
        Grant::method(sdk::DISCOVERY.method),
        Grant::method(sdk::PAGE.method),
        Grant::method(sdk::MENU.method),
        Grant::method(sdk::PLAN.method),
        Grant::method(sdk::STREAM.method),
        Grant::method(sdk::ARTWORK.method),
    ]
}

pub(super) enum Source {
    Native(Box<ServiceLayer<Invocation, ReportedCall<String>>>),
    #[cfg(target_os = "linux")]
    Worker(Arc<SessionInterfaces>),
}

impl Source {
    pub(super) fn native(logger: &Logger, provider: impl Protocol) -> Result<Self, Error> {
        let callbacks = Mediator::callbacks(
            logger.owner().unwrap_or("builtin:client"),
            protocol_grants(),
        )?;
        let layer = ServiceLayer::start_with_context(logger, move |context| {
            let mut router = sdk::worker::router(provider)?;
            Ok(move |request: Invocation| {
                if request.caller != sdk::CALLER
                    || !callbacks.allows(sdk::INTERFACE, sdk::MAJOR, &request.operation)
                {
                    return Err(InterfaceError::Denied);
                }
                router.dispatch_reported(request, &context)
            })
        })?;
        Ok(Self::Native(Box::new(layer)))
    }

    fn call<I: Serialize, O: DeserializeOwned + Serialize>(
        &self,
        operation: Method<I, O>,
        input: &I,
        logger: &Logger,
    ) -> Result<Completion<O>, InterfaceError> {
        let deadline = Instant::now() + Duration::from_millis(250);
        let reply = match self {
            Self::Native(layer) => {
                if operation.interface != sdk::INTERFACE || operation.major != sdk::MAJOR {
                    return Err(InterfaceError::Denied);
                }
                let payload =
                    serde_json::to_string(input).map_err(|_| InterfaceError::InvalidPayload)?;
                if payload.len() > MAX_PAYLOAD {
                    return Err(InterfaceError::LimitExceeded);
                }
                let request = Invocation {
                    caller: sdk::CALLER.into(),
                    operation: operation.operation.into(),
                    payload,
                };
                let result = layer
                    .invoke_when_ready(request, deadline)
                    .map_err(|_| InterfaceError::Unavailable)??;
                let value = result.result.and_then(|s| {
                    serde_json::from_str(&s).map_err(|_| InterfaceError::InvalidPayload)
                });
                Completion {
                    result: value,
                    decision: result.decision,
                }
            }
            #[cfg(target_os = "linux")]
            Self::Worker(graph) => {
                let grants = [Grant::method(operation)];
                let caller = graph
                    .builtin_until("moonlight", &grants, deadline)
                    .map_err(|_| InterfaceError::Unavailable)?;
                operation.call_reported(&caller, input)?
            }
        };
        if reply.result.is_err()
            && let Some(warning) = reply.decision.explanation()
        {
            let _ = logger.record_warning(warning.clone());
        }
        Ok(Completion {
            result: reply.result?,
            decision: reply.decision,
        })
    }
}

pub(crate) struct Installed {
    pub(super) role: Role,
    pub(crate) id: String,
    pub(crate) owner: String,
    pub(crate) manifest: Manifest,
    pub(super) keys: std::collections::BTreeMap<String, String>,
    pub(crate) logger: Logger,
    reader: Option<Reader>,
    source: Source,
}

impl Installed {
    pub(super) fn permits_service(
        &self,
        grants: &[Grant],
        target: &vibeshine_sdk::interfaces::Requirement,
        operation: &str,
    ) -> bool {
        if !vibeshine_sdk_security::Caller::Configured.permits_service(
            &self.owner,
            grants,
            target,
            Some(operation),
        ) {
            return false;
        }
        match &self.source {
            Source::Native(_) => true,
            #[cfg(target_os = "linux")]
            Source::Worker(graph) => graph.permits_callback_service(
                sdk::CALLER,
                sdk::ACTION.method,
                &self.owner,
                target,
                operation,
            ),
        }
    }

    pub(crate) fn owns_actions(&self) -> bool {
        self.role == Role::Default
    }

    pub(super) fn install(
        pairing: &Pairing,
        owner: String,
        source: Source,
        role: Role,
    ) -> Result<Self, Error> {
        let logger = vibeshine_module_state::diagnostic_logger(&owner);
        let described = source.call(sdk::DESCRIBE.method, &(), &logger)?;
        described.decision.check_result(true).map_err(|reason| {
            report_violation(
                &logger,
                "client.describe",
                reason,
                "The host cannot install this client provider",
            );
            "Unconfirmed client manifest"
        })?;
        let manifest = described.result;
        super::validation::manifest(&manifest)?;
        if role == Role::System
            && let Some(menu) = &manifest.sessions
        {
            pairing.protocol.buttons.check_catalog(pairing, menu)?;
        }
        // Keep host-authorized script lists out of the worker's own
        // Settings channel. The scope is derived from its verified owner,
        // never from the manifest or a caller-provided service name.
        let id = match &source {
            Source::Native(_) => owner.clone(),
            #[cfg(target_os = "linux")]
            Source::Worker(_) => format!("client.{}", HEXLOWER.encode(&hash(&[owner.as_bytes()]))),
        };
        let keys = manifest
            .device
            .schema
            .iter()
            .flat_map(|s| &s.fields)
            .map(|f| {
                let key = if manifest.device.exports.contains(&f.key) {
                    f.key.clone()
                } else {
                    format!("plugins.{id}.{}", f.key)
                };
                (f.key.clone(), key)
            })
            .collect();
        let reader = manifest
            .settings
            .clone()
            .map(|schema| pairing.plugin_settings.register_builtin(&id, schema))
            .transpose()?;
        Ok(Self {
            id,
            role,
            owner,
            manifest,
            logger,
            reader,
            source,
            keys,
        })
    }

    pub(crate) fn call<I: Serialize, O: DeserializeOwned + Serialize>(
        &self,
        op: Operation<I, O>,
        input: &I,
    ) -> Option<O> {
        self.reported(op, input).map(|v| v.result)
    }

    pub(super) fn reported<I: Serialize, O: DeserializeOwned + Serialize>(
        &self,
        op: Operation<I, O>,
        input: &I,
    ) -> Option<Completion<O>> {
        self.reported_method(op.method, input)
    }

    pub(super) fn reported_method<I: Serialize, O: DeserializeOwned + Serialize>(
        &self,
        op: Method<I, O>,
        input: &I,
    ) -> Option<Completion<O>> {
        let name = op.operation;
        let result = self.source.call(op, input, &self.logger);
        match result {
            Ok(reply) => {
                if let Err(reason) = reply.decision.check_result(true) {
                    report_violation(
                        &self.logger,
                        name,
                        reason,
                        "The host discards this unconfirmed contribution and keeps the current access policy",
                    );
                    return None;
                }
                Some(reply)
            }
            Err(error) => {
                let _ = self.logger.log_warning(
                    "Client extension call unavailable", error.reason(),
                    "The host skips this contribution without replaying the call or widening access",
                );
                None
            }
        }
    }

    pub(crate) fn settings(&self) -> Result<Settings, vibeshine_sdk::settings::Error> {
        let Snapshot {
            revision,
            mut values,
        } = match &self.reader {
            Some(reader) => reader.snapshot()?,
            None => Snapshot {
                revision: 0,
                values: Values::new(),
            },
        };
        let binds = &self.manifest.bindings;
        let enabled = !binds
            .disable_when
            .as_ref()
            .is_some_and(|(k, off)| values.get(k).and_then(Value::as_str) == Some(off));
        let allow = |key: &Option<String>| {
            key.as_ref()
                .is_none_or(|k| values.get(k) == Some(&Value::Bool(true)))
        };
        let enable_pairing = allow(&binds.pairing);
        let enable_discovery = allow(&binds.discovery);
        let read =
            |values: &mut Values, key: &Option<String>| key.as_ref().and_then(|k| values.remove(k));
        let shortcuts = read(&mut values, &binds.shortcuts);
        let transitions = read(&mut values, &binds.transitions);
        Ok(Settings {
            revision,
            values,
            enabled,
            enable_pairing,
            enable_discovery,
            shortcuts,
            transitions,
        })
    }

    pub(super) fn validate(&self, edits: &Values) -> bool {
        let mut public = edits.clone();
        let bindings = &self.manifest.bindings;
        if let Some(value) = bindings.shortcuts.as_ref().and_then(|k| public.remove(k))
            && value.as_str().and_then(actions::commands).is_none()
        {
            return false;
        }
        if let Some(value) = bindings.transitions.as_ref().and_then(|k| public.remove(k))
            && value
                .as_str()
                .and_then(|s| serde_json::from_str(s).ok())
                .as_ref()
                .and_then(actions::state_commands)
                .is_none()
        {
            return false;
        }
        self.call(sdk::VALIDATE, &public) == Some(true)
    }
}

pub(crate) struct Settings {
    pub revision: u64,
    pub enabled: bool,
    pub enable_pairing: bool,
    pub enable_discovery: bool,
    pub values: Values,
    pub shortcuts: Option<Value>,
    pub transitions: Option<Value>,
}

impl Settings {
    pub(super) fn ordinary() -> Self {
        Self {
            revision: 0,
            enabled: false,
            enable_pairing: true,
            enable_discovery: true,
            values: Values::new(),
            shortcuts: None,
            transitions: None,
        }
    }
}

impl Pairing {
    /// Select a trusted SDK client protocol for this host. Without one, all
    /// ordinary Moonlight and operator-owned facilities remain independent.
    pub fn with_client_protocol(self, id: &str, provider: impl Protocol) -> Result<Self, Error> {
        if self.protocol.primary.is_some() {
            return Err("A client protocol is already selected".into());
        }
        self.install_native(id, provider, Role::Default)
    }

    /// Add independent routes and permission checks alongside the selected
    /// protocol. An extension cannot replace a route or a settings owner.
    pub fn with_client_extension(self, id: &str, provider: impl Protocol) -> Result<Self, Error> {
        self.install_native(id, provider, Role::Extension)
    }

    /// Install a protocol selected by explicit public wire hints. It has no
    /// authority over host-wide settings or pairing.
    pub fn with_client_dialect(self, id: &str, provider: impl Protocol) -> Result<Self, Error> {
        self.install_native(id, provider, Role::Dialect)
    }

    /// Install the distribution's trusted session menu independently from the
    /// default client protocol. Only one provider owns these bindings.
    pub fn with_session_menu(self, id: &str, provider: impl Protocol) -> Result<Self, Error> {
        self.install_native(id, provider, Role::System)
    }

    fn install_native(
        mut self,
        id: &str,
        provider: impl Protocol,
        role: Role,
    ) -> Result<Self, Error> {
        vibeshine_sdk::interfaces::Requirement::new(id, 1, 0).validate()?;
        let logger = vibeshine_module_state::diagnostic_logger(id);
        let provider =
            Installed::install(&self, id.into(), Source::native(&logger, provider)?, role)?;
        self.protocol.install(provider)?;
        Ok(self)
    }

    #[cfg(target_os = "linux")]
    pub fn with_client_extension_workers(
        self,
        path: &std::path::Path,
        host: vibeshine::NetworkHost,
    ) -> Result<Self, Error> {
        let graph = self.load_worker_graph(path, host)?;
        self.with_client_extension_interfaces(graph)
    }

    #[cfg(target_os = "linux")]
    pub fn with_client_extension_interfaces(self, graph: SessionInterfaces) -> Result<Self, Error> {
        self.install_graph(graph, Role::Extension)
    }

    #[cfg(target_os = "linux")]
    pub fn with_client_workers(
        self,
        path: &std::path::Path,
        host: vibeshine::NetworkHost,
    ) -> Result<Self, Error> {
        let graph = self.load_worker_graph(path, host)?;
        self.with_client_interfaces(graph)
    }

    /// The operator explicitly grants this graph the client protocol role.
    /// Resolve only the configured service and major. Every call checks the
    /// matching operation grant before entering the approved layer stack.
    #[cfg(target_os = "linux")]
    pub fn with_client_interfaces(self, graph: SessionInterfaces) -> Result<Self, Error> {
        if self.protocol.primary.is_some() {
            return Err("A client protocol is already selected".into());
        }
        self.install_graph(graph, Role::Default)
    }

    #[cfg(target_os = "linux")]
    pub fn with_client_dialect_workers(
        self,
        path: &std::path::Path,
        host: vibeshine::NetworkHost,
    ) -> Result<Self, Error> {
        let graph = self.load_worker_graph(path, host)?;
        self.with_client_dialect_interfaces(graph)
    }

    #[cfg(target_os = "linux")]
    pub fn with_client_dialect_interfaces(self, graph: SessionInterfaces) -> Result<Self, Error> {
        self.install_graph(graph, Role::Dialect)
    }

    #[cfg(target_os = "linux")]
    pub fn with_session_menu_workers(
        self,
        path: &std::path::Path,
        host: vibeshine::NetworkHost,
    ) -> Result<Self, Error> {
        let graph = self.load_worker_graph(path, host)?;
        self.with_session_menu_interfaces(graph)
    }

    #[cfg(target_os = "linux")]
    pub fn with_session_menu_interfaces(self, graph: SessionInterfaces) -> Result<Self, Error> {
        self.install_graph(graph, Role::System)
    }

    #[cfg(target_os = "linux")]
    fn install_graph(mut self, mut graph: SessionInterfaces, role: Role) -> Result<Self, Error> {
        let owner = graph
            .provider_owner(sdk::INTERFACE, sdk::MAJOR)
            .ok_or("No approved client protocol provider")?
            .to_owned();
        self.register_client_monitor(&mut graph)?;
        // Check the complete typed contract before the first manifest call.
        // Optional behavior has SDK defaults. Missing wire methods are an
        // incompatible provider, never an implicit downgrade.
        let grants = protocol_grants();
        {
            use vibeshine_sdk::interfaces::Services;
            let caller = graph.builtin("moonlight", &grants)?;
            let descriptor = caller.resolve(&sdk::DESCRIBE.method.requirement())?;
            if descriptor.id != sdk::INTERFACE
                || descriptor.major != sdk::MAJOR
                || grants
                    .iter()
                    .any(|g| !descriptor.operations.contains(&g.operation))
            {
                return Err("Incomplete client protocol interface".into());
            }
        }
        let graph = Arc::new(graph);
        let installed = Installed::install(&self, owner, Source::Worker(graph.clone()), role)?;
        self.protocol.install(installed)?;
        self.attach_graph(graph)?;
        Ok(self)
    }
}
