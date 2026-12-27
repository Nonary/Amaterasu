//! Validate application opt-in before a negotiated HDR session can select enhancement.
use super::library::App;
use crate::config::Settings;
use vibeshine_sdk::{
    encoder::{RtxHdrSettings, TuningValue},
    logging::Logger,
};

const FIELDS: [&str; 5] = [
    "rtx_hdr_peak_brightness",
    "rtx_hdr_sdr_brightness",
    "rtx_hdr_middle_gray",
    "rtx_hdr_contrast",
    "rtx_hdr_saturation",
];

pub(super) fn application_option(key: &str) -> bool {
    key == "rtx_hdr" || FIELDS.contains(&key)
}

/// Only an explicit opt-in on the selected application can authorize the effect.
/// Pin its validated values for this launch, including encoder qualification.
pub(super) fn request(app: &App, defaults: &Settings, logger: &Logger) -> Option<RtxHdrSettings> {
    let options = app.limiter_overrides.as_ref()?;
    if !app.has_command() || options.get("rtx_hdr")?.as_bool() != Some(true) {
        return None;
    }
    let parse = || {
        let mut tuning = std::collections::BTreeMap::new();
        tuning.insert("rtx_hdr_active".into(), TuningValue::Bool(true));
        for key in FIELDS {
            let value = options
                .get(key)
                .or_else(|| defaults.option(key))?
                .as_number()?;
            tuning.insert(
                key.to_owned(),
                TuningValue::Integer(crate::config::integer_tuning(value)?),
            );
        }
        RtxHdrSettings::from_tuning(&tuning).ok()
    };
    let settings = parse();
    if settings.is_none() {
        let _ = logger.log_warning(
            "RTX HDR settings unavailable",
            "The application's HDR calibration is invalid",
            "The host keeps its ordinary display and capture color policy",
        );
    }
    settings
}
