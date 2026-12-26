//! Compact per-session projection of allowed host operations. Raw device
//! preferences and protocol masks never reach the media thread.
use vibeshine_sdk::client::{DevicePolicy, operations};
use vibeshine_sdk::settings::Values;
use vibeshine_sdk::stream::InputEvent;

pub const CONTROLLER: u32 = 1 << 0;
pub const TOUCH: u32 = 1 << 1;
pub const PEN: u32 = 1 << 2;
pub const MOUSE: u32 = 1 << 3;
pub const KEYBOARD: u32 = 1 << 4;

pub const LIST: u32 = 1 << 5;
pub const VIEW: u32 = 1 << 6;
pub const LAUNCH: u32 = 1 << 7;

// Controller availability is checked separately against the signed USB/IP receiver.
#[cfg(target_os = "macos")]
pub(crate) const UNSUPPORTED_DESKTOP_INPUTS: u32 = TOUCH | PEN;
#[cfg(windows)]
pub(crate) const UNSUPPORTED_DESKTOP_INPUTS: u32 = 0;

/// Mask the operator's desktop device switches after every pairing update.
/// Controller policy also has application overrides and is resolved separately.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn disabled_desktop_inputs(settings: Option<&crate::config::Settings>) -> u32 {
    [
        ("keyboard", KEYBOARD),
        ("mouse", MOUSE),
        ("native_pen_touch", PEN | TOUCH),
    ]
    .into_iter()
    .filter(|(name, _)| {
        settings
            .and_then(|s| s.option(name))
            .and_then(|v| v.as_bool())
            != Some(true)
    })
    .fold(UNSUPPORTED_DESKTOP_INPUTS, |mask, (_, bits)| mask | bits)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Grants(pub u32);

impl Grants {
    pub fn allows(self, mask: u32) -> bool {
        self.0 & mask != 0
    }
    pub fn catalog(self) -> bool {
        self.allows(LIST)
    }
    pub fn view(self) -> bool {
        self.allows(VIEW)
    }
    pub fn input(self, event: &InputEvent) -> bool {
        match event {
            InputEvent::Key { .. } | InputEvent::Text(_) => self.allows(KEYBOARD),
            InputEvent::PointerButton { .. }
            | InputEvent::PointerMove { .. }
            | InputEvent::Scroll { .. } => self.allows(MOUSE),
            event if event.controller_slot().is_some() => self.allows(CONTROLLER),
            _ => false,
        }
    }
}

impl Grants {
    pub fn uses_input_provider(self) -> bool {
        self.view() && self.allows(CONTROLLER | MOUSE | KEYBOARD)
    }
}

pub const OPERATIONS: [(u32, &str); 8] = [
    (LIST, operations::CATALOG),
    (VIEW, operations::VIEW),
    (LAUNCH, operations::LAUNCH),
    (KEYBOARD, operations::KEYBOARD),
    (MOUSE, operations::MOUSE),
    (CONTROLLER, operations::CONTROLLER),
    (TOUCH, operations::TOUCH),
    (PEN, operations::PEN),
];

impl Grants {
    pub fn from_policy(policy: &DevicePolicy, values: &Values) -> Self {
        Self(
            OPERATIONS
                .iter()
                .filter(|(_, op)| policy.permits(op, values))
                .fold(0, |mask, (bit, _)| mask | bit),
        )
    }
}
