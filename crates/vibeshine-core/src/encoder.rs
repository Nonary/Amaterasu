//! Core settings and built-in registration for the replaceable encoder SDK.
use crate::{
    Error,
    config::{CoreConfig, Settings, integer_tuning, numeric_encoder_select},
};
use serde_json::Value;
use std::{
    num::NonZeroU64,
    sync::Arc,
    time::{Duration, Instant},
};
use vibeshine::{
    ManagedTarget, NetworkHost,
    encoder::{EncoderRegistry, EncoderSelection, EncoderVideo},
    stream_layers::LayerError,
};
use vibeshine_module_state::{Database, diagnostic_logger};
use vibeshine_sdk::{
    encoder::{
        AccessUnit, Codec, ColorInfo, ColorRange, ColorSpace, ControlResult, CpuFrame, CpuPlane,
        EncoderConfig, EncoderControl, EncoderFrame, EncoderHooks, FrameKind, FrameRate,
        PixelFormat, PyroWaveConfig, PyroWaveFraming, RtxHdrSettings, TuningValue,
    },
    lifecycle::ProviderContext,
    logging::{FailureAction, Logger, Warning},
    state::StateStore,
};

const FFMPEG_PROVIDER: &str = "vibeshine.encode";

#[cfg(target_os = "linux")]
use crate::capture::{FrameColor, VirtualFrame, VirtualScreenModule};
#[cfg(target_os = "linux")]
use std::path::Path;
#[cfg(any(target_os = "linux", windows))]
use vibeshine::stream_layers::{CaptureLayer, VideoLayer};
#[cfg(target_os = "linux")]
use vibeshine_module_state::{PluginSettings, interfaces::SignedEncoderProvider};
#[cfg(target_os = "linux")]
use vibeshine_sdk::encoder::{BitDepth, HdrMetadata};
#[cfg(any(target_os = "linux", windows))]
use vibeshine_sdk::stream::{ProviderResult, VideoProvider};

#[cfg(target_os = "linux")]
mod playback;

pub struct EncoderModule {
    config: CoreConfig,
    #[cfg(target_os = "linux")]
    playback: Option<playback::Registration>,
}

/// Local PyroWave settings that a trusted host uses before peer negotiation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PyroWavePolicy {
    pub enabled: bool,
    pub critical_fec_percentage: u8,
}

impl EncoderModule {
    /// Access committed encoder settings without opening the pairing identity.
    pub fn open(database: &Database) -> Result<Self, Error> {
        let (_, records) = database.initialize_builtin("vibeshine-core", |_, _| Ok(()))?;
        Self::from_records(records)
    }

    pub(crate) fn from_records(records: Arc<dyn StateStore>) -> Result<Self, Error> {
        Ok(Self {
            config: CoreConfig::new(records)?,
            #[cfg(target_os = "linux")]
            playback: None,
        })
    }

    /// Read the offer flag and critical FEC percentage from the same committed
    /// settings revision. Open sessions keep their negotiated transport budget.
    pub fn pyrowave_policy(&self) -> Result<PyroWavePolicy, Error> {
        let settings = self
            .config
            .snapshot()
            .inspect_err(|_| {
                let _ = diagnostic_logger("vibeshine-core.encoder").record_warning(
                    Warning::new(
                        "Could not read the PyroWave offer settings",
                        "The committed Core State SDK record was unavailable or invalid",
                        "The host cannot prepare a new PyroWave offer until settings are readable.",
                    )
                    .for_operation("encoder.negotiate", FailureAction::FailOperation),
                );
            })?
            .value;
        Ok(Self::pyrowave_settings(&settings))
    }

    pub(crate) fn pyrowave_settings(settings: &Settings) -> PyroWavePolicy {
        PyroWavePolicy {
            enabled: settings.option("pyrowave").and_then(Value::as_bool) == Some(true),
            critical_fec_percentage: settings
                .option("pyrowave_critical_fec_percentage")
                .and_then(Value::as_f64)
                .map_or(20, |value| value.round() as u8),
        }
    }

    /// Start a fresh discovery inventory for each PLAY. The signed path is
    /// opt-in and never changes the negotiated transport for PyroWave.
    #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
    pub(crate) fn playback_registry(&self, _config: &EncoderConfig) -> EncoderRegistry {
        let mut registry = EncoderRegistry::default();
        #[cfg(target_os = "linux")]
        if _config.codec != Codec::PyroWave
            && let Some(worker) = &self.playback
        {
            worker.register(&mut registry);
        }
        register_builtin(&mut registry);
        registry
    }

    /// Start with the embedder's negotiated format and provider registry.
    /// Saved tuning fills defaults and a capture-verified adapter takes precedence.
    pub fn start(
        &self,
        registry: &EncoderRegistry,
        config: EncoderConfig,
        request: &mut ManagedTarget,
    ) -> Result<EncoderVideo, Error> {
        self.start_with_hooks(registry, config, request, |_| EncoderHooks::default())
    }

    /// Install trusted per-frame hooks on the encoder thread, after selection.
    pub fn start_with_hooks(
        &self,
        registry: &EncoderRegistry,
        config: EncoderConfig,
        request: &mut ManagedTarget,
        hooks: impl FnOnce(&ProviderContext) -> EncoderHooks + Send + 'static,
    ) -> Result<EncoderVideo, Error> {
        self.start_with_preference(registry, config, request, None, hooks)
    }

    pub(crate) fn start_with_preference(
        &self,
        registry: &EncoderRegistry,
        config: EncoderConfig,
        request: &mut ManagedTarget,
        preferred: Option<&str>,
        hooks: impl FnOnce(&ProviderContext) -> EncoderHooks + Send + 'static,
    ) -> Result<EncoderVideo, Error> {
        let settings = self.config.snapshot().inspect_err(|_| {
            warn(
                "Could not read committed encoder settings",
                "The Core State SDK record was unavailable or invalid",
                "Encoder setup ends before opening a provider. Reload or repair the saved settings.",
            );
        })?.value;
        Self::start_configured(&settings, registry, config, request, preferred, hooks)
    }

    /// Use one committed revision for output policy, transport and encoding.
    pub(crate) fn start_configured(
        settings: &Settings,
        registry: &EncoderRegistry,
        config: EncoderConfig,
        request: &mut ManagedTarget,
        preferred: Option<&str>,
        hooks: impl FnOnce(&ProviderContext) -> EncoderHooks + Send + 'static,
    ) -> Result<EncoderVideo, Error> {
        let logger = diagnostic_logger("vibeshine-core.encoder");
        let (config, mut selection, ceiling) = Self::configured(settings, config, &logger);
        if let Some(preferred) = preferred {
            if config.codec != Codec::PyroWave && matches!(selection, EncoderSelection::Auto) {
                selection = EncoderSelection::Prefer(preferred.into());
            } else {
                let _ = logger.log_warning(
                    "A session encoder preference was skipped",
                    "The stream has a fixed codec route or a configured selection",
                    "The host keeps the original selection and fallback policy",
                );
            }
        }
        let limited = ceiling.map(|bps| registry.with_bitrate_ceiling(bps, FFMPEG_PROVIDER));
        Ok(limited
            .as_ref()
            .unwrap_or(registry)
            .start_for_request(config, request, selection, logger, hooks)?)
    }

