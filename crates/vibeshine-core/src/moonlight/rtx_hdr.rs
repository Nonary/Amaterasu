//! Linux per-application SDR capture and NVIDIA enhancement for HDR PyroWave.
use super::{hdr::HdrState, library::App};
use crate::{capture::FrameColor, config::Settings};
use vibeshine_encode_pyrowave::PyroWaveProvider;
use vibeshine_sdk::{
    encoder::{ColorSpace, EncoderConfig, RtxHdrSettings, TuningValue},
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

pub(super) fn configure(encoder: &mut EncoderConfig, settings: RtxHdrSettings) {
    // Startup pictures are desktop/launcher frames. Only a fresh positive
    // foreground observation can enable enhancement inside the PQ pipeline.
    let settings = RtxHdrSettings {
        enabled: false,
        ..settings
    };
    settings
        .write_tuning(&mut encoder.tuning)
        .expect("validated RTX HDR settings");
    encoder.tuning.insert(
        PyroWaveProvider::PREPARE_RTX_HDR.into(),
        TuningValue::Bool(true),
    );
    encoder.color.space = ColorSpace::Bt2020Pq;
    encoder.color.hdr = Some(settings.mastering_metadata());
}

use std::{
    io::Read,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};
use vibeshine::stream_layers::{LayerError, Pending};
use vibeshine_sdk::encoder::{ControlResult, EncoderControl};

const FOCUS_HELPER: &str = "/usr/libexec/vibeshine/vibeshine-app-focus";
const FRESH: Duration = Duration::from_secs(2);

/// Only the original helper's read-only query is permitted. Its match is
/// scoped to the catalog identity that was selected for this PLAY exchange.
fn probe(provider: &str, identity: &str) -> Option<bool> {
    let mut child = Command::new(FOCUS_HELPER)
        .args(["--foreground", provider, identity])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_millis(1500);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let mut reply = [0; 2];
                child.stdout.take()?.read_exact(&mut reply).ok()?;
                return match &reply {
                    b"1\n" => Some(true),
                    b"0\n" => Some(false),
                    _ => None,
                };
            }
            Ok(Some(_)) => return None,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

type Reply = Pending<
    vibeshine_sdk::outcome::Completion<vibeshine_sdk::stream::ProviderResult<ControlResult>>,
>;

pub(super) struct Foreground {
    samples: Receiver<(Instant, bool)>,
    active_until: Option<Instant>,
    applied: bool,
    pending: Option<(bool, Reply)>,
    retry: Instant,
}

impl Foreground {
    pub(super) fn start(app: &App, logger: &Logger) -> Option<Self> {
        let (provider, identity) = app.foreground_identity()?;
        let (send, samples) = mpsc::sync_channel(1);
        let log = logger.clone();
        let worker = thread::Builder::new()
            .name("rtx-hdr-focus".into())
            .spawn(move || {
                let mut warned = false;
                loop {
                    let observation = probe(provider, &identity);
                    if observation.is_none() && !warned {
                        let _ = log.log_warning("RTX HDR foreground check unavailable",
                        "The Vibeshine application focus helper could not verify the selected game",
                        "Desktop brightness remains active until the game is confirmed");
                    }
                    warned = observation.is_none();
                    if send
                        .send((Instant::now(), observation == Some(true)))
                        .is_err()
                    {
                        return;
                    }
                    thread::sleep(Duration::from_millis(500));
                }
            });
        if worker.is_err() {
            let _ = logger.log_warning(
                "RTX HDR game detection unavailable",
                "The foreground observer could not start",
                "Desktop brightness remains active",
            );
            return None;
        }
        Some(Self::new(samples))
    }

    fn new(samples: Receiver<(Instant, bool)>) -> Self {
        Self {
            samples,
            active_until: None,
            applied: false,
            pending: None,
            retry: Instant::now(),
        }
    }

    fn desired(&mut self, now: Instant) -> bool {
        loop {
            match self.samples.try_recv() {
                Ok((at, active)) => self.active_until = active.then_some(at + FRESH),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.active_until = None;
                    break;
                }
            }
        }
        self.active_until.is_some_and(|until| now < until)
    }

    pub(super) fn poll(
        &mut self,
        now: Instant,
        mut settings: RtxHdrSettings,
        encoder: &vibeshine::encoder::EncoderVideo,
        logger: &Logger,
    ) {
        if let Some((target, pending)) = &mut self.pending {
            let Some(result) = pending.try_wait() else {
                return;
            };
            if matches!(result, Ok(ref reply) if matches!(&reply.result, Ok(ControlResult::Applied)))
            {
                self.applied = *target;
            } else {
                self.failed(now, logger);
            }
            self.pending = None;
        }
        let desired = self.desired(now);
        if desired == self.applied || now < self.retry {
            return;
        }
        settings.enabled = desired;
        match encoder.request_control(EncoderControl::SetRtxHdr(settings)) {
            Ok(pending) => self.pending = Some((desired, pending)),
            Err(LayerError::Busy(_)) => self.retry = now + Duration::from_millis(15),
            Err(_) => self.failed(now, logger),
        }
    }

    fn failed(&mut self, now: Instant, logger: &Logger) {
        self.retry = now + Duration::from_secs(1);
        let _ = logger.log_warning(
            "RTX HDR focus change delayed",
            "The encoder did not confirm the requested conversion",
            "The host retries the current foreground selection",
        );
    }
}

