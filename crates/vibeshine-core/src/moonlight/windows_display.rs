//! Resolve one trusted Windows output selection for a launch. An explicit
//! virtual selection is never a grant to capture the physical desktop.
use crate::config::Settings;
use serde_json::{Map, Value};
use vibeshine_display_engine::windows::virtual_display::{RemoteLayout, Selection};

#[derive(Clone, Default, Debug)]
pub(super) struct AppDisplay {
    output: Option<String>,
    mode: Option<String>,
    layout: Option<String>,
    virtual_screen: bool,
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
            layout: selected("virtual-display-layout", "virtual_display_layout").map(str::to_owned),
            virtual_screen: record["virtual-screen"] == true,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Policy {
    pub output: Option<String>,
    pub remote_output: Option<crate::capture::CaptureOutput>,
    pub virtual_route: Option<Selection>,
    pub virtual_required: bool,
    pub unsupported_driver: bool,
    pub keep_while_paused: bool,
    pub layout_change_requested: bool,
    pub allow_hdr_switch: bool,
    pub remote_layout: RemoteLayout,
}

impl crate::client::stream::Session {
    pub(super) fn device_monitor(&self, policy: &Policy) -> bool {
        !policy.unsupported_driver
            && matches!(policy.virtual_route, Some(Selection::Create))
            && self
                .plan
                .as_ref()
                .is_none_or(|plan| plan.identity == vibeshine_sdk::client::Identity::Device)
    }
}

impl Policy {
    pub(super) fn remote_desktop(mut self, output: crate::capture::CaptureOutput) -> Self {
        self.output = None;
        self.remote_output = Some(output);
        // Only the session-bound Sunshine IDD can be reconfigured. An
        // ordinary RDP monitor stays on its existing SDR capture path.
        let remote = !self.unsupported_driver
            && vibeshine_display_engine::windows::virtual_display::remote_snapshot().is_ok();
        self.virtual_route = remote.then_some(Selection::Create);
        self.virtual_required = remote;
        self.keep_while_paused = true;
        self.layout_change_requested = false;
        self.allow_hdr_switch &= remote;
        self
    }

    pub(super) fn private_monitor(mut self) -> Self {
        self.output = None;
        self.virtual_route = Some(Selection::Create);
        self.virtual_required = true;
        self.keep_while_paused = true;
        self.layout_change_requested = false;
        self
    }

    pub(super) fn with_isolation(
        mut self,
        requested: bool,
        logger: &vibeshine_sdk::logging::Logger,
    ) -> Self {
        if requested {
            match self.virtual_route {
                Some(Selection::Create) => self.virtual_route = Some(Selection::CreateIsolated),
                Some(Selection::Borrow { .. }) => {
                    let _ = logger.log_warning(
                        "Virtual display isolation skipped",
                        "The selected monitor is borrowed from the desktop",
                        "The stream uses its existing position without rearranging other screens",
                    );
                }
                _ => {}
            }
        }
        self
    }

    pub fn read(settings: &Settings, app: Option<&AppDisplay>, client: Option<bool>) -> Self {
        let number = |name: &str| {
            settings
                .option(name)
                .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
        };
        let app_output = app.and_then(|app| app.output.as_deref());
        let marker = app_output.or_else(|| text(settings.option("output_name")));
        let output = marker.filter(|choice| !virtual_marker(choice));
        let saved_mode = text(settings.option("virtual_display_mode"));
        let app_mode = app.and_then(|app| app.mode.as_deref());
        let mode = app_mode.or(saved_mode);
        let app_virtual = app.is_some_and(|app| app.virtual_screen);
        let marked_virtual = marker.is_some_and(virtual_marker);
        // A named physical output is authoritative unless the paired request
        // explicitly chooses virtual or the app itself asks for one.
        let virtual_requested = client.unwrap_or_else(|| {
            app_virtual || marked_virtual || output.is_none() && mode.is_some_and(enabled)
        });
        let virtual_required = virtual_requested
            && (client == Some(true)
                || app_virtual
                || marked_virtual
                || app_mode.is_some_and(enabled)
                || text(settings.options.get("virtual_display_mode")).is_some_and(enabled));
        let virtual_route = virtual_requested.then(|| {
            if mode == Some("shared")
                && let Some(interface) = text(settings.option("virtual_display_outputs"))
                    .filter(|value| value.starts_with(r"\\?\DISPLAY#"))
            {
                Selection::Borrow {
                    monitor_interface: interface.to_owned(),
                }
            } else {
                Selection::Create
            }
        });
        Self {
            output: output.map(str::to_owned),
            remote_output: None,
            virtual_route,
            virtual_required,
            unsupported_driver: settings.option("dd_use_sunshine_virtual_display_driver")
                == Some(&Value::Bool(false))
                || marker.is_some_and(|choice| {
                    choice.eq_ignore_ascii_case("sunshine:sudovda_virtual_display")
                }),
            keep_while_paused: settings.option("virtual_display_keep_while_paused")
                != Some(&Value::Bool(false)),
            layout_change_requested: app
                .and_then(|app| app.layout.as_deref())
                .or_else(|| text(settings.option("virtual_display_layout")))
                .is_some_and(|value| matches!(value, "exclusive" | "extended_primary")),
            allow_hdr_switch: text(settings.option("dd_hdr_option")) != Some("disabled"),
            remote_layout: RemoteLayout {
                scale: number("dd_virtual_display_scale")
                    .filter(|value| (100..=500).contains(value))
                    .map(|n| n as u32),
                quarter_turns: number("dd_virtual_display_rotation")
                    .filter(|&n| matches!(n, 0 | 90 | 180 | 270))
                    .map(|n| n as u32 / 90),
                preserve_hdr: text(settings.option("dd_hdr_option")) == Some("disabled"),
            },
        }
    }
}

pub(super) fn configured_physical_output(settings: &Settings) -> Option<&str> {
    text(settings.option("output_name")).filter(|choice| !virtual_marker(choice))
}

pub(super) fn may_prepare_hdr(settings: &Settings) -> bool {
    let policy = Policy::read(settings, None, None);
    policy.allow_hdr_switch
        && !policy.unsupported_driver
        && (matches!(policy.virtual_route, Some(Selection::Create))
            || vibeshine_display_engine::windows::virtual_display::in_remote_session() == Ok(true))
        && crate::drivers::windows::display_ready()
}

fn text(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|choice| !choice.is_empty())
}