    #[cfg(moonlight_host)]
    pub(crate) fn qualifies_offer(
        registry: &EncoderRegistry,
        settings: &Settings,
        config: EncoderConfig,
        logger: &Logger,
    ) -> bool {
        let (config, selection, ceiling) = Self::configured(settings, config, logger);
        let limited = ceiling.map(|bps| registry.with_bitrate_ceiling(bps, FFMPEG_PROVIDER));
        limited
            .as_ref()
            .unwrap_or(registry)
            .qualifies_offer(&config, &selection, logger)
    }

    fn configured(
        settings: &Settings,
        mut config: EncoderConfig,
        #[cfg_attr(not(windows), allow(unused_variables))] logger: &Logger,
    ) -> (EncoderConfig, EncoderSelection, Option<NonZeroU64>) {
        #[cfg(not(windows))]
        if config.adapter.is_none() {
            config.adapter = settings
                .option("adapter_name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_owned);
        }
        for (key, value) in settings.encoder_options().filter_map(tuning_entry) {
            config.tuning.entry(key).or_insert(value);
        }
        // The committed preference alone does not identify the foreground app.
        config
            .tuning
            .entry("rtx_hdr_active".into())
            .or_insert(TuningValue::Bool(false));
        let preferred = settings
            .option("encoder")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let selection = match preferred {
            _ if config.codec == Codec::PyroWave => EncoderSelection::Auto,
            "" => EncoderSelection::Auto,
            "nvenc" | "nvenc_experimental"
                if cfg!(all(target_os = "linux", target_pointer_width = "64")) =>
            {
                EncoderSelection::Require("nvenc".into())
            }
            "nvenc" if cfg!(target_os = "linux") => EncoderSelection::Prefer("nvenc_legacy".into()),
            "nvenc_legacy" if cfg!(target_os = "freebsd") => {
                EncoderSelection::Prefer("nvenc".into())
            }
            "vibeshine.encode/nvenc_legacy" if cfg!(target_os = "freebsd") => {
                EncoderSelection::Prefer("vibeshine.encode/nvenc".into())
            }
            "nvenc_legacy" if cfg!(target_os = "linux") => EncoderSelection::PreferExcluding {
                preferred: preferred.into(),
                excluded: vec!["vibeshine.nvenc/nvenc".into()],
            },
            "amdvce" | "amdvce_experimental" if cfg!(windows) => {
                EncoderSelection::Require("amdvce_experimental".into())
            }
            "amdvce_legacy" | "amdvce_ffmpeg" if cfg!(windows) => {
                EncoderSelection::Require("amdvce_ffmpeg".into())
            }
            _ if cfg!(windows) => EncoderSelection::PreferExcluding {
                preferred: preferred.into(),
                excluded: vec!["vibeshine.amf/amdvce_experimental".into()],
            },
            _ => EncoderSelection::Prefer(preferred.into()),
        };
        #[cfg(windows)]
        let selection = if config.adapter.is_none() {
            use vibeshine_encode::windows_adapter;
            match windows_adapter::resolve(
                settings.option("adapter_name").and_then(Value::as_str),
                settings.option("adapter_pnp_id").and_then(Value::as_str),
                logger,
            ) {
                Ok(adapter) => {
                    config.adapter = adapter;
                    selection
                }
                Err(error) => {
                    let outcome = if matches!(config.input, FrameKind::Cpu(_)) {
                        "The host can assess compatible software encoders for this request."
                    } else {
                        "The requested native frame route needs a verified Windows adapter."
                    };
                    let _ = logger.record_warning(
                        Warning::new(
                            "Could not select the saved Windows encoder adapter",
                            error.reason(),
                            outcome,
                        )
                        .for_operation("encoder.adapter", FailureAction::Degrade),
                    );
                    EncoderSelection::WithoutVerifiedAdapter {
                        selection: Box::new(selection),
                        reason: error.reason(),
                        inventory_incomplete: error.evidence_incomplete(),
                    }
                }
            }
        } else {
            selection
        };
        let ceiling = settings
            .option("max_bitrate")
            .and_then(Value::as_f64)
            .filter(|kbps| *kbps > 0.0)
            .and_then(|kbps| NonZeroU64::new((kbps * 1000.0).max(1.0) as u64));
        (config, selection, ceiling)
    }

    /// Apply the currently committed RTX HDR settings to an open encoder.
    /// The trusted caller supplies the captured application's eligibility.
    pub fn refresh_rtx_hdr(
        &self,
        encoder: &EncoderVideo,
        application_eligible: bool,
    ) -> Result<ControlResult, Error> {
        let settings = self
            .config
            .snapshot()
            .inspect_err(|_| {
                let _ = diagnostic_logger("vibeshine-core.encoder").record_warning(
                    Warning::new(
                        "Could not refresh RTX HDR settings",
                        "The committed State SDK record could not be read",
                        "The encoder retains its current processing settings.",
                    )
                    .for_operation("encoder.control", FailureAction::Degrade),
                );
            })?
            .value;
        let mut effective = RtxHdrSettings::from_tuning(
            &settings
                .encoder_options()
                .filter_map(tuning_entry)
                .collect(),
        )
        .inspect_err(|error| {
            error.warn(
                &diagnostic_logger("vibeshine-core.encoder"),
                "encoder.control",
                "Could not refresh RTX HDR settings",
                "The encoder retains its current processing settings.",
            )
        })?;
        effective.enabled &= application_eligible;
        Ok(encoder.control(EncoderControl::SetRtxHdr(effective))?)
    }

    /// Open the real session adapter and encode a deterministic SDR CPU frame.
    /// This is also usable on a headless host without a leased display.
    pub fn check_synthetic(
        &self,
        registry: &EncoderRegistry,
        host: &NetworkHost,
        codec: Codec,
    ) -> Result<EncodeCheck, Error> {
        let width = 320;
        let height = 180;
        let config = self.check_config(codec, width, height, FrameKind::Cpu(PixelFormat::Rgba8))?;
        let encoder = self.start_check(registry, host, config)?;
        let mut bytes = Vec::with_capacity((width * height * 4) as usize);
        for row in 0..height {
            for column in 0..width {
                bytes.extend_from_slice(&[
                    (column * 255 / width) as u8,
                    (row * 255 / height) as u8,
                    96,
                    255,
                ]);
            }
        }
        let mut sequence = 0;
        let units = check_keyframe(&encoder, |_| {
            sequence += 1;
            Ok(Some(EncoderFrame::Cpu(CpuFrame {
                width,
                height,
                format: PixelFormat::Rgba8,
                color: Some(ColorInfo {
                    space: ColorSpace::Srgb,
                    range: ColorRange::Full,
                    hdr: None,
                }),
                sequence,
                timestamp_ns: sequence * 16_666_667,
                bytes: bytes.clone(),
                planes: vec![CpuPlane {
                    offset: 0,
                    stride: width as usize * 4,
                }],
            })))
        })?;
        EncodeCheck::new(&encoder, codec, width, height, units)
    }

    /// Encode the already-leased Virtual Screen with its presented format. Keep
    /// the capture worker and connector lease from the format discovery frame.
    #[cfg(target_os = "linux")]
    pub fn check_virtual_screen(
        &self,
        screen: &VirtualScreenModule,
        observers: Option<&Path>,
        registry: &EncoderRegistry,
        host: &NetworkHost,
        codec: Codec,
    ) -> Result<EncodeCheck, Error> {
        let _exclusive = screen.begin_check("encoder.check")?;
        let discovery = VideoLayer::start(|| Ok(KeepFrame))?;
        let capture = screen.start(&discovery, observers, |_, _, _| {})?;
        let first = first_presented_frame(&capture)?;
        let (width, height) = (first.width, first.height);
        let mut config = self.check_config(codec, width, height, FrameKind::DmaBuf)?;
        if let FrameColor::Bt2020Pq(metadata) = first.color {
            if codec == Codec::H264 {
                warn(
                    "The encoder check cannot preserve HDR with H.264",
                    "The leased connector presented BT.2020 PQ video",
                    "Select HEVC, AV1 or PyroWave to check this HDR source.",
                );
                return Err("HDR capture requires HEVC, AV1 or PyroWave".into());
            }
            config.bit_depth = BitDepth::Ten;
            config.color = ColorInfo {
                space: ColorSpace::Bt2020Pq,
                range: ColorRange::Limited,
                hdr: HdrMetadata::from_drm_pq(&metadata),
            };
        }
        let encoder = self.start_check(registry, host, config)?;
        let mut first = Some(first);
        let units = check_keyframe(&encoder, |remaining| {
            let frame = match first.take() {
                Some(frame) => Some(frame),
                None => capture.request_frame()?.wait_timeout(remaining)?,
            };
            Ok(frame.map(EncoderFrame::DmaBuf))
        })?;
        EncodeCheck::new(&encoder, codec, width, height, units)
    }

    /// Check a pinned macOS source through the normal capture-to-encoder handoff.
    /// The requested input is known up front, so no discovery stream is needed.
    /// A selected replacement never opens or requests access to the desktop.
    #[cfg(target_os = "macos")]
    pub fn check_macos_desktop(
        &self,
        desktop: &crate::capture::DesktopCapture,
        request: crate::capture::CaptureRequest,
        registry: &EncoderRegistry,
        host: &NetworkHost,
        codec: Codec,
    ) -> Result<EncodeCheck, Error> {
        use std::sync::atomic::{AtomicBool, Ordering};
        use vibeshine_sdk::encoder::DrainResult;

        let (width, height) = (request.width, request.height);
        let mut config = self.check_config(codec, width, height, request.input())?;
        config.frame_rate.numerator = request.fps;
        let encoder = self.start_check(registry, host, config)?;

        // Both an idle desktop and a buffering encoder return no output.
        // Observe the handoff so a static desktop needs just one real frame.
        let seen = Arc::new(AtomicBool::new(false));
        let observed = seen.clone();
        let capture = desktop.start_encoder(request, &encoder, move |_, _, hooks| {
            hooks.push(move |(), next, _| {
                let result = next.call(())?;
                observed.store(result.is_some(), Ordering::Release);
                Ok(result)
            });
        })?;
        let deadline = Instant::now() + CHECK_TIMEOUT;
        let mut units = Vec::new();
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            if let Some(ready) = capture.request_frame()?.wait_timeout(remaining)? {
                units = ready;
                break;
            }
            if seen.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(Duration::from_millis(8).min(remaining));
        }
        drop(capture);
        // VideoToolbox can hold its first packet until end of input. Drain
        // only this single-frame diagnostic, never a running session.
        if seen.load(Ordering::Acquire) {
            while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                match encoder.request_drain()?.wait_timeout(remaining)? {
                    DrainResult::Output(unit) => units.push(unit),
                    DrainResult::Complete => break,
                    DrainResult::Pending => std::thread::sleep(Duration::from_millis(1)),
                }
            }
        }
        if !units
            .iter()
            .any(|unit| unit.keyframe && !unit.bytes.is_empty())
        {
            warn(
                "The macOS encoder check did not receive a keyframe",
                "The source and encoder did not deliver a coded picture before the deadline",
                "The check ends without a verified desktop frame.",
            );
            return Err("No macOS desktop keyframe".into());
        }
        let mut check = EncodeCheck::new(&encoder, codec, width, height, units)?;
        check.capture_backend = Some("macOS desktop");
        Ok(check)
    }

    /// Encode a presentation from the configured desktop without changing its mode.
    #[cfg(windows)]
    pub fn check_windows_desktop(
        &self,
        registry: &EncoderRegistry,
        host: &NetworkHost,
        codec: Codec,
    ) -> Result<EncodeCheck, Error> {
        self.check_windows_desktop_with_capture(
            &crate::capture::DesktopCapture::default(),
            registry,
            host,
            codec,
        )
    }

    /// Exercise the supplied host's selected implementation and decorators.
    /// The same monitor stays pinned across compatible fallback attempts.
    #[cfg(windows)]
    pub fn check_windows_desktop_with_capture(
        &self,
        desktop: &crate::capture::DesktopCapture,
        registry: &EncoderRegistry,
        host: &NetworkHost,
        codec: Codec,
    ) -> Result<EncodeCheck, Error> {
        use crate::capture::{CaptureOutput, CaptureRequest, CaptureRoute};
        use std::sync::OnceLock;

        let logger = diagnostic_logger("vibeshine-core.encoder");
        let settings = self.config.snapshot().inspect_err(|_| {
            warn(
                "Could not read desktop capture settings for the encoder check",
                "The committed Core State SDK record was unavailable or invalid",
                "The check ends before selecting an output.",
            );
        })?;
        let output = CaptureOutput::select(
            settings.value.option("output_name").and_then(Value::as_str),
            &logger,
        )?;
        let retained = VideoLayer::start(|| Ok(KeepEncoderFrame))?;
        let prefer_ddx = settings.value.option("capture").and_then(Value::as_str) == Some("ddx");
        let hdr = codec != Codec::H264 && output.hdr_state().is_ok_and(|state| state.is_some());
        let routes = CaptureRoute::candidates(prefer_ddx, hdr);
        let pending = registry.with_pending_input_alternative();
        let mut request = host.manage_request(check_stopped);
        let mut routes = routes.into_iter().peekable();
        while let Some(route) = routes.next() {
            let name = route.name();
            let selected = CaptureRequest {
                output: output.clone(),
                route,
                width: output.width,
                height: output.height,
                fps: 60,
            };
            let adapter = Arc::new(OnceLock::new());
            let opened = Arc::clone(&adapter);
            let attempt = (|| {
                let capture = desktop.start_mapped(
                    logger.clone(),
                    selected,
                    &retained,
                    move |_, _, identity, _| {
                        let _ = opened.set(identity.map(str::to_owned));
                    },
                    CaptureRequest::open_builtin,
                    std::convert::identity,
                )?;
                let first = first_presented_frame(&capture)?;
                let (width, height) = first.dimensions();
                let mut config = self.check_config(codec, width, height, first.kind())?;
                config.adapter = adapter.get().cloned().flatten();
                if route.hdr() {
                    config.bit_depth = vibeshine_sdk::encoder::BitDepth::Ten;
                    config.color.space = ColorSpace::Bt2020Pq;
                    config.color.hdr = first.color().and_then(|color| color.hdr);
                }
                let selected = if routes.peek().is_some() {
                    &pending
                } else {
                    registry
                };
                let encoder = self.start(selected, config, &mut request)?;
                encoder.activate(host.manage_session(check_stopped))?;
                let mut first = Some(first);
                let units = check_keyframe(&encoder, |remaining| match first.take() {
                    Some(frame) => Ok(Some(frame)),
                    None => capture.request_frame()?.wait_timeout(remaining),
                })?;
                let mut check = EncodeCheck::new(&encoder, codec, width, height, units)?;
                check.capture_backend = Some(name);
                Ok::<_, Error>(check)
            })();
            match attempt {
                Ok(check) => return Ok(check),
                Err(_) if routes.peek().is_some() => {
                    let _ = logger.record_warning(
                        Warning::new(
                            "A Windows capture route did not produce a coded picture",
                            &format!("{name} failed to complete the capture and encode check"),
                            "The check will try another capture route on the selected output.",
                        )
                        .for_operation("encoder.check", FailureAction::UseFallback),
                    );
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!("the Windows encoder check has a final GDI route")
    }

    fn check_config(
        &self,
        codec: Codec,
        width: u32,
        height: u32,
        input: FrameKind,
    ) -> Result<EncoderConfig, Error> {
        let mut config = EncoderConfig::new(
            codec,
            width,
            height,
            FrameRate {
                numerator: 60,
                denominator: 1,
            },
            6_000_000,
            input,
        );
        if codec == Codec::PyroWave {
            config.bitrate_bps = 40_000_000;
            config.pyrowave = Some(PyroWaveConfig {
                wire_bitrate_bps: 50_000_000,
                packet_size: 1392,
                frame_header_bytes: 8,
                min_parity_shards: 2,
                critical_fec_percentage: self.pyrowave_policy()?.critical_fec_percentage,
                framing: PyroWaveFraming::LengthPrefixed,
                peer_link_bps: 0,
                peer_pace_bps: 0,
            });
        }
        Ok(config)
    }

    fn start_check(
        &self,
        registry: &EncoderRegistry,
        host: &NetworkHost,
        config: EncoderConfig,
    ) -> Result<EncoderVideo, Error> {
        let encoder = self.start(registry, config, &mut host.manage_request(check_stopped))?;
        encoder.activate(host.manage_session(check_stopped))?;
        Ok(encoder)
    }
}

fn tuning_entry((key, value): (&str, &Value)) -> Option<(String, TuningValue)> {
    tuning_entry_with_logger((key, value), &diagnostic_logger("vibeshine-core.encoder"))
}

fn tuning_entry_with_logger(
    (key, value): (&str, &Value),
    logger: &Logger,
) -> Option<(String, TuningValue)> {
    let warn_tuning = |reason: &str, outcome: &str| {
        let _ = logger.record_warning(
            Warning::new(
                "Could not apply a saved encoder tuning value",
                reason,
                outcome,
            )
            .for_operation("encoder.tuning", FailureAction::Degrade),
        );
    };
    let value = match value {
        Value::Bool(value) => TuningValue::Bool(*value),
        Value::Number(value) => {
            let integral = integer_tuning(value).or_else(|| {
                // Preserve the behavior of older fractional RTX HDR records,
                // but make the adjustment visible. New saves require integers.
                value.as_f64().filter(|_| key.starts_with("rtx_hdr_")).map(|number| {
                    warn_tuning(
                        &format!("The saved {key} setting is fractional but the encoder requires an integer"),
                        "The encoder rounds this older setting to the nearest integer. Save an integer to apply an exact value.",
                    );
                    number.round() as i64
                })
            }).or_else(|| {
                warn_tuning(
                    &format!("The saved {key} setting is not an integer supported by the encoder"),
                    "This setting is omitted; the encoder may use its default. Save a valid integer to apply it.",
                );
                None
            })?;
            TuningValue::Integer(integral)
        }
        Value::String(value) if numeric_encoder_select(key) => {
            let number = value.parse().ok().or_else(|| {
                warn_tuning(
                    &format!("The saved {key} selection is not an integer supported by the encoder"),
                    "This selection is omitted; the encoder may use its default. Save a valid selection to apply it.",
                );
                None
            })?;
            TuningValue::Integer(number)
        }
        Value::String(value) => TuningValue::Text(value.clone()),
        _ => return None,
    };
    Some((key.to_owned(), value))
}

/// Register a Linux worker approved in an operator-owned configuration file.
#[cfg(target_os = "linux")]
pub fn register_signed(
    registry: &mut EncoderRegistry,
    settings: PluginSettings,
    host: &NetworkHost,
    config_file: &Path,
) -> Result<(), Error> {
    let (id, provider) =
        SignedEncoderProvider::from_config(settings, Some(host.clone()), config_file)?;
    let logger = provider.logger();
    registry.add_configured(id, Arc::new(provider), logger);
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) struct KeepFrame;

#[cfg(target_os = "linux")]
impl VideoProvider<VirtualFrame> for KeepFrame {
    type Output = VirtualFrame;

    fn encode(
        &mut self,
        frame: VirtualFrame,
        decision: &mut vibeshine_sdk::outcome::Decision,
    ) -> ProviderResult<Option<Self::Output>> {
        *decision = vibeshine_sdk::outcome::Decision::fulfilled();
        Ok(Some(frame))
    }
}

#[cfg(windows)]
struct KeepEncoderFrame;

#[cfg(windows)]
impl VideoProvider<EncoderFrame> for KeepEncoderFrame {
    type Output = EncoderFrame;

    fn encode(
        &mut self,
        frame: EncoderFrame,
        decision: &mut vibeshine_sdk::outcome::Decision,
    ) -> ProviderResult<Option<Self::Output>> {
        Ok(decision.fulfill(Some(frame)))
    }
}

#[cfg(any(target_os = "linux", windows))]
fn first_presented_frame<T: Send + 'static>(capture: &CaptureLayer<T>) -> Result<T, Error> {
    let deadline = Instant::now() + CHECK_TIMEOUT;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        match capture.request_frame()?.wait_timeout(remaining) {
            Ok(Some(frame)) => return Ok(frame),
            Ok(None) => std::thread::sleep(Duration::from_millis(8).min(remaining)),
            Err(LayerError::TimedOut(_)) => break,
            Err(error) => return Err(error.into()),
        }
    }
    warn(
        "The encoder check could not acquire a frame",
        "No fresh leased frame arrived within three seconds",
        "This attempt ends before opening an encoder. Check that the configured output is presenting.",
    );
    Err("encoder check did not receive a fresh presentation before its deadline".into())
}

