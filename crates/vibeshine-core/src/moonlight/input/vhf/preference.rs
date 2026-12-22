use super::{DUALSENSE, DUALSHOCK, SWITCH, XBOX_ONE, XBOX_SERIES};
use vibeshine_sdk::{
    client::GamepadMode,
    logging::{FailureAction, Logger, Warning},
    stream::{GamepadFamily, InputEvent},
};

/// Snapshot the operator's choice for this launch. An explicit application
/// choice, including automatic selection, takes precedence over the host.
#[derive(Clone, Copy, Default)]
pub(crate) struct Preference {
    fixed: Option<u16>,
    playstation: u16,
    ignore_motion: bool,
    ignore_touchpad: bool,
    pub(super) xbox_360: bool,
}

impl Preference {
    #[cfg(windows)]
    pub(crate) fn for_launch(
        mode: GamepadMode,
        settings: &crate::config::Settings,
        psmap: Option<&str>,
        logger: &Logger,
    ) -> Self {
        let disabled = |name| settings.option(name).and_then(|v| v.as_bool()) == Some(false);
        Self {
            ignore_motion: disabled("motion_as_ds4"),
            ignore_touchpad: disabled("touchpad_as_ds4"),
            ..Self::resolve(
                mode,
                settings.option("gamepad").and_then(|v| v.as_str()),
                psmap,
                logger,
            )
        }
    }

    pub(super) fn resolve(
        mode: GamepadMode,
        host: Option<&str>,
        psmap: Option<&str>,
        logger: &Logger,
    ) -> Self {
        let fallback = |cause, effect| {
            let _ = logger.record_warning(
                Warning::new("Windows controller preference adjusted", cause, effect)
                    .for_operation("client.gamepad", FailureAction::UseFallback),
            );
        };
        let mut selected = Self::default();
        selected.fixed = match mode {
            GamepadMode::Inherit | GamepadMode::Unsupported => match host.unwrap_or("auto") {
                "vhf_xbox" => Some(XBOX_SERIES),
                "vhf_xbox_one" | "xone" => Some(XBOX_ONE),
                "ds4" | "vhf_ds4" => Some(DUALSHOCK),
                "vhf_ds5" | "ds5" => Some(DUALSENSE),
                "vhf_switch" | "switch" => Some(SWITCH),
                "x360" => {
                    selected.xbox_360 = true;
                    Some(XBOX_SERIES)
                }
                "usbip_ds5" => {
                    fallback(
                        "This host has no Windows USB/IP DualSense provider",
                        "The host requests a VHF DualSense without USB audio haptics",
                    );
                    Some(DUALSENSE)
                }
                "auto" | "vhf" => None,
                _ => {
                    fallback(
                        "The configured model has no supported Windows controller route",
                        "The host selects a compatible VHF model for each controller",
                    );
                    None
                }
            },
            GamepadMode::Xbox360 => {
                selected.xbox_360 = true;
                Some(XBOX_SERIES)
            }
            GamepadMode::XboxOne => Some(XBOX_ONE),
            GamepadMode::DualShock4 => Some(DUALSHOCK),
            GamepadMode::DualSense => Some(DUALSENSE),
            GamepadMode::Switch => Some(SWITCH),
            GamepadMode::Auto | GamepadMode::Disabled => None,
        };
        if selected.fixed.is_none()
            && let Some(mask) = psmap
        {
            selected.playstation = mask.parse().unwrap_or_else(|_| {
                fallback(
                    "The client supplied an invalid PlayStation controller mask",
                    "The host uses controller arrival reports for model selection",
                );
                0
            });
        }
        selected
    }

    pub(super) fn preferred(self, pad: u8, event: InputEvent) -> u16 {
        if let Some(profile) = self.fixed {
            return profile;
        }
        // Old clients can send state before an arrival report. The launch
        // bitmap is also the only hint available before starting the game.
        match event {
            InputEvent::GamepadConnected {
                family: GamepadFamily::Nintendo,
                ..
            } => SWITCH,
            InputEvent::GamepadConnected { capabilities, .. } if capabilities.pcm_haptics => {
                DUALSENSE
            }
            InputEvent::GamepadConnected {
                family: GamepadFamily::PlayStation,
                ..
            } => DUALSHOCK,
            InputEvent::GamepadConnected { capabilities, .. }
                if (!self.ignore_touchpad && capabilities.touchpad)
                    || (!self.ignore_motion
                        && (capabilities.accelerometer || capabilities.gyroscope)) =>
            {
                DUALSHOCK
            }
            InputEvent::GamepadConnected {
                family: GamepadFamily::Xbox,
                ..
            } => XBOX_SERIES,
            _ if self.playstation & (1 << pad) != 0 => DUALSHOCK,
            _ => XBOX_SERIES,
        }
    }
}
