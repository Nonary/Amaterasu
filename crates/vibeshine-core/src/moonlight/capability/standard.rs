//! Standard codec discovery. Capability probes use the configured
//! encoder and actual adapter when available. The PLAY exchange still has to
//! produce a compatible coded picture from the selected capture source.
#[cfg(windows)]
use super::super::negotiation::{
    AV1_10_420, AV1_10_444, AV1_420, AV1_444, HEVC_10_420, HEVC_10_444, HEVC_420, HEVC_444,
};
#[cfg(windows)]
use crate::capture::CaptureOutput;
use crate::{
    Pairing,
    config::Settings,
    encoder::{EncoderModule, register_builtin},
};
use std::{
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use vibeshine::encoder::EncoderRegistry;
#[cfg(windows)]
use vibeshine_sdk::encoder::{Chroma, ColorSpace, NativeFormat, PixelFormat};
use vibeshine_sdk::{
    encoder::{BitDepth, Codec, EncoderConfig, FrameKind, FrameRate},
    logging::Logger,
};

const RETRY: Duration = Duration::from_secs(30);
const REFRESH: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub(in crate::moonlight) struct Offer {
    pub standard: u32,
    pub hdr: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Key {
    revision: u64,
    #[cfg(windows)]
    output: Option<CaptureOutput>,
    #[cfg(windows)]
    hdr: bool,
}

#[derive(Default)]
struct State {
    key: Option<Key>,
    offer: Offer,
    completed: Option<Instant>,
    running: bool,
    unavailable: bool,
}

#[derive(Default)]
pub(in crate::moonlight) struct Standard(Arc<Mutex<State>>);

impl Standard {
    // The console serves discovery before the remote process even exists.
    // Qualify codecs on this desktop before its first RTSP DESCRIBE.
    #[cfg(windows)]
    pub fn warm_desktop(&self, pairing: &Pairing, logger: &Logger) {
        self.profiles(pairing, true, logger);
        let until = Instant::now() + Duration::from_secs(4);
        while self.0.lock().unwrap_or_else(|e| e.into_inner()).running {
            if Instant::now() >= until {
                let _ = logger.log_warning(
                    "Desktop encoder discovery is still running",
                    "The worker reached its initial codec qualification deadline",
                    "Only profiles verified so far are available for this connection",
                );
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }

    pub fn profiles(&self, pairing: &Pairing, allow_probe: bool, logger: &Logger) -> Offer {
        let Ok(settings) = pairing.config.snapshot() else {
            let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
            if !std::mem::replace(&mut state.unavailable, true) {
                let _ = logger.log_warning(
                    "Video codec discovery could not read settings",
                    "The committed encoder settings were unavailable",
                    "Optional codecs are omitted until the host can verify the current configuration",
                );
            }
            return Offer::default();
        };
        if !allow_probe {
            let state = self.0.lock().unwrap_or_else(|error| error.into_inner());
            return state
                .key
                .as_ref()
                .filter(|key| key.revision == settings.revision)
                .map_or_else(Offer::default, |_| state.offer);
        }
        let settings_revision = settings.revision;
        let settings = settings.value;
        if allowed_depth(&settings, "hevc_mode").is_none()
            && (!cfg!(windows) || allowed_depth(&settings, "av1_mode").is_none())
        {
            return Offer::default();
        }
        #[cfg(windows)]
        let output_name = super::super::windows_display::configured_physical_output(&settings);
        #[cfg(windows)]
        let output = CaptureOutput::select(output_name, logger).ok();
        #[cfg(windows)]
        let live_hdr = output
            .as_ref()
            .is_some_and(|output| output.hdr_state().is_ok_and(|state| state.is_some()));
        let key = Key {
            revision: settings_revision,
            #[cfg(windows)]
            output,
            #[cfg(windows)]
            hdr: live_hdr,
        };
        let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        state.unavailable = false;
        let same = state.key.as_ref() == Some(&key);
        let current = if same { state.offer } else { Offer::default() };
        let ttl = if current.standard == 0 {
            RETRY
        } else {
            REFRESH
        };
        if state.running || same && state.completed.is_some_and(|at| at.elapsed() < ttl) {
            return current;
        }
        state.key = Some(key.clone());
        state.offer = current;
        state.running = true;
        let shared = Arc::clone(&self.0);
        let worker_log = logger.clone();
        let spawn = thread::Builder::new()
            .name("standard-codec-offer".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let update = |partial: Offer| {
                        let mut state = shared.lock().unwrap_or_else(|error| error.into_inner());
                        if state.key.as_ref() == Some(&key) {
                            state.offer.standard = partial.standard | current.standard;
                            state.offer.hdr = partial.hdr | current.hdr;
                        }
                    };
                    probe(&settings, &key, &worker_log, update)
                }));
                if result.is_err() {
                    let _ = worker_log.log_warning(
                        "Video codec discovery stopped unexpectedly",
                        "The encoder probe worker did not return a result",
                        "The host keeps the last verified offer and can retry qualification",
                    );
                }
                let mut state = shared.lock().unwrap_or_else(|error| error.into_inner());
                if state.key.as_ref() == Some(&key) {
                    if let Ok(offer) = result {
                        state.offer = offer;
                    }
                    state.completed = Some(Instant::now());
                }
                state.running = false;
            });
        if spawn.is_err() {
            state.running = false;
            state.completed = Some(Instant::now());
            let _ = logger.log_warning(
                "Video codec discovery could not start",
                "The host could not create a probe thread",
                "The host uses the last verified offer until a probe can run",
            );
        }
        current
    }
}

