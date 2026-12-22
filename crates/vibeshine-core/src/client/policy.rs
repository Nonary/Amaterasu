//! Operator policy and validation stay with the trusted host, independent
//! of the installed client protocol. Only public preferences cross the seam.
use super::actions::{ClientCommand, state_commands};
use serde::Deserialize;
use vibeshine_sdk::{client::*, logging::Logger};

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct ClientPolicy {
    #[serde(skip)]
    pub access: super::access::Grants,
    pub always_use_virtual_display: bool,
    pub display_mode: String,
    pub allow_client_commands: bool,
    #[serde(rename = "do")]
    pub connect: Vec<ClientCommand>,
    #[serde(rename = "undo")]
    pub disconnect: Vec<ClientCommand>,
}

impl ClientPolicy {
    pub fn from_saved(
        record: &serde_json::Value,
        access: super::access::Grants,
        logger: &Logger,
    ) -> Self {
        if let Ok(mut policy) = Self::deserialize(record)
            && policy.valid()
        {
            policy.access = access;
            return policy;
        }
        let _=logger.log_warning("Some device settings were skipped",
            "Optional display or transition settings are invalid",
            "The host keeps valid display preferences and access checks and skips the device's commands");
        Self {
            access,
            display_mode: record["display_mode"].as_str().unwrap_or_default().into(),
            always_use_virtual_display: record["always_use_virtual_display"] == true,
            ..Default::default()
        }
    }

    pub fn grants(&self) -> super::access::Grants {
        self.access
    }
    pub fn valid(&self) -> bool {
        self.connect.len() <= 16
            && self.disconnect.len() <= 16
            && self
                .connect
                .iter()
                .chain(&self.disconnect)
                .all(ClientCommand::valid)
    }
}

impl ClientPolicy {
    pub fn preferences(&self) -> DevicePreferences {
        DevicePreferences {
            prefer_virtual: self.always_use_virtual_display,
            display_mode: self.display_mode.clone(),
        }
    }
}
#[derive(Debug, Clone, Copy, Default)]
pub struct AppPolicy {
    pub gamepad: GamepadMode,
    pub scale_factor: Option<u32>,
    pub virtual_display: bool,
    pub allow_client_commands: bool,
    pub exclude_global_state: bool,
    pub terminate_on_pause: bool,
    pub use_app_identity: bool,
    pub per_client_app_identity: bool,
}

impl AppPolicy {
    /// An extension can offer desktop presets with no child process. Avoid
    /// turning an empty editor draft into a new launchable target.
    pub fn desktop_profile(&self, record: &serde_json::Value) -> bool {
        self.virtual_display
            || !matches!(
                self.gamepad,
                GamepadMode::Inherit | GamepadMode::Unsupported
            )
            || self.use_app_identity
            || self.terminate_on_pause
            || self.scale_factor.is_some_and(|n| n > 0)
            || record
                .get("state-cmd")
                .and_then(state_commands)
                .is_some_and(|c| !c.is_empty())
    }

    pub fn from_record(r: &serde_json::Value) -> Self {
        Self {
            gamepad: gamepad_preference(r),
            scale_factor: r["scale-factor"].as_u64().and_then(|n| n.try_into().ok()),
            virtual_display: r["virtual-display"] == true || r["virtual-screen"] == true,
            allow_client_commands: r["allow-client-commands"] != false,
            exclude_global_state: r["exclude-global-state-cmd"] == true,
            terminate_on_pause: r["terminate-on-pause"] == true,
            use_app_identity: r["use-app-identity"] == true,
            per_client_app_identity: r["per-client-app-identity"] == true,
        }
    }
}

fn gamepad_preference(record: &serde_json::Value) -> GamepadMode {
    match record.get("gamepad") {
        None | Some(serde_json::Value::Null) => GamepadMode::Inherit,
        Some(value) => match value.as_str() {
            Some("") => GamepadMode::Inherit,
            Some("disabled") => GamepadMode::Disabled,
            Some("auto") => GamepadMode::Auto,
            Some("x360") => GamepadMode::Xbox360,
            Some("xone") => GamepadMode::XboxOne,
            Some("ds4") => GamepadMode::DualShock4,
            Some("ds5") => GamepadMode::DualSense,
            Some("switch") => GamepadMode::Switch,
            _ => GamepadMode::Unsupported,
        },
    }
}

pub fn gamepad_enabled(mode: GamepadMode, host: bool, logger: &Logger) -> bool {
    match mode {
        GamepadMode::Inherit => host,
        GamepadMode::Disabled => false,
        GamepadMode::Unsupported => {
            let _ = logger.log_warning(
                "Application controller preference ignored",
                "The application's gamepad type is unknown",
                "This stream uses the host controller setting",
            );
            host
        }
        _ => true,
    }
}

impl AppPolicy {
    pub fn preferences(&self) -> AppPreferences {
        AppPreferences {
            gamepad: self.gamepad,
            scale_factor: self.scale_factor,
            virtual_display: self.virtual_display,
            use_app_identity: self.use_app_identity,
            per_client_app_identity: self.per_client_app_identity,
        }
    }
}
