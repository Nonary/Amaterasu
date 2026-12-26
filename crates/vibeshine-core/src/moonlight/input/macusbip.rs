//! Translate Amaterasu's saved settings into SDK USB profiles. The caller
//! checks the controller grant and disabled setting before selecting a model.
use vibeshine_input_devices::usbip::GamepadProfile;
use vibeshine_sdk::{client::GamepadMode, logging::Logger};

pub(crate) fn for_launch(
    app: GamepadMode,
    host: Option<&str>,
    logger: &Logger,
) -> Option<GamepadProfile> {
    use GamepadProfile as Model;
    let xbox360 = || {
        let _ = logger.log_warning(
            "Controller model substituted",
            "Xbox 360 requires XUSB and the macOS receiver uses HID",
            "The host presents an Xbox One controller",
        );
        Some(Model::XboxOne)
    };
    match app {
        GamepadMode::Inherit | GamepadMode::Unsupported => match host.unwrap_or("auto") {
            "x360" => xbox360(),
            "xone" | "vhf_xbox_one" => Some(Model::XboxOne),
            "usbip_xbox_series" | "vhf_xbox" => Some(Model::XboxSeries),
            "ds4" | "vhf_ds4" => Some(Model::DualShock4),
            "ds5" | "usbip_ds5" | "vhf_ds5" => Some(Model::DualSense),
            "switch" | "vhf_switch" => Some(Model::SwitchPro),
            "usbip_steam" | "vhf_steam" => Some(Model::Steam),
            "auto" | "vhf" => None,
            _ => {
                let _ = logger.log_warning(
                    "Controller preference ignored",
                    "The selected model has no macOS USB/IP profile",
                    "The host selects a profile for each controller",
                );
                None
            }
        },
        GamepadMode::Xbox360 => xbox360(),
        GamepadMode::XboxOne => Some(Model::XboxOne),
        GamepadMode::DualShock4 => Some(Model::DualShock4),
        GamepadMode::DualSense => Some(Model::DualSense),
        GamepadMode::Switch => Some(Model::SwitchPro),
        GamepadMode::Auto | GamepadMode::Disabled => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn usbip_launch_respects_app_override_and_inherited_model() {
        use GamepadMode as App;
        use GamepadProfile as Model;
        let logger = Logger::new(|_| Ok(()));
        for (host, expected) in [
            ("xone", Model::XboxOne),
            ("x360", Model::XboxOne),
            ("usbip_xbox_series", Model::XboxSeries),
            ("ds4", Model::DualShock4),
            ("ds5", Model::DualSense),
            ("usbip_ds5", Model::DualSense),
            ("switch", Model::SwitchPro),
            ("usbip_steam", Model::Steam),
        ] {
            assert_eq!(
                for_launch(App::Inherit, Some(host), &logger),
                Some(expected)
            );
            assert_eq!(for_launch(App::Auto, Some(host), &logger), None);
            assert_eq!(
                for_launch(App::DualShock4, Some(host), &logger),
                Some(Model::DualShock4)
            );
            assert_eq!(for_launch(App::Disabled, Some(host), &logger), None);
        }
        assert_eq!(for_launch(App::Inherit, None, &logger), None);
    }
}
