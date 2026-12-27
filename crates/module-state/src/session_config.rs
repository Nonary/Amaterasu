//! Operator-supplied configuration for one session of signed workers.
mod graph;
use crate::interfaces::SessionScope;
use crate::permissions::{Deployment, Review, RootTrust};
use crate::{
    ConfiguredPackage as Package, Database, Error, PluginSettings, VerifiedModule, WorkerLaunch,
    interfaces::{
        DeferredDelegation, Delegation, Grant, HookConfig, ProcessingScope, SessionInterfaces,
        TopicConfig, WorkerAccess, WorkerAccount, WorkerMedia, display,
    },
};
pub(crate) use graph::Scope as GraphScope;
use serde::Deserialize;
use std::path::Path;
use vibeshine_sdk::logging::Logger;
use vibeshine_sdk::privileges::{Level, Operation};
use vibeshine_sdk_sandbox::files::{FileGrant, FileSet};

/// This selector belongs to the operator's deployment. A package declaration
/// alone cannot switch launchers, including on update or fallback.
#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Execution {
    #[default]
    Sandbox,
    Root,
}

impl Execution {
    fn bind(self, module: &mut VerifiedModule, trust: &RootTrust) -> Result<(), Error> {
        if self == Self::Root {
            if module
                .privilege_request()
                .is_none_or(|r| r.level != Level::Root)
                || module.tracks_updates()
            {
                return Err("native execution requires a fixed, signed v2 Root package".into());
            }
            module.native_trust = Some(trust.clone());
        }
        Ok(())
    }

    fn validate(self, package: &Package, media: &WorkerMedia) -> Result<(), Error> {
        if self == Self::Root
            && (package.updates.is_some()
                || media.encoder.is_some()
                || media.gpu.is_some()
                || !media.peers.is_empty()
                || !media.udp_peers.is_empty()
                || !media.tcp_peers.is_empty())
        {
            return Err(
                "native providers require a fixed package without sandbox media channels".into(),
            );
        }
        Ok(())
    }
}