/// Register the default routes after any approved replacement providers.
pub fn register_builtin(registry: &mut EncoderRegistry) {
    #[cfg(target_os = "linux")]
    registry.set_color_matrix_support(playback::supports_color_matrix);
    registry.set_backend_order(&[
        "vibeshine.nvenc/nvenc",
        #[cfg(target_os = "freebsd")]
        "vibeshine.encode/nvenc",
        #[cfg(not(target_os = "freebsd"))]
        "vibeshine.encode/nvenc_legacy",
        "vibeshine.encode/quicksync",
        "vibeshine.amf/amdvce_experimental",
        "vibeshine.encode/amdvce_ffmpeg",
        "vibeshine.encode/mediafoundation",
        "vibeshine.encode/vulkan",
        "vibeshine.encode/vaapi",
        "vibeshine.encode/videotoolbox",
        "vibeshine.encode/software",
    ]);
    registry.add_builtin(
        FFMPEG_PROVIDER,
        Arc::new(vibeshine_encode::FfmpegProvider::default()),
        diagnostic_logger("vibeshine.encode"),
    );
    #[cfg(all(
        target_pointer_width = "64",
        any(target_os = "linux", target_os = "windows")
    ))]
    registry.add_builtin(
        "vibeshine.nvenc",
        Arc::new(vibeshine_encode::NvencProvider),
        diagnostic_logger("vibeshine.nvenc"),
    );
    #[cfg(target_os = "windows")]
    registry.add_builtin(
        "vibeshine.amf",
        Arc::new(vibeshine_encode::amf::NativeAmf),
        diagnostic_logger("vibeshine.amf"),
    );
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    registry.add_builtin(
        "vibeshine.pyrowave",
        Arc::new(vibeshine_encode::pyrowave::PyroWaveProvider::installed()),
        diagnostic_logger("vibeshine.pyrowave"),
    );
}

