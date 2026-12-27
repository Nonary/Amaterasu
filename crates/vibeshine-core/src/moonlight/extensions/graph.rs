//! Amaterasu's operator configuration and client protocol share one graph.
use crate::Pairing;
use std::{path::Path, sync::Arc};
use vibeshine_module_state::interfaces::SessionInterfaces;
use vibeshine_sdk::session::{EVENT, PREPARE};

impl Pairing {
    /// Load the two operator-composed session hooks. The configuration path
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
        self.extensions.registry.register_monitor(graph)
    }

    pub(crate) fn attach_graph(
        &mut self,
        graph: Arc<SessionInterfaces>,
    ) -> Result<(), crate::Error> {
        #[cfg(target_os = "linux")]
        self.protocol.hooks.attach(graph.clone());
        let logger = vibeshine_module_state::diagnostic_logger("vibeshine-core.session");
        self.extensions.registry.attach_graph(graph, &logger)
    }

    fn attach_session_interfaces(mut self, graph: Result<SessionInterfaces, crate::Error>) -> Self {
        let load = graph.and_then(|mut graph| {
            let client_hooks = vibeshine_sdk::client::hooks::Stage::ALL
                .iter()
                .any(|s| graph.hook_grants(s.hook().name()).is_some());
            if !(cfg!(target_os="linux") && client_hooks)
                && graph.hook_grants(PREPARE.name()).is_none()
                && graph.hook_grants(EVENT.name()).is_none()
            {
                return Err("No recognized hooks are configured".into());
            }
            #[cfg(windows)]
            if client_hooks {
                let _ = vibeshine_module_state::diagnostic_logger("vibeshine-core.session").log_warning(
                    "Signed client request hooks are unavailable",
                    "The Windows session adapter subscribes only to preparation and events",
                    "The host skips request callbacks and continues with the configured session hooks",
                );
            }
            self.register_client_monitor(&mut graph)?;
            self.attach_graph(Arc::new(graph))
        });
        if load.is_err() {
            let _=vibeshine_module_state::diagnostic_logger("vibeshine-core.session").log_warning(
                "Could not load the Moonlight session hooks",
                "The configuration, signed packages or session hook registrations were unavailable or invalid",
                "Streams continue without this group of optional session hooks",
            );
        }
        self
    }
}