fn allowed_depth(settings: &Settings, key: &str) -> Option<BitDepth> {
    match settings.option(key).and_then(serde_json::Value::as_f64) {
        Some(1.0) => None,
        Some(2.0) => Some(BitDepth::Eight),
        _ => Some(BitDepth::Ten),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn probe(settings: &Settings, _: &Key, logger: &Logger, publish: impl Fn(Offer)) -> Offer {
    // Qualify the native PLAY input without leasing a display.
    #[cfg(target_os = "linux")]
    let input = FrameKind::DmaBuf;
    #[cfg(target_os = "macos")]
    let input: FrameKind = crate::capture::MacCapture::input();
    let mut registry = EncoderRegistry::default();
    register_builtin(&mut registry);
    let config = EncoderConfig::new(
        Codec::Hevc,
        320,
        240,
        FrameRate {
            numerator: 60,
            denominator: 1,
        },
        4_000_000,
        input,
    );
    if EncoderModule::qualifies_offer(&registry, settings, config, logger) {
        let offer = Offer {
            standard: super::super::negotiation::HEVC_420,
            hdr: 0,
        };
        publish(offer);
        offer
    } else {
        let _ = logger.log_warning(
            "HEVC capability is unavailable",
            "No configured encoder qualified an 8-bit 4:2:0 picture from the native capture input",
            "The host omits HEVC and keeps its other video offers",
        );
        Offer::default()
    }
}

#[cfg(windows)]
fn probe(settings: &Settings, key: &Key, logger: &Logger, publish: impl Fn(Offer)) -> Offer {
    let mut registry = EncoderRegistry::default();
    register_builtin(&mut registry);
    let adapter = key
        .output
        .as_ref()
        .and_then(|output| output.adapter.as_deref());
    let allow_hdr = key.hdr || super::super::windows_display::may_prepare_hdr(settings);
    let requests = [
        (
            Codec::Hevc,
            "hevc_mode",
            [HEVC_420, HEVC_10_420, HEVC_444, HEVC_10_444],
        ),
        (
            Codec::Av1,
            "av1_mode",
            [AV1_420, AV1_10_420, AV1_444, AV1_10_444],
        ),
    ];
    let mut offer = Offer::default();
    for (codec, mode, bits) in requests {
        let Some(depth) = allowed_depth(settings, mode) else {
            continue;
        };
        for (index, (chroma, candidate_depth)) in [
            (Chroma::Yuv420, BitDepth::Eight),
            (Chroma::Yuv420, BitDepth::Ten),
            (Chroma::Yuv444, BitDepth::Eight),
            (Chroma::Yuv444, BitDepth::Ten),
        ]
        .into_iter()
        .enumerate()
        {
            if candidate_depth == BitDepth::Ten && depth == BitDepth::Eight {
                continue;
            }
            if index > 0 && offer.standard & bits[0] == 0 {
                break;
            }
            let config_for = |input, adapter: Option<&str>| {
                let mut config = EncoderConfig::new(
                    codec,
                    320,
                    if codec == Codec::Av1 { 192 } else { 240 },
                    FrameRate {
                        numerator: 60,
                        denominator: 1,
                    },
                    4_000_000,
                    input,
                );
                config.adapter = adapter.map(str::to_owned);
                config.chroma = chroma;
                config.bit_depth = candidate_depth;
                config
            };
            let sdr_native = adapter.is_some_and(|adapter| {
                EncoderModule::qualifies_offer(
                    &registry,
                    settings,
                    config_for(
                        FrameKind::Native(NativeFormat::D3d11Texture(PixelFormat::Bgra8)),
                        Some(adapter),
                    ),
                    logger,
                )
            });
            if !sdr_native
                && !EncoderModule::qualifies_offer(
                    &registry,
                    settings,
                    config_for(FrameKind::Cpu(PixelFormat::Bgra8), None),
                    logger,
                )
            {
                if index == 0 {
                    let _ = logger.log_warning(
                        &format!("Windows {codec:?} capability is unavailable"),
                        "No configured backend qualified an 8-bit 4:2:0 picture",
                        "The host omits this codec and keeps the verified video offers",
                    );
                } else {
                    let _ = logger.log_warning(
                        &format!("Windows {codec:?} profile is unavailable"),
                        "No configured backend qualified the requested bit depth and chroma",
                        "The host omits this profile and keeps any verified profiles for the codec",
                    );
                }
                continue;
            }
            offer.standard |= bits[index];
            if candidate_depth == BitDepth::Ten
                && allow_hdr
                && adapter.is_some_and(|adapter| {
                    let mut config = config_for(
                        FrameKind::Native(NativeFormat::D3d11Texture(PixelFormat::Rgba16Float)),
                        Some(adapter),
                    );
                    config.color.space = ColorSpace::Bt2020Pq;
                    EncoderModule::qualifies_offer(&registry, settings, config, logger)
                })
            {
                offer.hdr |= bits[index];
            }
            publish(offer);
        }
    }
    offer
}