pub struct EncodeCheck {
    pub backend: String,
    pub capture_backend: Option<&'static str>,
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub units: Vec<AccessUnit>,
}

impl EncodeCheck {
    fn new(
        encoder: &EncoderVideo,
        codec: Codec,
        width: u32,
        height: u32,
        units: Vec<AccessUnit>,
    ) -> Result<Self, Error> {
        Ok(Self {
            backend: encoder.selected()?,
            capture_backend: None,
            codec,
            width,
            height,
            units,
        })
    }
}

const CHECK_TIMEOUT: Duration = Duration::from_secs(3);

pub(crate) fn check_keyframe(
    encoder: &EncoderVideo,
    mut next: impl FnMut(Duration) -> Result<Option<EncoderFrame>, LayerError>,
) -> Result<Vec<AccessUnit>, Error> {
    let deadline = Instant::now() + CHECK_TIMEOUT;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let frame = match next(remaining) {
            Ok(frame) => frame,
            Err(LayerError::TimedOut(_)) => break,
            Err(error) => return Err(error.into()),
        };
        let idle = frame.is_none();
        let output = match frame {
            Some(mut frame) => loop {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    break Err(LayerError::TimedOut("encoder check"));
                };
                match encoder.video().try_encode(frame) {
                    Ok(pending) => {
                        break pending
                            .wait_timeout(deadline.saturating_duration_since(Instant::now()));
                    }
                    Err((LayerError::Busy(_), returned)) => {
                        frame = returned;
                        std::thread::sleep(Duration::from_millis(1).min(remaining));
                    }
                    Err((error, _)) => break Err(error),
                }
            },
            None => loop {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    break Err(LayerError::TimedOut("encoder check"));
                };
                match encoder.request_output() {
                    Ok(pending) => {
                        break pending
                            .wait_timeout(deadline.saturating_duration_since(Instant::now()))
                            .map(Some);
                    }
                    Err(LayerError::Busy(_)) => {
                        std::thread::sleep(Duration::from_millis(1).min(remaining))
                    }
                    Err(error) => break Err(error),
                }
            },
        };
        match output {
            Ok(Some(units))
                if units
                    .iter()
                    .any(|unit| unit.keyframe && !unit.bytes.is_empty()) =>
            {
                return Ok(units);
            }
            Ok(_) if idle => {
                if let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                    std::thread::sleep(Duration::from_millis(8).min(remaining));
                }
            }
            Ok(_) => (),
            Err(LayerError::TimedOut(_)) => break,
            Err(error) => return Err(error.into()),
        }
    }
    warn(
        "The encoder check timed out",
        "No keyframe arrived within three seconds",
        "This attempt ends without a verified encoded frame.",
    );
    Err("encoder check did not receive a keyframe before its deadline".into())
}