#[test]
fn only_a_fresh_game_match_can_enable_the_effect() {
    let (tx, rx) = mpsc::sync_channel(1);
    let mut focus = Foreground::new(rx);
    let now = Instant::now();
    assert!(!focus.desired(now));
    tx.send((now, true)).unwrap();
    assert!(focus.desired(now));
    assert!(!focus.desired(now + FRESH));
    tx.send((now, true)).unwrap();
    assert!(focus.desired(now));
    tx.send((now, false)).unwrap();
    assert!(!focus.desired(now));
    tx.send((now, true)).unwrap();
    drop(tx);
    assert!(!focus.desired(now));
}

/// The same state must accompany the initial picture and every paced unit.
/// Never overwrite a native PQ frame's own metadata.
pub(super) fn state(
    color: FrameColor,
    native: bool,
    settings: Option<RtxHdrSettings>,
) -> Option<HdrState> {
    if let (FrameColor::Srgb, Some(settings)) = (color, settings) {
        return Some(HdrState::enabled(settings.mastering_metadata()));
    }
    HdrState::from_frame(native, color)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use vibeshine_sdk::encoder::{Codec, FrameKind, FrameRate};

    #[test]
    fn rtx_hdr_requires_a_selected_game_and_explicit_opt_in() {
        let logger = Logger::stderr("RTX HDR fixture");
        let mut defaults = Settings::default();
        defaults.options.insert("rtx_hdr".into(), json!(true));
        defaults
            .options
            .insert("rtx_hdr_middle_gray".into(), json!(44));
        let mut app = super::super::library::desktop();
        app.limiter_overrides = json!({"rtx_hdr":true}).as_object().cloned();
        assert!(request(&app, &defaults, &logger).is_none());
        let mut app = super::super::library::catalog_records(&[json!({
            "uuid":"test-rtx", "name":"test", "cmd":"start game",
            "config-overrides":{"rtx_hdr":true,"rtx_hdr_peak_brightness":740}
        })])
        .remove(0);
        assert!(request(&app, &defaults, &logger).is_some());
        for value in [
            json!({}),
            json!({"rtx_hdr":false}),
            json!({"rtx_hdr":true,"rtx_hdr_peak_brightness":300}),
        ] {
            app.limiter_overrides = value.as_object().cloned();
            assert!(request(&app, &defaults, &logger).is_none());
        }
        app.limiter_overrides = json!({"rtx_hdr":true,"rtx_hdr_peak_brightness":740})
            .as_object()
            .cloned();
        let settings = request(&app, &defaults, &logger).unwrap();
        assert!(settings.enabled);
        assert_eq!((settings.peak_brightness, settings.middle_gray), (740, 44));
        let mut config = EncoderConfig::new(
            Codec::PyroWave,
            128,
            128,
            FrameRate {
                numerator: 60,
                denominator: 1,
            },
            40_000_000,
            FrameKind::DmaBuf,
        );
        configure(&mut config, settings);
        assert_eq!(
            config.tuning.get(PyroWaveProvider::PREPARE_RTX_HDR),
            Some(&TuningValue::Bool(true))
        );
        assert_eq!(
            RtxHdrSettings::from_tuning(&config.tuning).unwrap(),
            RtxHdrSettings {
                enabled: false,
                ..settings
            }
        );
        assert_eq!(config.color.space, ColorSpace::Bt2020Pq);
        let wire = state(FrameColor::Srgb, false, Some(settings)).unwrap();
        assert!(wire.enabled);
        assert_eq!(wire.metadata, config.color.hdr);
        assert_eq!(wire.payload()[17..19], 740u16.to_le_bytes());
        assert_eq!(
            state(FrameColor::Srgb, false, None),
            Some(HdrState::disabled())
        );
        assert_eq!(
            state(FrameColor::Bt2020Pq([0; 32]), true, Some(settings)),
            Some(HdrState::enabled_unknown())
        );
    }
}
