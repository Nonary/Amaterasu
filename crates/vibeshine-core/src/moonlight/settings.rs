//! Per-session policy from the committed host settings.
use crate::config::Settings;
use vibeshine_sdk::{logging::Logger, stream::InputEvent};

#[derive(Clone)]
pub(super) struct StreamSettings {
    pub audio: bool,
    pub controller: bool,
    pub sink: Option<String>,
    pub local_audio: bool,
    #[cfg(target_os = "macos")]
    pub macos_output: Option<String>,
}

impl StreamSettings {
    pub fn read(settings: Option<&Settings>, logger: &Logger, local_audio: bool) -> Self {
        let Some(settings) = settings else {
            let _ = logger.log_warning(
                "Stream settings unavailable",
                "The committed settings could not be read",
                "Desktop audio and controller input are disabled for this session",
            );
            return Self {
                #[cfg(target_os = "macos")]
                macos_output: None,
                audio: false,
                controller: false,
                sink: None,
                local_audio,
            };
        };
        let boolean = |name: &str| settings.option(name).and_then(|v| v.as_bool());
        let audio = boolean("stream_audio").unwrap_or(false);
        let controller = boolean("controller").unwrap_or(false);
        if !audio && boolean("stream_audio") == Some(false) {
            let _ = logger.log_warning(
                "Desktop audio disabled",
                "Audio streaming is disabled in settings",
                "The session continues without desktop audio",
            );
        }
        if boolean("stream_audio").is_none() || boolean("controller").is_none() {
            let _ = logger.log_warning(
                "Stream settings invalid",
                "An audio or controller toggle is not a boolean",
                "The affected feature is disabled for this session",
            );
        }
        let text = |name: &str| settings.option(name).and_then(|v| v.as_str());
        let sink = match (text("audio_sink"), text("virtual_sink")) {
            (Some(physical), Some(virtual_sink)) => {
                let selected = if virtual_sink.is_empty() {
                    physical
                } else {
                    virtual_sink
                };
                (!selected.is_empty()).then(|| selected.to_owned())
            }
            _ => {
                let _ = logger.log_warning(
                    "Audio sink settings invalid",
                    "A configured sink is not text",
                    "Desktop audio is disabled for this session",
                );
                return Self {
                    #[cfg(target_os = "macos")]
                    macos_output: None,
                    audio: false,
                    controller,
                    sink: None,
                    local_audio,
                };
            }
        };
        if audio && text("audio_format") != Some("opus") {
            let _ = logger.log_warning(
                "Requested audio format unavailable",
                "This stream supports Opus only",
                "The client receives Opus audio instead",
            );
        }
        Self {
            #[cfg(target_os = "macos")]
            macos_output: None,
            audio,
            controller,
            sink,
            local_audio,
        }
    }
    pub fn allows(&self, event: &InputEvent) -> bool {
        self.controller || event.controller_slot().is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn logger() -> Logger {
        Logger::stderr("settings-test")
    }
    #[test]
    fn durable_policy_and_unreadable_settings_fail_closed() {
        let mut s = Settings::default();
        let defaults = StreamSettings::read(Some(&s), &logger(), true);
        assert!(defaults.audio && defaults.controller);
        assert_eq!(defaults.sink, None);
        s.options.insert("stream_audio".into(), json!(false));
        s.options.insert("controller".into(), json!(false));
        s.options.insert("audio_sink".into(), json!("speakers"));
        s.options.insert("virtual_sink".into(), json!("virtual"));
        let saved = StreamSettings::read(Some(&s), &logger(), true);
        assert!(!saved.audio && !saved.controller);
        assert_eq!(saved.sink.as_deref(), Some("virtual"));
        s.options.insert("virtual_sink".into(), json!(""));
        assert_eq!(
            StreamSettings::read(Some(&s), &logger(), true)
                .sink
                .as_deref(),
            Some("speakers")
        );
        s.options.insert("audio_sink".into(), json!(42));
        s.options.insert("stream_audio".into(), json!(true));
        assert!(!StreamSettings::read(Some(&s), &logger(), true).audio);
        assert!(!saved.allows(&InputEvent::GamepadArrival { pad: 0 }));
        assert!(saved.allows(&InputEvent::Key {
            usage: 4,
            pressed: true
        }));
        s.options.insert("stream_audio".into(), json!("true"));
        assert!(!StreamSettings::read(Some(&s), &logger(), true).audio);
        let unavailable = StreamSettings::read(None, &logger(), true);
        assert!(!unavailable.audio && !unavailable.controller);
    }
}
