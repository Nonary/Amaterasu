//! Operator-supplied configuration for one session of signed workers.
use crate::{
    ConfiguredPackage as Package, Database, Error, PluginSettings, VerifiedModule, WorkerLaunch,
    interfaces::{
        Grant, HookConfig, SessionInterfaces, TopicConfig, WorkerAccess, WorkerAccount, WorkerMedia,
    },
};
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path};
use vibeshine_sdk::logging::Logger;
use vibeshine_sdk::plugins::{Lock, Pin, Plan, Plugin};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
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
    worker_account: Option<WorkerAccount>,
    #[serde(default)]
    lock: Option<Lock>,
    providers: Vec<Registration>,
    #[serde(default)]
    hooks: Vec<HookConfig>,
    #[serde(default)]
    topics: Vec<TopicConfig>,
    #[serde(default)]
    consumers: Vec<Consumer>,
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
    let data = crate::read_regular_file(config, 1024 * 1024)?;
    Ok(serde_json::from_slice(&data)?)
}

/// Discover the same packages as the live host without launching workers.
pub fn packages(config: &Path) -> Result<Vec<Package>, Error> {
    let session = read(config)?;
    Ok(session
        .providers
        .into_iter()
        .flat_map(|registration| {
            std::iter::once(registration.package)
                .chain(registration.layers.into_iter().map(|layer| layer.package))
        })
        .collect())
}

/// Pin the signed providers and layers, without launching a session.
pub fn release_lock(config: &Path) -> Result<Lock, Error> {
    let mut graph = Graph::default();
    let directory = config.parent().unwrap_or(Path::new("."));
    for package in packages(config)? {
        let module = package.verify(directory)?;
        graph.add(&package.id, Some(&module))?;
    }
    if graph.plugins.len() != graph.pins.len() {
        return Err("every versioned worker needs a full source commit to generate a lock".into());
    }
    graph.resolve(None)?;
    Ok(graph.pins)
}

/// Load the operator's long-lived provider graph into an existing host.
/// A live graph never runs one-shot consumer executables.
pub fn load(
    config: &Path,
    settings: PluginSettings,
    network: vibeshine::NetworkHost,
) -> Result<SessionInterfaces, Error> {
    let session = read(config)?;
    if !session.consumers.is_empty() {
        return Err("Live interface sessions cannot contain one-shot consumers".into());
    }
    let interfaces = SessionInterfaces::with_network(session.worker_account, network)?;
    compose(
        config,
        settings,
        interfaces,
        session,
        "The host will not activate this interface configuration.",
    )
    .map(|(interfaces, _)| interfaces)
}

#[derive(Default)]
struct Graph {
    ids: std::collections::BTreeSet<String>,
    plugins: BTreeMap<String, Plugin>,
    interfaces: BTreeMap<(String, u16), String>,
    pins: Lock,
}

impl Graph {
    fn add(&mut self, id: &str, module: Option<&VerifiedModule>) -> Result<(), Error> {
        let Some(module) = module else { return Ok(()) };
        let repeated = !self.ids.insert(id.into());
        if repeated && (module.plugin.is_some() || self.plugins.contains_key(id)) {
            return Err(format!("duplicate plugin identity {id}").into());
        }
        let Some(plugin) = &module.plugin else {
            return Ok(());
        };
        self.plugins.insert(id.into(), plugin.clone());
        if let Some(commit) = &plugin.commit {
            self.pins.insert(
                id.into(),
                Pin::new(&plugin.source, &plugin.version, commit, &module.digest)?,
            );
        }
        Ok(())
    }
    // A dependency can only narrow an operator grant. Legacy and Core
    // interfaces keep their existing access checks.
    fn restrict(&self, plan: &Plan, id: &str, grants: &mut Vec<Grant>) {
        grants.retain(
            |g| match self.interfaces.get(&(g.interface.clone(), g.major)) {
                Some(owner) if self.plugins.contains_key(owner) => plan.depends_on(id, owner),
                _ => true,
            },
        );
    }
    fn resolve(&self, lock: Option<&Lock>) -> Result<Plan, Error> {
        if let Some(lock) = lock
            && (lock != &self.pins || self.pins.len() != self.plugins.len())
        {
            return Err("worker releases differ from the session dependency lock".into());
        }
        Ok(Plan::resolve(&self.plugins)?)
    }
}

