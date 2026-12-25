//! Trusted per-application and host display requests.
use serde_json::{Map, Value};

#[derive(Clone, Default, Debug)]
pub(super) struct AppDisplay {
    pub(super) output: Option<String>,
    pub(super) mode: Option<String>,
    #[cfg(target_os = "macos")]
    malformed_output: bool,
    #[cfg(windows)]
    pub(super) layout: Option<String>,
    #[cfg(windows)]
    pub(super) virtual_screen: bool,
}

impl AppDisplay {
    pub fn from_record(record: &Value, overrides: Option<&Map<String, Value>>) -> Self {
        let selected = |field: &str, option: &str| {
            text(record.get(field))
                .or_else(|| text(overrides.and_then(|values| values.get(option))))
        };
        Self {
            output: selected("display-output", "output_name").map(str::to_owned),
            mode: selected("virtual-display-mode", "virtual_display_mode").map(str::to_owned),
            #[cfg(target_os = "macos")]
            malformed_output: [
                record.get("display-output"),
                overrides.and_then(|values| values.get("output_name")),
            ]
            .into_iter()
            .flatten()
            .any(|output| !output.is_string() && !output.is_null()),
            #[cfg(windows)]
            layout: selected("virtual-display-layout", "virtual_display_layout").map(str::to_owned),
            #[cfg(windows)]
            virtual_screen: record["virtual-screen"] == true,
        }
    }
}

pub(super) fn text(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|choice| !choice.is_empty())
}

pub(super) fn enabled(mode: &str) -> bool {
    matches!(mode, "per_client" | "shared")
}

pub(super) fn virtual_marker(choice: &str) -> bool {
    choice.eq_ignore_ascii_case("sunshine:virtual_display")
        || choice.eq_ignore_ascii_case("sunshine:sudovda_virtual_display")
}

#[cfg(target_os = "macos")]
pub(super) fn display_id(name: &str) -> Option<u32> {
    name.parse()
        .ok()
        .filter(|id| *id != 0 && name.bytes().all(|c| c.is_ascii_digit()))
}

#[cfg(target_os = "macos")]
pub(super) fn needs_virtual(
    facts: &vibeshine_sdk::client::Launch,
    plan: &vibeshine_sdk::client::Plan,
) -> bool {
    facts.preferences.virtual_display
        || facts.device.prefer_virtual
        || facts.virtual_display == Some(true)
        || plan.virtual_display == Some(true)
        || plan.isolate
}

#[cfg(target_os = "macos")]
pub(super) fn macos_output(
    settings: &crate::config::Settings,
    app: Option<&AppDisplay>,
    needs_virtual: bool,
) -> Result<Option<String>, super::Failure> {
    let output = app
        .and_then(|app| app.output.as_deref())
        .or_else(|| text(settings.option("output_name")));
    // The catalog's automatic mode is not a requirement. An explicit request
    // for a managed output must never authorize the physical desktop.
    let mode = app
        .and_then(|app| app.mode.as_deref())
        .or_else(|| text(settings.options.get("virtual_display_mode")));
    if needs_virtual || mode.is_some_and(enabled) || output.is_some_and(virtual_marker) {
        return Err(super::Failure::StreamTargetUnavailable(
            "A private or virtual display was requested but the macOS host supports physical capture only",
        ));
    }
    if app.is_some_and(|app| app.malformed_output)
        || output.is_some_and(|name| display_id(name).is_none())
    {
        return Err(super::Failure::StreamTargetUnavailable(
            "The requested macOS display ID is invalid",
        ));
    }
    Ok(output.map(str::to_owned))
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn physical_selection_preserves_explicit_requests_and_refuses_virtual_capture() {
        let mut settings = crate::config::Settings::default();
        assert!(matches!(macos_output(&settings, None, false), Ok(None)));
        settings.options.insert("output_name".into(), json!("2"));
        let display = |v: Value| AppDisplay::from_record(&v, v["config-overrides"].as_object());
        for record in [
            json!({"display-output":"7"}),
            json!({"config-overrides":{"output_name":"7"}}),
        ] {
            assert_eq!(
                macos_output(&settings, Some(&display(record)), false)
                    .ok()
                    .flatten()
                    .as_deref(),
                Some("7")
            );
        }
        for record in [
            json!({"display-output":"sunshine:virtual_display"}),
            json!({"display-output":"0"}),
            json!({"display-output":"+2"}),
            json!({"display-output":"4294967296"}),
            json!({"display-output":false}),
            json!({"config-overrides":{"virtual_display_mode":"per_client"}}),
        ] {
            assert!(macos_output(&settings, Some(&display(record)), false).is_err());
        }
        assert!(macos_output(&settings, None, true).is_err());
        settings
            .options
            .insert("virtual_display_mode".into(), json!("shared"));
        assert!(macos_output(&settings, None, false).is_err());
    }
}
