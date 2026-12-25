//! macOS has no application FPS limiter provider. Keep launch policy and
//! diagnostics independent of capture and encoder frame pacing.
use crate::config::Settings;
use serde_json::{Map, Value};
use vibeshine_sdk::{frame_limiter::AutomaticPolicy, logging::Logger};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Backend {}

impl Backend {
    pub(crate) fn name(self) -> &'static str {
        match self {}
    }
}

#[derive(Clone)]
pub(crate) struct Policy {
    enabled: bool,
}

impl Policy {
    pub(crate) fn read(
        settings: &Settings,
        overrides: Option<&Map<String, Value>>,
    ) -> Option<Self> {
        let value = |key| {
            overrides
                .and_then(|values| values.get(key))
                .filter(|value| !value.is_null())
                .or_else(|| settings.option(key))
        };
        (value("frame_limiter_provider").and_then(Value::as_str) != Some("none")).then(|| Self {
            enabled: value("frame_limiter_enable").and_then(Value::as_bool) == Some(true),
        })
    }

    pub(crate) fn requested(&self, context: AutomaticPolicy) -> bool {
        context.requested(self.enabled)
    }
}

pub(crate) fn warn(logger: &Logger) {
    let _ = logger.log_warning(
        "Application frame limit unavailable",
        "The macOS host has no application frame limiter provider",
        "The stream uses the negotiated frame rate without changing the application",
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame_limiter::rate;
    use serde_json::json;

    #[test]
    fn app_overrides_respect_disabled_providers_and_never_invent_a_backend() {
        let settings = Settings::default();
        let policy = |values| Policy::read(&settings, Some(&values));
        let requested = |values| policy(values).is_some_and(|p| p.requested(Default::default()));
        assert!(!requested(Map::new()));
        let mut values = Map::from_iter([("frame_limiter_enable".into(), json!(true))]);
        assert!(requested(values.clone()));
        values.insert("frame_limiter_provider".into(), json!("none"));
        assert!(!requested(values));
        assert_eq!(rate(59.94).unwrap().millihertz(), 59_940);
        assert!(rate(f64::NAN).is_none());
    }
}