fn compose(
    config: &Path,
    settings: PluginSettings,
    interfaces: SessionInterfaces,
    session: Session,
    provider_outcome: &str,
) -> Result<(SessionInterfaces, Graph), Error> {
    let directory = config.parent().unwrap_or(Path::new("."));
    let db = settings.database().clone();
    let mut interfaces = interfaces.with_settings(settings);
    let logger = crate::diagnostic_logger("interface host");
    for topic in session.topics {
        interfaces.register_topic(topic)?;
    }
    for hook in session.hooks {
        interfaces.register_hook(hook)?;
    }
    // Verify the entire set first. The launches borrow these same verified
    // images so neither driver checks nor filesystem reads are repeated.
    let mut checked = Vec::new();
    for provider in session.providers {
        let module = verify(
            directory,
            &logger,
            &provider.package,
            "provider",
            provider_outcome,
        )?;
        let layers = provider
            .layers
            .iter()
            .map(|l| verify(directory, &logger, &l.package, "layer", provider_outcome))
            .collect::<Result<Vec<_>, _>>()?;
        checked.push((provider, module, layers));
    }
    let mut graph = Graph::default();
    let mut launches = Vec::new();
    for (provider, module, layers) in &mut checked {
        let provider_launch = prepare(&db, &provider.package, module.as_ref());
        let layer_launches: Vec<_> = provider
            .layers
            .iter()
            .zip(layers)
            .map(|(l, m)| prepare(&db, &l.package, m.as_ref()))
            .collect();
        let id = &provider.package.id;
        graph.add(id, provider_launch.as_ref().map(WorkerLaunch::module))?;
        if let Some(plugin) = graph.plugins.get(id) {
            if plugin.provides.len() != 1
                || !plugin.provides.contains_key(&provider.interface)
                || !plugin.yield_to.is_empty()
            {
                return Err("an interface owner must export its configured API and retain its base operations".into());
            }
            if graph
                .interfaces
                .insert((provider.interface.clone(), provider.major), id.clone())
                .is_some()
            {
                return Err(format!("duplicate interface owner for {}", provider.interface).into());
            }
        }
        for (layer, launch) in provider.layers.iter().zip(&layer_launches) {
            if provider_launch.is_none() || launch.is_none() {
                continue;
            }
            let layer_id = &layer.package.id;
            graph.add(layer_id, launch.as_ref().map(WorkerLaunch::module))?;
            if graph.plugins.contains_key(id) || graph.plugins.contains_key(layer_id) {
                let owner = graph
                    .plugins
                    .get(id)
                    .ok_or("a signed layer needs an owner that opted in to stacking")?;
                let wrapper = graph
                    .plugins
                    .get(layer_id)
                    .ok_or("a signed owner requires explicit layer claims")?;
                if !wrapper.provides.is_empty() || wrapper.claims.len() != layer.operations.len() {
                    return Err("layer claims must match its configured operation list".into());
                }
                for op in &layer.operations {
                    let key = format!("{}.{op}", provider.interface);
                    if !wrapper.claims.contains_key(&key) || !owner.claims.contains_key(&key) {
                        return Err(format!("missing signed operation claim for {key}").into());
                    }
                }
            }
        }
        launches.push((provider, provider_launch, layer_launches));
    }
    let plan = graph.resolve(session.lock.as_ref())?;
    // Keep the operator's order for legacy workers. Register API dependencies
    // before their consumers. Layers retain the explicit host-configured order.
    launches.sort_by_key(|(p, _, _)| plan.order.iter().position(|id| id == &p.package.id));
    for (provider, provider_launch, layer_launches) in launches {
        graph.restrict(&plan, &provider.package.id, &mut provider.access.grants);
        let Some(provider_launch) = provider_launch else {
            let _ = logger.log_warning(
                "Configured interface provider is unavailable",
                "The provider could not prepare its driver dependencies",
                "The host will leave this interface unregistered and continue with other providers.",
            );
            continue;
        };
        register(
            &logger,
            &provider.package,
            "provider",
            provider_outcome,
            interfaces.register_with_access(
                provider_launch,
                &provider.interface,
                provider.major,
                &provider.media,
                &provider.access,
            ),
        )?;
        for (layer, launch) in provider.layers.iter_mut().zip(layer_launches) {
            graph.restrict(&plan, &layer.package.id, &mut layer.access.grants);
            if let Some(yielded) = plan.delegated.get(&layer.package.id) {
                layer
                    .operations
                    .retain(|op| !yielded.contains_key(&format!("{}.{op}", provider.interface)));
                if layer.operations.is_empty() {
                    continue;
                }
            }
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
    Ok((interfaces, graph))
}

/// Run configured consumers in order against the same graph.
pub fn run(database: &Path, config: &Path) -> Result<(), Error> {
    let mut session = read(config)?;
    let consumers = std::mem::take(&mut session.consumers);
    let db = Database::open(database)?;
    let interfaces = SessionInterfaces::new(session.worker_account)?;
    let (interfaces, graph) = compose(
        config,
        PluginSettings::new(db.clone()),
        interfaces,
        session,
        "The interface session will stop before any consumers run.",
    )?;
    let directory = config.parent().unwrap_or(Path::new("."));
    let logger = crate::diagnostic_logger("interface host");
    for mut consumer in consumers {
        let outcome =
            "The interface session will stop and any remaining consumers will be skipped.";
        let module = verify(directory, &logger, &consumer.package, "consumer", outcome)?;
        let Some(launch) = prepare(&db, &consumer.package, module.as_ref()) else {
            continue;
        };
        if graph.plugins.contains_key(&consumer.package.id) {
            return Err("consumer cannot reuse a provider identity".into());
        }
        let mut plugins = graph.plugins.clone();
        if let Some(plugin) = &launch.module().plugin {
            if !plugin.claims.is_empty()
                || !plugin.provides.is_empty()
                || plugins
                    .insert(consumer.package.id.clone(), plugin.clone())
                    .is_some()
            {
                return Err("invalid interface consumer claims or identity".into());
            }
        }
        let plan = Plan::resolve(&plugins)?;
        graph.restrict(&plan, &consumer.package.id, &mut consumer.grants);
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn dependency_narrows_existing_grants_and_lock_rejects_drift() -> Result<(), Error> {
        let url = "https://github.com/example/pacing";
        let mut graph = Graph::default();
        graph
            .interfaces
            .insert(("timing".into(), 1), "pacing".into());
        graph.plugins.insert(
            "pacing".into(),
            serde_json::from_value(
                json!({"source":url,"version":"1.0.0","provides":{"timing":"1.0.0"}}),
            )?,
        );
        graph.plugins.insert("display".into(),serde_json::from_value(json!({"source":"https://github.com/example/display","version":"1.0.0","dependencies":{url:"^1"}}))?);
        let plan = graph.resolve(None)?;
        let grant = |i: &str| Grant {
            interface: i.into(),
            major: 1,
            operation: "time".into(),
        };
        let mut grants = vec![grant("timing"), grant("core")];
        graph.restrict(&plan, "display", &mut grants);
        assert_eq!(grants.len(), 2);
        graph.restrict(&plan, "unrelated", &mut grants);
        assert_eq!(grants.len(), 1);
        assert_eq!(grants[0].interface, "core");
        assert!(graph.resolve(Some(&Lock::new())).is_err());
        for (id, p) in &graph.plugins {
            graph.pins.insert(
                id.clone(),
                Pin::new(&p.source, &p.version, &"1".repeat(40), &"a".repeat(64))?,
            );
        }
        let locked = graph.pins.clone();
        graph.resolve(Some(&locked))?;
        graph.pins.get_mut("pacing").unwrap().sha256 = "b".repeat(64);
        assert!(graph.resolve(Some(&locked)).is_err());
        Ok(())
    }
}
