//! Bind session listeners to the application's diagnostic sink.
use crate::Pairing;
use vibeshine_sdk::session::SessionHooks;

impl Pairing {
    /// Subscribe a trusted session listener. It cannot veto a launch. A
    /// stalled listener does not block another listener or the media loop.
    pub fn with_session_hooks(mut self, hooks: impl SessionHooks) -> Self {
        let logger = vibeshine_module_state::diagnostic_logger("vibeshine-core.session");
        self.extensions.registry.add_session_hooks(hooks, &logger);
        self
    }
}