fn check_stopped(enforcement: vibeshine::Enforcement) {
    let warning = Warning::new(
        "Amaterasu ended the encoder check",
        enforcement.reason().as_str(),
        "The check ends without a verified encoded frame.",
    )
    .for_operation("encoder.check", FailureAction::FailOperation)
    .with_audit_id(enforcement.audit_id().get());
    let _ = diagnostic_logger("vibeshine-core").record_warning(warning);
}

fn warn(warning: &str, cause: &str, outcome: &str) {
    let _ = diagnostic_logger("vibeshine-core").record_warning(
        Warning::new(warning, cause, outcome)
            .for_operation("encoder.check", FailureAction::FailOperation),
    );
}

#[cfg(test)]
pub(crate) use tests::{running_test_encoder, test_busy_encoder};

#[cfg(test)]
mod tests {
    use super::*;
    use std::{num::NonZeroUsize, sync::Mutex};
    use vibeshine::{MemoryAuditRecorder, StderrEmergencyLog};
    use vibeshine_sdk::encoder::{
        DrainResult, EncoderCandidate, EncoderProvider, EncoderResult, EncoderSession, SubmitResult,
    };

    #[cfg(target_os = "linux")]
    mod route_policy;

    type Submissions = Arc<Mutex<Vec<[u8; 4]>>>;

    #[derive(Default)]
    struct TestProvider {
        busy: Option<Submissions>,
        reject_probe: bool,
        probed: Mutex<Vec<EncoderConfig>>,
        opened: Mutex<Vec<EncoderConfig>>,
        controls: Arc<Mutex<Vec<EncoderControl>>>,
        reopen_on_bitrate: bool,
    }

    impl EncoderProvider for TestProvider {
        fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
            Ok(["custom", "software"]
                .into_iter()
                .map(|id| EncoderCandidate {
                    id: id.into(),
                    name: id.into(),
                    hardware: false,
                    codecs: vec![Codec::H264, Codec::PyroWave],
                    inputs: vec![
                        FrameKind::Cpu(PixelFormat::Rgba8),
                        FrameKind::Cpu(PixelFormat::Bgra8),
                        FrameKind::Cpu(PixelFormat::Nv12),
                        #[cfg(target_os = "linux")]
                        FrameKind::DmaBuf,
                    ],
                })
                .collect())
        }

        fn probe(&self, _: &str, config: &EncoderConfig, _: &ProviderContext) -> EncoderResult<()> {
            self.probed.lock().unwrap().push(config.clone());
            if self.reject_probe {
                use vibeshine_sdk::encoder::{EncoderError, EncoderErrorKind};
                return Err(EncoderError::new(
                    EncoderErrorKind::Unsupported,
                    "The test provider cannot convert this frame",
                ));
            }
            Ok(())
        }