fn session_scope<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<SessionScope>, D::Error> {
    SessionScope::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    #[serde(default, deserialize_with = "session_scope")]
    session_scope: Option<SessionScope>,
    #[serde(default)]
    execution: Execution,
    #[serde(default)]
    access: WorkerAccess,
    #[serde(default)]
    media: WorkerMedia,
    package: Package,
    interface: String,
    major: u16,
    #[serde(default)]
    layers: Vec<Layer>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Layer {
    #[serde(default, deserialize_with = "session_scope")]
    session_scope: Option<SessionScope>,
    #[serde(default)]
    execution: Execution,
    #[serde(default)]
    access: WorkerAccess,
    package: Package,
    operations: Vec<String>,
    #[serde(default)]
    media: WorkerMedia,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Consumer {
    #[serde(default)]
    media: WorkerMedia,
    package: Package,
    grants: Vec<Grant>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Session {
    #[serde(default)]
    permission_combinations: Vec<vibeshine_sdk_security::Combination>,
    #[serde(default)]
    admin_operations: Vec<Operation>,
    #[serde(default)]
    delegations: Vec<Delegation>,
    #[serde(default)]
    deferred_delegations: Vec<DeferredDelegation>,
    #[serde(default)]
    files: Vec<FileGrant>,
    #[serde(skip)]
    binding: Binding,
    worker_account: Option<WorkerAccount>,
    display: Option<display::Target>,
    #[serde(default)]
    processing: ProcessingScope,
    providers: Vec<Registration>,
    #[serde(default)]
    hooks: Vec<HookConfig>,
    #[serde(default)]
    topics: Vec<TopicConfig>,
    #[serde(default)]
    consumers: Vec<Consumer>,
}

// Each alias identifies the very same pinned file throughout a call chain.
// Sharing the table never shares approval. Each worker has its own decision.
#[derive(Clone, Default)]
struct Binding {
    graph: graph::Graph,
    combinations: Vec<vibeshine_sdk_security::Combination>,
    files: FileSet,
}

impl Session {
    fn account(&self) -> Result<WorkerAccount, Error> {
        // The native-only route does not need an unused sandbox account.
        // Its identity is internal. User input cannot select UID 0 for a
        // sandbox and the sandbox launcher revalidates independently.
        #[cfg(target_os = "linux")]
        if self.worker_account.is_none()
            && self.consumers.is_empty()
            && !self.providers.is_empty()
            && self.providers.iter().all(|p| {
                p.execution == Execution::Root
                    && p.layers.iter().all(|l| l.execution == Execution::Root)
            })
        {
            return Ok(WorkerAccount { uid: 0, gid: 0 });
        }
        WorkerAccount::select(self.worker_account)
    }
}

fn verify(
    directory: &Path,
    logger: &Logger,
    package: &Package,
    role: &str,
    outcome: &str,
) -> Result<Option<VerifiedModule>, Error> {
    let module = package.verify(directory).inspect_err(|_| {
        let _ = logger.log_warning(
            &format!("Could not load a configured {role}"),
            "The host could not read or verify its signed package",
            outcome,
        );
    })?;
    match module.with_configured_drivers(package.drivers.clone()) {
        Ok(module) => Ok(Some(module)),
        Err(error) => {
            let _ = crate::diagnostic_logger(&package.id).log_warning(
                "Could not combine the plugin driver declarations",
                &error.to_string(),
                "The host will skip the plugin.",
            );
            Ok(None)
        }
    }
}

fn prepare<'a>(
    db: &Database,
    package: &Package,
    module: Option<&'a VerifiedModule>,
) -> Option<WorkerLaunch<'a>> {
    module?
        .prepare_launch(Some(db), &crate::diagnostic_logger(&package.id))
        .ok()
        .flatten()
}

fn register(
    logger: &Logger,
    package: &Package,
    role: &str,
    outcome: &str,
    result: Result<(), Error>,
) -> Result<(), Error> {
    result.inspect_err(|error| {
        // Framing errors can carry the worker's raw response.
        let reason = match error.downcast_ref::<std::io::Error>() {
            Some(error) => format!(
                "Interface startup or registration I/O failed ({})",
                error.kind()
            ),
            None => error.to_string(),
        };
        let _ = logger.log_warning(
            &format!("Could not register {role} {}", package.id),
            &reason,
            outcome,
        );
    })
}

fn read(config: &Path) -> Result<Session, Error> {
    let mut session = parse(config)?;
    session.binding.files = FileSet::open(&session.files).inspect_err(|_| {
        let _ = crate::diagnostic_logger("interface host").log_warning(
            "Could not prepare the configured plugin files",
            "A named data file is missing, unsafe, oversized or inaccessible",
            "The host will leave this interface configuration inactive. Check its file bindings.",
        );
    })?;
    Ok(session)
}

fn parse(config: &Path) -> Result<Session, Error> {
    let data = crate::read_regular_file(config, 1024 * 1024)?;
    let mut session: Session = serde_json::from_slice(&data)?;
    crate::permissions::combinations::validate(&session.permission_combinations)?;
    session.binding.combinations = std::mem::take(&mut session.permission_combinations);
    if let Some(display) = &session.display {
        display.validate()?;
    }
    let mut peers = crate::interfaces::PeerBindings::default();
    for provider in &session.providers {
        peers.bind(&provider.media)?;
        if let Some(scope) = &provider.session_scope {
            HookConfig::validate_scope(
                scope,
                &session.hooks,
                &provider.interface,
                provider.major,
                None,
            )?;
        }
        provider
            .execution
            .validate(&provider.package, &provider.media)?;
        for layer in &provider.layers {
            peers.bind(&layer.media)?;
            if let Some(scope) = &layer.session_scope {
                HookConfig::validate_scope(
                    scope,
                    &session.hooks,
                    &provider.interface,
                    provider.major,
                    Some(&layer.operations),
                )?;
            }
            layer.execution.validate(&layer.package, &layer.media)?;
        }
    }
    for consumer in &session.consumers {
        peers.bind(&consumer.media)?;
    }
    for op in &session.admin_operations {
        vibeshine_sdk::interfaces::Requirement::new(&op.interface, op.major, 0)
            .validate_call(&op.operation, "")?;
        if op.interface == vibeshine_sdk::privileges::WORKER_INTERFACE {
            return Err("reserved worker capability in service policy".into());
        }
    }
    for rule in &session.delegations {
        rule.validate(&session.admin_operations)?;
    }
    for grant in &session.deferred_delegations {
        grant.validate(&session.admin_operations)?;
    }
    session.binding.graph = graph::Graph::build(&session, &data)?;
    Ok(session)
}

// The package cannot grade its own access. An operation marked Admin by
// this deployment is unavailable on ordinary and legacy service channels.
fn bind(
    module: &mut VerifiedModule,
    grants: &mut Vec<Grant>,
    binding: &Binding,
    elevated: &[Operation],
) {
    let root = module
        .privilege_request()
        .is_some_and(|r| r.level == Level::Root);
    module.graph = Some(binding.graph.scope(module.owner(), root));
    module.combinations.clone_from(&binding.combinations);
    if module
        .privilege_request()
        .is_some_and(|r| r.level != Level::Root)
    {
        module.files = binding.files.clone();
    }
    module.admin_operations = elevated.to_vec();
    if module.privilege_request().is_none() {
        grants.retain(|g| {
            !elevated.iter().any(|op| {
                op.interface == g.interface && op.major == g.major && op.operation == g.operation
            })
        });
    }
}

/// Verify and enqueue a graph for review without publishing a provider or
/// running a consumer. Use the same resource descriptions as the real launcher.
pub fn review(db: &Database, config: &Path) -> Result<Vec<Review>, Error> {
    let session = read(config)?;
    let account = session.account()?;
    let directory = config.parent().unwrap_or(Path::new("."));
    let mut reviews = Vec::new();
    let mut inspect = |execution: Execution,
                       package: Package,
                       role: String,
                       mut grants: Vec<Grant>,
                       media: WorkerMedia,
                       state: bool,
                       plans: Vec<&'static str>,
                       session_scope: Option<SessionScope>|
     -> Result<(), Error> {
        let mut module = package
            .verify(directory)?
            .with_configured_drivers(package.drivers)?;
        bind(
            &mut module,
            &mut grants,
            &session.binding,
            &session.admin_operations,
        );
        execution.bind(&mut module, &RootTrust::default())?;
        module.set_session_scope(session_scope)?;
        if let Some(review) = Deployment::new(role, account)
            .services(&grants)
            .display(session.display.as_ref())
            .media(&media)
            .channel("state", state)
            .channel("settings", true)
            .plans(plans, &session.processing)
            .preview(&module, db)?
        {
            reviews.push(review);
        }
        Ok(())
    };
    for provider in session.providers {
        let id = provider.interface;
        let major = provider.major;
        inspect(
            provider.execution,
            provider.package,
            format!("provider {id} v{major}"),
            provider.access.grants,
            provider.media,
            provider.access.private_state,
            HookConfig::plan_channels(&session.hooks, &id, major, None),
            provider.session_scope,
        )?;
        for layer in provider.layers {
            inspect(
                layer.execution,
                layer.package,
                format!("layer {id} v{major} {:?}", layer.operations),
                layer.access.grants,
                layer.media,
                layer.access.private_state,
                HookConfig::plan_channels(&session.hooks, &id, major, Some(&layer.operations)),
                layer.session_scope,
            )?;
        }
    }
    for consumer in session.consumers {
        inspect(
            Execution::Sandbox,
            consumer.package,
            "interface consumer".into(),
            consumer.grants,
            consumer.media,
            true,
            vec![],
            None,
        )?;
    }
    Ok(reviews)
}

/// Discover the same packages as the live host without launching workers.
pub fn packages(config: &Path) -> Result<Vec<Package>, Error> {
    let session = parse(config)?;
    Ok(session
        .providers
        .into_iter()
        .flat_map(|registration| {
            std::iter::once(registration.package)
                .chain(registration.layers.into_iter().map(|layer| layer.package))
        })
        .collect())
}

/// Load the operator's long-lived provider graph into an existing host.
/// A live graph never runs one-shot consumer executables.
pub fn load(
    config: &Path,
    settings: PluginSettings,
    network: vibeshine::NetworkHost,
) -> Result<SessionInterfaces, Error> {
    load_with_trust(config, settings, network, &RootTrust::default())
}

/// Load a graph for a host with independent, local Root launch pins.
pub fn load_with_trust(
    config: &Path,
    settings: PluginSettings,
    network: vibeshine::NetworkHost,
    trust: &RootTrust,
) -> Result<SessionInterfaces, Error> {
    let session = read(config)?;
    if !session.consumers.is_empty() {
        return Err("Live interface sessions cannot contain one-shot consumers".into());
    }
    let interfaces = SessionInterfaces::from_selected_account(session.account()?, Some(network));
    compose(
        config,
        settings,
        interfaces,
        session,
        trust,
        "The host will not activate this interface configuration.",
    )
}

fn compose(
    config: &Path,
    settings: PluginSettings,
    interfaces: SessionInterfaces,
    session: Session,
    trust: &RootTrust,
    provider_outcome: &str,
) -> Result<SessionInterfaces, Error> {
    let directory = config.parent().unwrap_or(Path::new("."));
    let db = settings.database().clone();
    let mut interfaces = interfaces.with_settings(settings);
    interfaces.set_processing_scope(session.processing)?;
    interfaces.set_admin_operations(&session.admin_operations)?;
    for rule in session.delegations {
        interfaces.delegate_service(rule)?;
    }
    for grant in session.deferred_delegations {
        interfaces.delegate_deferred(grant)?;
    }
    let logger = crate::diagnostic_logger("interface host");
    if let Some(target) = session.display {
        interfaces.register_display(target)?;
    }
    for topic in session.topics {
        interfaces.register_topic(topic)?;
    }
    for hook in session.hooks {
        interfaces.register_hook(hook)?;
    }
    for mut provider in session.providers {
        let mut module = verify(
            directory,
            &logger,
            &provider.package,
            "provider",
            provider_outcome,
        )?;
        if let Some(module) = &mut module {
            provider.execution.bind(module, trust)?;
            module.set_session_scope(provider.session_scope)?;
            bind(
                module,
                &mut provider.access.grants,
                &session.binding,
                &session.admin_operations,
            );
        }
        let mut layers = Vec::with_capacity(provider.layers.len());
        for layer in &mut provider.layers {
            let mut module = verify(
                directory,
                &logger,
                &layer.package,
                "layer",
                provider_outcome,
            )?;
            if let Some(module) = &mut module {
                layer.execution.bind(module, trust)?;
                module.set_session_scope(layer.session_scope.take())?;
                bind(
                    module,
                    &mut layer.access.grants,
                    &session.binding,
                    &session.admin_operations,
                );
            }
            layers.push(module);
        }
        let provider_launch = prepare(&db, &provider.package, module.as_ref());
        let layer_launches: Vec<_> = provider
            .layers
            .iter()
            .zip(&layers)
            .map(|(layer, module)| prepare(&db, &layer.package, module.as_ref()))
            .collect();
        let Some(provider_launch) = provider_launch else {
            let _ = logger.log_warning(
                "Configured interface provider is unavailable",
                "The provider could not prepare its driver dependencies",
                "The host will leave this interface unregistered and continue with other providers.",
            );
            continue;
        };
        let result = interfaces.register_with_access(
            provider_launch,
            &provider.interface,
            provider.major,
            &provider.media,
            &provider.access,
        );
        if result.as_ref().is_err_and(crate::permissions::blocked) {
            // The rejected worker has no registered endpoint. Unrelated
            // signed providers can still start and keep their own grants.
            continue;
        }
        register(
            &logger,
            &provider.package,
            "provider",
            provider_outcome,
            result,
        )?;
        for (layer, launch) in provider.layers.into_iter().zip(layer_launches) {
            let result = match launch {
                Some(launch) => interfaces.register_layer_with_access(
                    launch,
                    &provider.interface,
                    provider.major,
                    &layer.operations,
                    &layer.media,
                    &layer.access,
                ),
                None => interfaces.mark_layer_unavailable(
                    &provider.interface,
                    provider.major,
                    &layer.operations,
                ),
            };
            register(&logger, &layer.package, "layer", provider_outcome, result)?;
        }
    }
    Ok(interfaces)
}

/// Run configured consumers in order against the same graph.
pub fn run(database: &Path, config: &Path) -> Result<(), Error> {
    run_with_trust(database, config, &RootTrust::default())
}

/// Run a CLI graph using pins from the operator's process arguments.
pub fn run_with_trust(database: &Path, config: &Path, trust: &RootTrust) -> Result<(), Error> {
    let mut session = read(config)?;
    let interfaces = SessionInterfaces::from_selected_account(session.account()?, None);
    let consumers = std::mem::take(&mut session.consumers);
    let binding = session.binding.clone();
    let elevated = session.admin_operations.clone();
    let db = Database::open(database)?;
    let interfaces = compose(
        config,
        PluginSettings::new(db.clone()),
        interfaces,
        session,
        trust,
        "The interface session will stop before any consumers run.",
    )?;
    let directory = config.parent().unwrap_or(Path::new("."));
    let logger = crate::diagnostic_logger("interface host");
    for mut consumer in consumers {
        let outcome =
            "The interface session will stop and any remaining consumers will be skipped.";
        let mut module = verify(directory, &logger, &consumer.package, "consumer", outcome)?;
        if let Some(module) = &mut module {
            bind(module, &mut consumer.grants, &binding, &elevated);
        }
        let Some(launch) = prepare(&db, &consumer.package, module.as_ref()) else {
            continue;
        };
        interfaces
            .run_consumer_with_media(&db, launch, &consumer.grants, &consumer.media)
            .inspect_err(|error| {
                let reason = match error.downcast_ref::<std::io::Error>() {
                    Some(error) => format!("The consumer channel failed ({})", error.kind()),
                    None => error.to_string(),
                };
                let _ = logger.log_warning(
                    &format!("Could not complete consumer {}", consumer.package.id),
                    &reason,
                    outcome,
                );
            })?;
    }
    Ok(())
}