fn enabled(mode: &str) -> bool {
    matches!(mode, "per_client" | "shared")
}

fn virtual_marker(choice: &str) -> bool {
    choice.eq_ignore_ascii_case("sunshine:virtual_display")
        || choice.eq_ignore_ascii_case("sunshine:sudovda_virtual_display")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn remote_display_layout_and_hdr_preference_are_preserved() {
        let mut settings = Settings::default();
        assert_eq!(
            Policy::read(&settings, None, None).remote_layout,
            RemoteLayout::default()
        );
        settings
            .options
            .insert("dd_virtual_display_rotation".into(), json!("270"));
        settings
            .options
            .insert("dd_virtual_display_scale".into(), json!(150));
        settings
            .options
            .insert("dd_hdr_option".into(), json!("disabled"));
        let p = Policy::read(&settings, None, None);
        assert_eq!(
            p.remote_layout,
            RemoteLayout {
                scale: Some(150),
                quarter_turns: Some(3),
                preserve_hdr: true
            }
        );
        assert!(!p.allow_hdr_switch);
    }

    #[test]
    fn isolation_is_only_applied_to_an_owned_display() {
        let mut settings = Settings::default();
        let logger = vibeshine_sdk::logging::Logger::stderr("test");
        let select = |settings: &Settings, client| {
            Policy::read(settings, None, client)
                .with_isolation(true, &logger)
                .virtual_route
        };
        assert!(matches!(
            select(&settings, Some(true)),
            Some(Selection::CreateIsolated)
        ));
        assert!(select(&settings, Some(false)).is_none());
        settings
            .options
            .insert("virtual_display_mode".into(), json!("shared"));
        settings.options.insert(
            "virtual_display_outputs".into(),
            json!(r"\\?\DISPLAY#SUN0001#TEST"),
        );
        assert!(matches!(
            select(&settings, Some(true)),
            Some(Selection::Borrow { .. })
        ));
    }

    #[test]
    fn explicit_virtual_selection_never_grants_physical_capture() {
        let mut settings = Settings::default();
        let implicit = Policy::read(&settings, None, None);
        assert!(implicit.virtual_route.is_some());
        assert!(!implicit.virtual_required);
        settings
            .options
            .insert("virtual_display_mode".into(), json!("per_client"));
        assert!(Policy::read(&settings, None, None).virtual_required);
        assert!(
            Policy::read(&settings, None, Some(false))
                .virtual_route
                .is_none()
        );
        assert!(Policy::read(&settings, None, Some(true)).virtual_required);
    }

    #[test]
    fn application_monitor_and_borrowed_output_keep_the_explicit_identity() {
        let mut settings = Settings::default();
        let app = AppDisplay::from_record(&json!({"display-output":r"\\.\DISPLAY5"}), None);
        let physical = Policy::read(&settings, Some(&app), None);
        assert_eq!(physical.output.as_deref(), Some(r"\\.\DISPLAY5"));
        assert!(physical.virtual_route.is_none());
        let interface = r"\\?\DISPLAY#SUN0001#TEST";
        settings
            .options
            .insert("virtual_display_mode".into(), json!("shared"));
        settings
            .options
            .insert("virtual_display_outputs".into(), json!(interface));
        let borrowed = Policy::read(&settings, None, None);
        assert!(
            matches!(borrowed.virtual_route, Some(Selection::Borrow { monitor_interface }) if monitor_interface == interface)
        );
        assert!(borrowed.virtual_required);
    }
}