        fn open(
            &self,
            _: &str,
            config: &EncoderConfig,
            _: &ProviderContext,
        ) -> EncoderResult<Box<dyn EncoderSession>> {
            self.opened.lock().unwrap().push(config.clone());
            Ok(Box::new(TestEncoder {
                busy: self.busy.clone(),
                controls: self.controls.clone(),
                reopen_on_bitrate: self.reopen_on_bitrate,
                pending: None,
                skip_poll: false,
                pyrowave: config.codec == Codec::PyroWave,
            }))
        }
    }

    struct TestEncoder {
        busy: Option<Submissions>,
        controls: Arc<Mutex<Vec<EncoderControl>>>,
        reopen_on_bitrate: bool,
        pending: Option<AccessUnit>,
        skip_poll: bool,
        pyrowave: bool,
    }
    impl EncoderSession for TestEncoder {
        fn submit_reported(
            &mut self,
            frame: EncoderFrame,
            decision: &mut vibeshine_sdk::outcome::Decision,
        ) -> EncoderResult<SubmitResult> {
            if let Some(attempts) = &self.busy {
                let EncoderFrame::Cpu(cpu) = &frame else {
                    panic!("expected packed pixels");
                };
                let mut seen = attempts.lock().unwrap();
                seen.push(cpu.bytes[..4].try_into().unwrap());
                if seen.len() == 1 {
                    return Ok(decision.fulfill(SubmitResult::Busy(frame)));
                }
            }
            self.pending = Some(AccessUnit {
                bytes: vec![1, 2, 3],
                sequence: frame.sequence(),
                timestamp_ns: frame.timestamp_ns(),
                keyframe: true,
                after_reference_invalidation: false,
                pyrowave: self
                    .pyrowave
                    .then_some(vibeshine_sdk::encoder::PyroWaveFrame {
                        critical_bytes: 3,
                        detail_fec_percentage: 0,
                        frame_wire_budget: 1000,
                    }),
            });
            self.skip_poll = true;
            Ok(decision.fulfill(SubmitResult::Accepted))
        }
        fn poll(&mut self) -> EncoderResult<Option<AccessUnit>> {
            if std::mem::take(&mut self.skip_poll) {
                return Ok(None);
            }
            Ok(self.pending.take())
        }
        fn drain(&mut self) -> EncoderResult<DrainResult> {
            Ok(DrainResult::Complete)
        }
        fn control(&mut self, control: EncoderControl) -> EncoderResult<ControlResult> {
            self.controls.lock().unwrap().push(control);
            if self.reopen_on_bitrate && matches!(control, EncoderControl::SetBitrate(_)) {
                Ok(ControlResult::Reopen)
            } else {
                Ok(ControlResult::Applied)
            }
        }
    }

    /// A codec preference goes through the production registry. Device-only
    /// routes may be incompatible with this CPU frame. The deterministic
    /// alternative must still deliver a keyframe with its original timing.
    fn check_builtin_lifecycle(id: &str, provider: Arc<dyn EncoderProvider>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use vibeshine_sdk::lifecycle::contract;
        struct ObservedProvider {
            inner: Arc<dyn EncoderProvider>,
            candidate: String,
            probes: AtomicUsize,
        }
        impl EncoderProvider for ObservedProvider {
            fn resource_reuse(
                &self,
                candidate: &str,
                config: &EncoderConfig,
            ) -> vibeshine_sdk::lifecycle::ResourceReuse {
                self.inner.resource_reuse(candidate, config)
            }
            fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
                Ok(self
                    .inner
                    .enumerate()?
                    .into_iter()
                    .filter(|c| c.id == self.candidate)
                    .collect())
            }
            fn probe(
                &self,
                candidate: &str,
                config: &EncoderConfig,
                ctx: &ProviderContext,
            ) -> EncoderResult<()> {
                self.probes.fetch_add(1, Ordering::Relaxed);
                self.inner.probe(candidate, config, ctx)
            }
            fn open(
                &self,
                candidate: &str,
                config: &EncoderConfig,
                ctx: &ProviderContext,
            ) -> EncoderResult<Box<dyn EncoderSession>> {
                self.inner.open(candidate, config, ctx)
            }
        }
        let candidate = provider
            .enumerate()
            .unwrap()
            .into_iter()
            .find(|c| c.id == id)
            .unwrap();
        let pixel = [PixelFormat::Rgba8, PixelFormat::Bgra8, PixelFormat::Nv12]
            .into_iter()
            .find(|pixel| candidate.inputs.contains(&FrameKind::Cpu(*pixel)))
            .expect("maintained CPU qualification input");
        let codec = if id == "pyrowave" {
            Codec::PyroWave
        } else {
            Codec::H264
        };
        let provider = Arc::new(ObservedProvider {
            inner: provider,
            candidate: id.into(),
            probes: AtomicUsize::new(0),
        });
        let host = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(128).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        let mut registry = EncoderRegistry::default();
        registry.add_builtin("builtin", provider.clone(), diagnostic_logger("builtin"));
        registry.add(
            "fallback",
            Arc::new(TestProvider::default()),
            diagnostic_logger("fallback"),
        );
        contract::verify(Duration::from_secs(2), |fixture| {
            let mut config = EncoderConfig::new(
                codec,
                128,
                96,
                FrameRate {
                    numerator: 60,
                    denominator: 1,
                },
                400_000,
                FrameKind::Cpu(pixel),
            );
            // Qualify failure/fallback without depending on or opening a live
            // GPU. Hardware success has separate native qualification tests.
            if candidate.hardware && codec != Codec::PyroWave {
                config.adapter = Some("lifecycle-unavailable-adapter".into());
            }
            if codec == Codec::PyroWave {
                config.pyrowave = Some(PyroWaveConfig {
                    wire_bitrate_bps: 400_000,
                    packet_size: 1000,
                    frame_header_bytes: 8,
                    min_parity_shards: 2,
                    critical_fec_percentage: 0,
                    framing: PyroWaveFraming::LengthPrefixed,
                    peer_link_bps: 0,
                    peer_pace_bps: 0,
                });
            }
            let logger = fixture.logger();
            let mut target = host.manage_request(|_| panic!("an eligible encoder is available"));
            let encoder = registry
                .try_start_for_request(
                    config,
                    &mut target,
                    EncoderSelection::Prefer(format!("builtin/{id}")),
                    logger,
                    move |ctx| {
                        fixture.prepare(ctx)?;
                        fixture.start()?;
                        let mut hooks = EncoderHooks::default();
                        hooks.push(move |frame, next, _decision| {
                            fixture.operate()?;
                            next.call(frame)
                        });
                        Ok(hooks)
                    },
                )
                .map_err(|error| error.to_string())?;
            encoder
                .activate(host.manage_session(|_| panic!("unexpected enforcement")))
                .unwrap();
            let selected = encoder.selected().unwrap();
            assert!(
                selected == format!("builtin/{id}") || selected.starts_with("fallback/"),
                "{selected}"
            );
            let mut frame = Some(EncoderFrame::Cpu(CpuFrame {
                width: 128,
                height: 96,
                format: pixel,
                sequence: 7,
                timestamp_ns: 125,
                color: None,
                bytes: vec![0; 128 * 96 * 4],
                planes: if pixel == PixelFormat::Nv12 {
                    vec![
                        CpuPlane {
                            offset: 0,
                            stride: 128,
                        },
                        CpuPlane {
                            offset: 128 * 96,
                            stride: 128,
                        },
                    ]
                } else {
                    vec![CpuPlane {
                        offset: 0,
                        stride: 128 * 4,
                    }]
                },
            }));
            let units = check_keyframe(&encoder, |_| Ok(frame.take()))
                .map_err(|error| error.to_string())?;
            assert_eq!((units[0].sequence, units[0].timestamp_ns), (7, 125));
            Ok(())
        });
        assert!(
            provider.probes.load(Ordering::Relaxed) > 0,
            "{id} was skipped instead of probed"
        );
    }

    #[test]
    fn builtin_encoder_and_hook_lifecycle() {
        let ffmpeg = vibeshine_encode::FfmpegProvider::default();
        for candidate in ffmpeg.enumerate().unwrap() {
            check_builtin_lifecycle(
                &candidate.id,
                Arc::new(vibeshine_encode::FfmpegProvider::default()),
            );
        }
        #[cfg(all(
            target_pointer_width = "64",
            any(target_os = "linux", target_os = "windows")
        ))]
        check_builtin_lifecycle("nvenc", Arc::new(vibeshine_encode::NvencProvider));
        #[cfg(target_os = "windows")]
        check_builtin_lifecycle(
            "amdvce_experimental",
            Arc::new(vibeshine_encode::amf::NativeAmf),
        );
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        check_builtin_lifecycle(
            "pyrowave",
            Arc::new(vibeshine_encode::pyrowave::PyroWaveProvider::new(
                std::env::temp_dir().join("absent-lifecycle-test-library"),
            )),
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn retained_capture_frame_wrapper_lifecycle() {
        use vibeshine_display_engine::capture::{FrameColor, FramePlane};
        use vibeshine_sdk::{lifecycle::contract, stream::VideoHooks};
        contract::verify(Duration::from_millis(500), |fixture| {
            let video = VideoLayer::start_with_context(fixture.logger(), move |ctx| {
                fixture.prepare(&ctx)?;
                fixture.start()?;
                let mut hooks = VideoHooks::default();
                hooks.push(move |frame, next, _decision| {
                    fixture.operate()?;
                    next.call(frame)
                });
                Ok(hooks.wrap(KeepFrame))
            })
            .map_err(|error| error.to_string())?;
            let frame = VirtualFrame {
                width: 2,
                height: 2,
                fourcc: u32::from_le_bytes(*b"XR24"),
                modifier: 0,
                sequence: 41,
                timestamp_ns: 1234,
                color: FrameColor::Srgb,
                gamma_lut: None,
                planes: vec![FramePlane {
                    dma_buf: std::fs::File::open("/dev/null").unwrap().into(),
                    acquire_fence: None,
                    pitch: 8,
                    offset: 0,
                }],
            };
            use std::os::fd::AsRawFd;
            let descriptor = frame.planes[0].dma_buf.as_raw_fd();
            let retained = video
                .encode(frame)
                .and_then(|pending| pending.wait())
                .map_err(|error| error.to_string())?
                .unwrap();
            assert_eq!((retained.sequence, retained.timestamp_ns), (41, 1234));
            assert_eq!(retained.planes[0].dma_buf.as_raw_fd(), descriptor);
            Ok(())
        });
    }

    pub(crate) fn running_test_encoder() -> (EncoderVideo, Arc<Mutex<Vec<EncoderControl>>>) {
        let provider = Arc::new(TestProvider::default());
        let controls = provider.controls.clone();
        let encoder = test_encoder(provider, |_| EncoderHooks::default());
        (encoder, controls)
    }

    pub(crate) fn test_busy_encoder(
        hooks: impl FnOnce(&ProviderContext) -> EncoderHooks + Send + 'static,
    ) -> (EncoderVideo, Submissions) {
        let seen = Submissions::default();
        let provider = Arc::new(TestProvider {
            busy: Some(seen.clone()),
            ..Default::default()
        });
        (test_encoder(provider, hooks), seen)
    }

    fn test_encoder(
        provider: Arc<TestProvider>,
        hooks: impl FnOnce(&ProviderContext) -> EncoderHooks + Send + 'static,
    ) -> EncoderVideo {
        let host = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(8).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        let input = FrameKind::Cpu(PixelFormat::Rgba8);
        let config = EncoderConfig::new(
            Codec::H264,
            16,
            16,
            FrameRate {
                numerator: 60,
                denominator: 1,
            },
            400_000,
            input,
        );
        let mut registry = EncoderRegistry::default();
        registry.add("test", provider, diagnostic_logger("test"));
        let encoder = registry
            .start_with_hooks(
                config,
                host.manage_request(check_stopped),
                EncoderSelection::Auto,
                hooks,
            )
            .unwrap();
        encoder
            .activate(host.manage_session(check_stopped))
            .unwrap();
        encoder
    }

    #[test]
    fn check_gets_delayed_keyframe_when_capture_has_no_new_frame() {
        let (encoder, _) = running_test_encoder();
        let mut captured = Some(EncoderFrame::Cpu(CpuFrame {
            width: 16,
            height: 16,
            format: PixelFormat::Rgba8,
            sequence: 7,
            timestamp_ns: 125,
            color: None,
            bytes: vec![0; 16 * 16 * 4],
            planes: vec![CpuPlane {
                offset: 0,
                stride: 64,
            }],
        }));
        let output = check_keyframe(&encoder, |_| Ok(captured.take())).unwrap();
        assert_eq!((output[0].sequence, output[0].timestamp_ns), (7, 125));
    }

    #[test]
    fn legacy_fractional_tuning_warns_with_the_actual_outcome() {
        use vibeshine_sdk::logging::Diagnostic;

        let warnings = Arc::new(std::sync::Mutex::new(Vec::new()));
        let logger = Logger::with_diagnostics({
            let warnings = warnings.clone();
            move |event| {
                if let Diagnostic::Warning(warning) = event {
                    warnings.lock().unwrap().push(warning.clone());
                }
                Err(std::io::Error::other("test sink unavailable"))
            }
        });
        assert_eq!(
            tuning_entry_with_logger(("qp", &serde_json::json!(20.5)), &logger),
            None
        );
        assert_eq!(
            tuning_entry_with_logger(
                ("rtx_hdr_peak_brightness", &serde_json::json!(1000.5)),
                &logger
            ),
            Some(("rtx_hdr_peak_brightness".into(), TuningValue::Integer(1001)))
        );
        let warnings = warnings.lock().unwrap();
        assert_eq!(warnings.len(), 2);
        assert!(warnings[0].reason.contains("qp"));
        assert!(warnings[0].outcome.contains("omitted"));
        assert!(warnings[1].reason.contains("rtx_hdr_peak_brightness"));
        assert!(warnings[1].outcome.contains("rounds"));
    }

    #[test]
    fn session_preferences_only_reorder_automatic_standard_codec_candidates() {
        let path = crate::tests::Database::new();
        let db = Database::open(&path.0).unwrap();
        let module = EncoderModule::open(&db).unwrap();
        let mut registry = EncoderRegistry::default();
        registry.add(
            "test",
            Arc::new(TestProvider::default()),
            diagnostic_logger("test"),
        );
        let host = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(8).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        let select = |codec, preference| {
            let config = module
                .check_config(codec, 320, 180, FrameKind::Cpu(PixelFormat::Rgba8))
                .unwrap();
            module
                .start_with_preference(
                    &registry,
                    config,
                    &mut host.manage_request(|_| panic!("a preference cannot reject the request")),
                    Some(preference),
                    |_| EncoderHooks::default(),
                )
                .unwrap()
                .selected()
                .unwrap()
        };
        assert_eq!(select(Codec::H264, "test/software"), "test/software");
        assert_eq!(select(Codec::H264, "absent"), "test/custom");
        assert_eq!(select(Codec::PyroWave, "test/software"), "test/custom");
        module
            .config
            .save(&serde_json::json!({"encoder": "software"}), false, None)
            .unwrap();
        assert_eq!(select(Codec::H264, "test/custom"), "test/software");
    }

    #[test]
    fn a_new_session_reads_committed_backend_and_tuning_through_the_sdk() {
        let mut nonce = [0; 16];
        aws_lc_rs::rand::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(data_encoding::HEXLOWER.encode(&nonce));
        let db = Database::open(&path).unwrap();
        let first_reader = EncoderModule::open(&db).unwrap();
        let second_reader = EncoderModule::open(&db).unwrap();
        let provider = Arc::new(TestProvider::default());
        let mut registry = EncoderRegistry::default();
        registry.add("test", provider.clone(), diagnostic_logger("test"));
        let host = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(8).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        let config = first_reader
            .check_config(Codec::H264, 320, 180, FrameKind::Cpu(PixelFormat::Rgba8))
            .unwrap();
        assert_eq!(
            first_reader.pyrowave_policy().unwrap(),
            PyroWavePolicy {
                enabled: true,
                critical_fec_percentage: 20,
            },
        );
        let first = first_reader
            .start(
                &registry,
                config.clone(),
                &mut host.manage_request(|_| panic!("unexpected denial")),
            )
            .unwrap();
        second_reader
            .config
            .save(
                &serde_json::json!({
                    "encoder":"software", "sw_preset":"ultrafast",
                    "nvenc_preset":"4", "vk_tune":"1", "vk_rc_mode":"2", "qp":20.0,
                    "rtx_hdr": true, "rtx_hdr_peak_brightness": 1200.0,
                    "force_video_header_replace": true,
                    "pyrowave": false, "pyrowave_critical_fec_percentage": 37.0
                }),
                false,
                None,
            )
            .unwrap();
        assert!(
            second_reader
                .config
                .save(&serde_json::json!({"qp": 20.5}), false, None,)
                .is_err()
        );
        assert!(
            second_reader
                .config
                .save(&serde_json::json!({"nvenc_preset": "4.5"}), false, None,)
                .is_err()
        );
        assert!(
            second_reader
                .config
                .save(
                    &serde_json::json!({"rtx_hdr_peak_brightness": 1000.5}),
                    false,
                    None,
                )
                .is_err()
        );
        assert_eq!(
            first_reader.pyrowave_policy().unwrap(),
            PyroWavePolicy {
                enabled: false,
                critical_fec_percentage: 37,
            },
        );
        let pyrowave = first_reader
            .check_config(
                Codec::PyroWave,
                320,
                180,
                FrameKind::Cpu(PixelFormat::Rgba8),
            )
            .unwrap()
            .pyrowave
            .unwrap();
        assert_eq!(pyrowave.critical_fec_percentage, 37);
        let second = first_reader
            .start(
                &registry,
                config,
                &mut host.manage_request(|_| panic!("unexpected denial")),
            )
            .unwrap();
        assert_eq!(first.selected().unwrap(), "test/custom");
        assert_eq!(second.selected().unwrap(), "test/software");
        let opened = provider.opened.lock().unwrap();
        assert_eq!(
            opened[0].tuning["sw_preset"],
            TuningValue::Text("superfast".into())
        );
        assert_eq!(
            opened[1].tuning["sw_preset"],
            TuningValue::Text("ultrafast".into())
        );
        assert_eq!(opened[0].tuning["rtx_hdr"], TuningValue::Bool(false));
        assert_eq!(opened[1].tuning["rtx_hdr"], TuningValue::Bool(true));
        assert_eq!(opened[1].tuning["qp"], TuningValue::Integer(20));
        assert_eq!(opened[1].tuning["nvenc_preset"], TuningValue::Integer(4));
        assert_eq!(opened[1].tuning["vk_tune"], TuningValue::Integer(1));
        assert_eq!(opened[1].tuning["vk_rc_mode"], TuningValue::Integer(2));
        assert_eq!(
            opened[1].tuning["force_video_header_replace"],
            TuningValue::Bool(true)
        );
        assert_eq!(
            opened[1].tuning["rtx_hdr_peak_brightness"],
            TuningValue::Integer(1200)
        );
        drop(opened);
        for eligible in [false, true] {
            assert_eq!(
                first_reader.refresh_rtx_hdr(&first, eligible).unwrap(),
                ControlResult::Applied
            );
        }
        let base = RtxHdrSettings {
            peak_brightness: 1200,
            ..Default::default()
        };
        assert_eq!(
            *provider.controls.lock().unwrap(),
            [
                EncoderControl::SetRtxHdr(base),
                EncoderControl::SetRtxHdr(RtxHdrSettings {
                    enabled: true,
                    ..base
                }),
            ]
        );
        drop((first, second, first_reader, second_reader, db));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn committed_bitrate_ceiling_preserves_startup_and_live_rate_semantics() {
        let mut nonce = [0; 16];
        aws_lc_rs::rand::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(data_encoding::HEXLOWER.encode(&nonce));
        let db = Database::open(&path).unwrap();
        let module = EncoderModule::open(&db).unwrap();
        let ffmpeg = Arc::new(TestProvider {
            reopen_on_bitrate: true,
            ..Default::default()
        });
        let native = Arc::new(TestProvider::default());
        let mut registry = EncoderRegistry::default();
        registry.add(
            "test-native",
            native.clone(),
            diagnostic_logger("test-native"),
        );
        registry.add(
            FFMPEG_PROVIDER,
            ffmpeg.clone(),
            diagnostic_logger(FFMPEG_PROVIDER),
        );
        let host = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(8).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        let save = |encoder: &str, max_bitrate| {
            module
                .config
                .save(
                    &serde_json::json!({ "encoder": encoder, "max_bitrate": max_bitrate }),
                    false,
                    None,
                )
                .unwrap();
        };
        let open = |codec| {
            let config = module
                .check_config(codec, 320, 180, FrameKind::Cpu(PixelFormat::Rgba8))
                .unwrap();
            module
                .start(
                    &registry,
                    config,
                    &mut host.manage_request(|_| panic!("unexpected denial")),
                )
                .unwrap()
        };

        save("vibeshine.encode/software", 4000);
        let software = open(Codec::H264);
        assert_eq!(software.selected().unwrap(), "vibeshine.encode/software");
        assert_eq!(
            software
                .control(EncoderControl::SetBitrate(3_000_000))
                .unwrap(),
            ControlResult::Applied
        );
        assert_eq!(
            software
                .control(EncoderControl::SetBitrate(7_000_000))
                .unwrap(),
            ControlResult::Applied
        );
        let opened = ffmpeg.opened.lock().unwrap();
        assert_eq!(
            opened
                .iter()
                .map(|config| config.bitrate_bps)
                .collect::<Vec<_>>(),
            [4_000_000, 3_000_000, 4_000_000]
        );
        assert_eq!(*ffmpeg.probed.lock().unwrap(), *opened);
        drop(opened);

        save("test-native/custom", 4000);
        let hardware = open(Codec::H264);
        assert_eq!(hardware.selected().unwrap(), "test-native/custom");
        let pyrowave = open(Codec::PyroWave);
        assert_eq!(pyrowave.selected().unwrap(), "test-native/custom");
        let opened = native.opened.lock().unwrap();
        assert_eq!(opened[0].bitrate_bps, 6_000_000);
        assert_eq!(opened[1].bitrate_bps, 40_000_000);
        assert_eq!(opened[1].pyrowave.unwrap().wire_bitrate_bps, 50_000_000);
        drop(opened);
        for encoder in [&hardware, &pyrowave] {
            assert_eq!(
                encoder
                    .control(EncoderControl::SetBitrate(7_000_000))
                    .unwrap(),
                ControlResult::Applied
            );
        }
        assert_eq!(
            *native.controls.lock().unwrap(),
            [
                EncoderControl::SetBitrate(4_000_000),
                EncoderControl::SetBitrate(4_000_000)
            ]
        );
        save("vibeshine.encode/software", 0);
        let unlimited = open(Codec::H264);
        assert_eq!(
            ffmpeg.opened.lock().unwrap().last().unwrap().bitrate_bps,
            6_000_000
        );

        drop((software, hardware, pyrowave, unlimited, module, db));
        std::fs::remove_file(path).unwrap();
    }
}
