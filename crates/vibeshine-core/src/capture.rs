//! Session adapter for the built-in Linux Virtual Screen capture plugin.
//! Open errors and per-frame errors belong to the caller's source selection
//! policy. This layer has no admission, transport or termination capability.
use crate::{CapturePlugins, Error};
use serde_json::{Value, json};
use std::{
    fmt, io,
    path::Path,
    sync::{Arc, Mutex, MutexGuard, TryLockError},
    time::{Duration, Instant},
};
use vibeshine::encoder::EncoderVideo;
use vibeshine::stream_layers::{CaptureLayer, LayerError, VideoLayer};
pub use vibeshine_display_engine::capture::{
    FrameColor, FramePlane, VirtualFrame, VirtualScreenSource,
};
use vibeshine_display_engine::capture::{
    VirtualScreenCapture,
    settings::{MODULE_ID, driver_dependency, schema, selected_source},
};
use vibeshine_module_state::interfaces::CaptureDiagnostics;
use vibeshine_module_state::{
    PluginSettings,
    operation::{Builder, Operation},
};
use vibeshine_sdk::{
    encoder::{AccessUnit, EncoderFrame},
    lifecycle::ProviderContext,
    logging::{FailureAction, Logger, Warning},
    settings::Reader,
    stream::{CaptureHooks, CaptureProvider, ProviderResult, VideoProvider},
};

/// Plugins receive the host's pinned source when their factory opens.
pub type CapturePluginsBuilder = Builder<(), Option<VirtualFrame>, VirtualScreenSource>;
pub(crate) type Acquisition = Operation<(), Option<VirtualFrame>, VirtualScreenSource>;

/// Host registration shared across sessions. Each open pins a new source,
/// broker connection and hook stack to the capture worker for that session.
#[derive(Clone)]
pub struct VirtualScreenModule {
    settings: Reader,
    registry: PluginSettings,
    check_in_progress: Arc<Mutex<()>>,
    diagnostics: CaptureDiagnostics,
    acquisition: Option<Arc<Acquisition>>,
}

enum CaptureSelection {
    Saved(Option<u64>),
    Pinned(VirtualScreenSource),
}

impl VirtualScreenModule {
    pub(crate) fn set_acquisition(&mut self, operation: Acquisition) {
        self.acquisition = Some(Arc::new(operation));
    }

    pub fn register(settings: &PluginSettings) -> Result<Self, Error> {
        Ok(Self {
            settings: settings.register_builtin(MODULE_ID, schema())?,
            registry: settings.clone(),
            check_in_progress: Arc::default(),
            diagnostics: CaptureDiagnostics::stderr(),
            acquisition: None,
        })
    }

    /// Install host-approved native hooks on the provider thread. Each hook
    /// wraps one acquisition and sees its result before ownership passes to video.
    /// Supply an operator-owned configuration to install signed observers around
    /// the underlying acquisition. A native hook can use the context for cleanup.
    pub fn start<O: Send + 'static>(
        &self,
        video: &VideoLayer<VirtualFrame, O>,
        observers: Option<&Path>,
        configure: impl FnOnce(&ProviderContext, VirtualScreenSource, &mut CaptureHooks<VirtualFrame>)
        + Send
        + 'static,
    ) -> Result<CaptureLayer<O>, LayerError> {
        self.start_native(
            video,
            observers,
            CaptureSelection::Saved(None),
            configure,
            std::convert::identity,
        )
    }

    pub(crate) fn session_source(&self) -> Result<VirtualScreenSource, LayerError> {
        read_source(&self.settings, None, &self.diagnostics.logger(MODULE_ID))
            .map_err(|error| LayerError::Provider("capture", error.into()))
    }

    pub(crate) fn start_pinned(
        &self,
        source: VirtualScreenSource,
        video: &VideoLayer<VirtualFrame, VirtualFrame>,
        observers: Option<&Path>,
        bound: crate::moonlight::extensions::Bindings,
    ) -> Result<CaptureLayer<VirtualFrame>, LayerError> {
        self.start_native(
            video,
            observers,
            CaptureSelection::Pinned(source),
            move |context, _, hooks| hooks.append(bound.capture(context)),
            std::convert::identity,
        )
    }

    /// Hand the configured Virtual Screen's owned DMA-BUF leases directly to a
    /// negotiated encoder. The encoder retains each lease until its final read.
    pub fn start_encoder(
        &self,
        encoder: &EncoderVideo,
        observers: Option<&Path>,
        configure: impl FnOnce(&ProviderContext, VirtualScreenSource, &mut CaptureHooks<VirtualFrame>)
        + Send
        + 'static,
    ) -> Result<CaptureLayer<Vec<AccessUnit>>, LayerError> {
        self.start_native(
            encoder.video(),
            observers,
            CaptureSelection::Saved(None),
            configure,
            EncoderFrame::DmaBuf,
        )
    }

    fn start_native<F: Send + 'static, O: Send + 'static>(
        &self,
        video: &VideoLayer<F, O>,
        observers: Option<&Path>,
        selection: CaptureSelection,
        configure: impl FnOnce(&ProviderContext, VirtualScreenSource, &mut CaptureHooks<VirtualFrame>)
        + Send
        + 'static,
        map: impl FnMut(VirtualFrame) -> F + Send + 'static,
    ) -> Result<CaptureLayer<O>, LayerError> {
        let observers = observers.map(Path::to_owned);
        let registry = self.registry.clone();
        let diagnostics = self.diagnostics.clone();
        self.start_with_provider(
            video,
            selection,
            move |ctx, source, hooks| {
                configure(ctx, source, hooks);
                if let Some(config) = observers {
                    CapturePlugins::load_configured(&config, &diagnostics, Some(&registry))
                        .append(hooks, source);
                }
            },
            |source, ctx| {
                let logger = ctx.logger().clone();
                open_pinned_broker(
                    vibeshine::drivers::inspect(&driver_dependency().id),
                    &logger,
                    || VirtualScreenCapture::open(source, logger.clone()),
                )
            },
            map,
        )
    }

    fn start_with_provider<F, O, C>(
        &self,
        video: &VideoLayer<F, O>,
        selection: CaptureSelection,
        configure: impl FnOnce(&ProviderContext, VirtualScreenSource, &mut CaptureHooks<VirtualFrame>)
        + Send
        + 'static,
        open: impl FnOnce(VirtualScreenSource, &ProviderContext) -> ProviderResult<C> + Send + 'static,
        map: impl FnMut(VirtualFrame) -> F + Send + 'static,
    ) -> Result<CaptureLayer<O>, LayerError>
    where
        F: Send + 'static,
        O: Send + 'static,
        C: CaptureProvider<Frame = VirtualFrame> + 'static,
    {
        let Some(acquisition) = self.acquisition.clone() else {
            return self.start_resolved(video, selection, configure, open, map);
        };
        self.start_resolved(
            video,
            selection,
            configure,
            move |source, ctx| {
                // Keep cancellation and device claims on the capture worker.
                // An alternate selection must not initialize the real broker.
                acquisition
                    .open_capture_for(&source, |_| open(source, ctx))
                    // Keep the typed broker denial used by route_failure.
                    .map_err(|failure| failure.into_cause())
            },
            map,
        )
    }

    fn start_resolved<F, O, C>(
        &self,
        video: &VideoLayer<F, O>,
        selection: CaptureSelection,
        configure: impl FnOnce(&ProviderContext, VirtualScreenSource, &mut CaptureHooks<VirtualFrame>)
        + Send
        + 'static,
        open: impl FnOnce(VirtualScreenSource, &ProviderContext) -> ProviderResult<C> + Send + 'static,
        map: impl FnMut(VirtualFrame) -> F + Send + 'static,
    ) -> Result<CaptureLayer<O>, LayerError>
    where
        F: Send + 'static,
        O: Send + 'static,
        C: CaptureProvider<Frame = VirtualFrame>,
    {
        let settings = self.settings.clone();
        CaptureLayer::start_with_context_mapped(
            self.diagnostics.logger(MODULE_ID),
            move |ctx| {
                vibeshine_priority::raise_current_thread();
                let source = match selection {
                    CaptureSelection::Saved(revision) => {
                        read_source(&settings, revision, ctx.logger())?
                    }
                    CaptureSelection::Pinned(source) => source,
                };
                let provider = open(source, &ctx)?;
                let mut hooks = CaptureHooks::default();
                configure(&ctx, source, &mut hooks);
                Ok(hooks.wrap(provider))
            },
            video,
            map,
        )
    }

    /// Exercise the same acquisition, hooks and downstream frame handoff as an
    /// embedding session. The diagnostic releases each lease without mapping it.
    pub fn check(&self, observers: Option<&Path>) -> Result<Value, Error> {
        self.check_saved(observers, None)
    }

    pub(crate) fn check_saved(
        &self,
        observers: Option<&Path>,
        revision: Option<u64>,
    ) -> Result<Value, Error> {
        let logger = self.diagnostics.logger(MODULE_ID);
        let _exclusive = self.begin_check("virtual_screen.check")?;
        let video = VideoLayer::start_with_context(
            vibeshine_module_state::diagnostic_logger("video"),
            |_| Ok(FrameInspector),
        )?;
        // This diagnostic checks the named virtual screen itself, even if
        // the stream currently selects a different capture implementation.
        let mut hardware = self.clone();
        hardware.acquisition = None;
        let capture = hardware.start_native(
            &video,
            observers,
            CaptureSelection::Saved(revision),
            |_, _, _| {},
            std::convert::identity,
        )?;
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(metadata) = capture.request_frame()?.wait()? {
                return Ok(metadata);
            }
            if Instant::now() >= deadline {
                let _ = logger.log_warning(
                    "The capture check timed out",
                    "The provider could not acquire a fresh leased frame within two seconds",
                    "The check ends without a frame. Check that the output is presenting and retry.",
                );
                return Err(CheckFailure::NoPresentation.into());
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }

    pub(crate) fn begin_check(&self, operation: &str) -> Result<MutexGuard<'_, ()>, CheckFailure> {
        match self.check_in_progress.try_lock() {
            Ok(guard) => Ok(guard),
            Err(TryLockError::Poisoned(error)) => Ok(error.into_inner()),
            Err(TryLockError::WouldBlock) => {
                let _ = self.diagnostics.logger(MODULE_ID).record_warning(
                    Warning::new(
                        "Could not start the Virtual Screen check",
                        "Another capture or encode check is already running",
                        "This check cannot start. Retry after the current check completes.",
                    )
                    .for_operation(operation, FailureAction::FailOperation),
                );
                Err(CheckFailure::Busy)
            }
        }
    }
}

fn open_pinned_broker<T>(
    driver: vibeshine::drivers::Finding,
    logger: &Logger,
    open: impl FnOnce() -> ProviderResult<T>,
) -> ProviderResult<T> {
    // The broker verifies the exact leased connector from its own process.
    // The host's driver catalog can have a different view of sysfs.
    if driver.state != vibeshine::drivers::State::Ready {
        let _ = logger.log_warning(
            "The host could not verify the Virtual Screen driver",
            driver.detail,
            "The capture broker will check the pinned output directly",
        );
    }
    open()
}

fn read_source(
    settings: &Reader,
    revision: Option<u64>,
    logger: &Logger,
) -> Result<VirtualScreenSource, vibeshine_sdk::settings::Error> {
    settings
        .snapshot()
        .and_then(|snapshot| {
            if revision.is_some_and(|seen| seen != snapshot.revision) {
                return Err(vibeshine_sdk::settings::Error::Conflict);
            }
            selected_source(&snapshot)
        })
        .inspect_err(|error| {
            let (reason, outcome) = if *error == vibeshine_sdk::settings::Error::Conflict {
                (
                    "The source settings changed after the editor read them",
                    "Reload the saved settings before checking the selected output.",
                )
            } else {
                (
                    "The committed Virtual Screen settings could not be read or validated",
                    "Capture of this source is unavailable until its settings can be read.",
                )
            };
            let _ = logger.log_warning(
                "Could not select the virtual capture source",
                reason,
                outcome,
            );
        })
}

#[derive(Debug, PartialEq)]
pub(crate) enum CheckFailure {
    Busy,
    NoPresentation,
}

impl fmt::Display for CheckFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Busy => "A capture check is already running.",
            Self::NoPresentation => "No fresh frame could be acquired within two seconds. Check that the selected virtual output is presenting and retry.",
        })
    }
}

impl std::error::Error for CheckFailure {}

/// Report verified failure classes to the console. Detailed diagnostics stay
/// with the corresponding provider or broker in the operator log.
pub(crate) fn check_message(error: &Error) -> (&'static str, String) {
    let cause = match error.downcast_ref::<LayerError>() {
        Some(LayerError::Provider("capture", cause)) => cause.as_ref(),
        _ => error.as_ref(),
    };
    if let Some(failure) = cause.downcast_ref::<CheckFailure>() {
        let status = if *failure == CheckFailure::Busy {
            "409 Conflict"
        } else {
            "503 Service Unavailable"
        };
        return (status, failure.to_string());
    }
    if let Some(settings) = cause.downcast_ref::<vibeshine_sdk::settings::Error>() {
        if *settings == vibeshine_sdk::settings::Error::Conflict {
            return (
                "409 Conflict",
                "The saved Virtual Screen settings changed. Reload them before checking capture."
                    .into(),
            );
        }
        return ("503 Service Unavailable", "The saved Virtual Screen settings could not be read. Review and save the source selection.".into());
    }
    let message = match cause.downcast_ref::<io::Error>().map(io::Error::kind) {
        Some(io::ErrorKind::PermissionDenied) => {
            "The capture broker denied access. Check the service UID and its lease on the selected virtual connector."
        }
        Some(io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
            "The capture broker or selected virtual output is unavailable. Check the capture socket and display pool."
        }
        Some(io::ErrorKind::NotConnected) => {
            "The selected virtual output has no active scanout. Enable it in the graphical session and retry."
        }
        Some(io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
            "The capture broker did not respond in time. Check its service log and try again."
        }
        Some(io::ErrorKind::Unsupported) => {
            "The active driver or framebuffer layout cannot supply a leased frame for this output."
        }
        _ => "Capture could not complete. Check the Virtual Screen provider and broker logs.",
    };
    ("503 Service Unavailable", message.into())
}

struct FrameInspector;

impl VideoProvider<VirtualFrame> for FrameInspector {
    type Output = Value;

    fn encode(
        &mut self,
        frame: VirtualFrame,
        decision: &mut vibeshine_sdk::outcome::Decision,
    ) -> ProviderResult<Option<Value>> {
        *decision = vibeshine_sdk::outcome::Decision::fulfilled();
        Ok(Some(json!({
            "width": frame.width,
            "height": frame.height,
            "fourcc": frame.fourcc,
            "modifier": format!("{:#x}", frame.modifier),
            "sequence": frame.sequence,
            "timestampNs": frame.timestamp_ns,
            "planes": frame.planes.len(),
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::sync::{Arc, Mutex};
    use vibeshine_module_state::Database;
    use vibeshine_sdk::stream::CaptureProvider;

    struct Source {
        connector: u32,
        trace: Arc<Mutex<Vec<&'static str>>>,
    }

    impl CaptureProvider for Source {
        type Frame = VirtualFrame;

        fn capture(
            &mut self,
            decision: &mut vibeshine_sdk::outcome::Decision,
        ) -> ProviderResult<Option<VirtualFrame>> {
            self.trace.lock().unwrap().push("capture");
            let (fd, _) = UnixStream::pair()?;
            *decision = vibeshine_sdk::outcome::Decision::fulfilled();
            Ok(Some(VirtualFrame {
                width: 1920,
                height: 1080,
                sequence: self.connector.into(),
                timestamp_ns: 123,
                fourcc: u32::from_le_bytes(*b"XR24"),
                modifier: 0,
                color: FrameColor::Srgb,
                gamma_lut: None,
                planes: vec![FramePlane {
                    dma_buf: fd.into(),
                    acquire_fence: None,
                    offset: 0,
                    pitch: 7680,
                }],
            }))
        }
    }

    #[test]
    fn inconclusive_driver_inspection_still_opens_the_pinned_broker() {
        use vibeshine::drivers::{Finding, State};
        use vibeshine_sdk::logging::Diagnostic;

        let (_database, pairing) = crate::tests::moonlight_pairing_fixture();
        let mut capture = pairing.virtual_screen().clone();
        let (send, recorded) = std::sync::mpsc::channel();
        capture.diagnostics =
            CaptureDiagnostics::with_sink(Logger::with_diagnostics(move |event| {
                let _ = send.send(event.clone());
                Ok(())
            }));
        let video = VideoLayer::start(|| Ok(FrameInspector)).unwrap();
        let source = VirtualScreenSource {
            connector: 4,
            card: Some(2),
        };
        for state in [State::Unavailable, State::Inactive] {
            let layer = capture
                .start_with_provider(
                    &video,
                    CaptureSelection::Pinned(source),
                    |_, _, _| {},
                    move |pinned, context| {
                        open_pinned_broker(
                            Finding {
                                state,
                                detail: "The managed display pool could not be read",
                                version: None,
                            },
                            context.logger(),
                            || {
                                assert_eq!(pinned, source);
                                Ok(Source {
                                    connector: pinned.connector,
                                    trace: Arc::default(),
                                })
                            },
                        )
                    },
                    std::convert::identity,
                )
                .unwrap();
            let frame = layer.request_frame().unwrap().wait().unwrap().unwrap();
            assert_eq!(frame["sequence"], source.connector);
            let Diagnostic::Warning(warning) =
                recorded.recv_timeout(Duration::from_secs(1)).unwrap()
            else {
                panic!("expected a driver inspection warning");
            };
            assert!(warning.reason.contains("could not be read"));
            assert!(warning.outcome.contains("check the pinned output directly"));
        }
    }

    #[test]
    fn a_concurrent_capture_check_warns_and_returns_conflict() {
        use std::sync::mpsc;
        use vibeshine_sdk::logging::{Diagnostic, Logger};

        let mut nonce = [0; 16];
        aws_lc_rs::rand::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(data_encoding::HEXLOWER.encode(&nonce));
        let registry = PluginSettings::new(Database::open(&path).unwrap());
        let mut module = VirtualScreenModule::register(&registry).unwrap();
        let (send, pending) = mpsc::channel();
        module.diagnostics =
            CaptureDiagnostics::with_sink(Logger::with_diagnostics(move |event| {
                send.send(event.clone()).unwrap();
                Ok(())
            }));

        let _running = module.check_in_progress.lock().unwrap();
        let error = module.check_saved(None, None).unwrap_err();
        assert_eq!(check_message(&error).0, "409 Conflict");
        let Diagnostic::Warning(warning) = pending.recv_timeout(Duration::from_secs(1)).unwrap()
        else {
            panic!("expected a check refusal warning");
        };
        assert_eq!(warning.operation, "virtual_screen.check");
        assert_eq!(warning.action, FailureAction::FailOperation);
        assert!(warning.reason.contains("already running"));
        assert!(warning.outcome.contains("Retry after the current check"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn virtual_screen_session_lifecycle() {
        use vibeshine_sdk::lifecycle::contract::{self, Fixture};
        struct Capture(Fixture);
        impl CaptureProvider for Capture {
            type Frame = VirtualFrame;
            fn cleanup(&mut self) -> vibeshine_sdk::lifecycle::CleanupResult {
                self.0.cleanup()
            }
            fn capture(
                &mut self,
                decision: &mut vibeshine_sdk::outcome::Decision,
            ) -> ProviderResult<Option<VirtualFrame>> {
                self.0.operate()?;
                *decision = vibeshine_sdk::outcome::Decision::fulfilled();
                Ok(None)
            }
        }
        let mut nonce = [0; 16];
        aws_lc_rs::rand::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(data_encoding::HEXLOWER.encode(&nonce));
        let registry = PluginSettings::new(Database::open(&path).unwrap());
        let mut module = VirtualScreenModule::register(&registry).unwrap();
        let video = VideoLayer::start(|| Ok(FrameInspector)).unwrap();
        contract::verify(Duration::from_millis(500), |fixture| {
            module.diagnostics = CaptureDiagnostics::with_sink(fixture.logger());
            let capture = module
                .start_with_provider(
                    &video,
                    CaptureSelection::Saved(None),
                    |_, _, _| {},
                    move |_, ctx| {
                        fixture.prepare_with_cleanup_hook(ctx)?;
                        fixture.start()?;
                        Ok(Capture(fixture))
                    },
                    std::convert::identity,
                )
                .map_err(|e| e.to_string())?;
            capture
                .request_frame()
                .and_then(|r| r.wait())
                .map(|_| ())
                .map_err(|e| e.to_string())
        });
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn managed_capture_preserves_typed_broker_results_for_route_policy() {
        use vibeshine_display_engine::capture::CaptureDenial;
        let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
        let pairing = Arc::into_inner(pairing)
            .unwrap()
            .with_capture_plugins(|_| Ok(()))
            .unwrap();
        let video = VideoLayer::start(|| Ok(FrameInspector)).unwrap();
        for denial in [CaptureDenial::NoLease, CaptureDenial::GrantDenied] {
            let start = pairing.virtual_screen().start_with_provider(
                &video,
                CaptureSelection::Pinned(VirtualScreenSource {
                    connector: 1,
                    card: None,
                }),
                |_, _, _| {},
                move |_, _| Err::<Source, _>(io::Error::from(denial).into()),
                std::convert::identity,
            );
            let Err(LayerError::Provider("capture", cause)) = start else {
                panic!("expected a typed capture error");
            };
            assert_eq!(
                cause
                    .downcast_ref::<io::Error>()
                    .and_then(io::Error::get_ref)
                    .and_then(|e| e.downcast_ref::<CaptureDenial>()),
                Some(&denial)
            );
        }
    }

    #[test]
    fn capture_plugins_keep_the_pinned_source_and_existing_handoff() {
        use vibeshine_module_state::operation::{self, Next};
        use vibeshine_sdk::outcome::Decision;
        let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
        let opens = Arc::new(Mutex::new(Vec::new()));
        let trace = Arc::new(Mutex::new(Vec::new()));
        let pairing = Arc::into_inner(pairing)
            .unwrap()
            .with_capture_plugins(|builder| {
                let trace = trace.clone();
                let opened = opens.clone();
                builder.replace_for(
                    "fixture.source",
                    "Other source",
                    [],
                    move |_, ctx, source| {
                        opened.lock().unwrap().push(("replacement", *source));
                        Ok(operation::capture(
                            ctx,
                            Source {
                                connector: source.connector + 100,
                                trace: trace.clone(),
                            },
                        ))
                    },
                )?;
                builder.decorate_for("fixture.overlay", "Overlay", [], |_, _, source| {
                    let connector = source.connector;
                    Ok(
                        move |input: &mut (),
                              next: Next<'_, (), Option<VirtualFrame>>,
                              _: &mut Decision| {
                            let mut frame = next.call(input)?;
                            if let Some(frame) = &mut frame {
                                frame.sequence += u64::from(connector);
                            }
                            Ok(frame)
                        },
                    )
                })
            })
            .unwrap();
        let video = VideoLayer::start(|| Ok(FrameInspector)).unwrap();
        let start = |source| {
            let opens = opens.clone();
            let trace = trace.clone();
            let observer = trace.clone();
            pairing
                .virtual_screen()
                .start_with_provider(
                    &video,
                    CaptureSelection::Pinned(source),
                    move |_, _, hooks| {
                        hooks.push(move |(), next, _| {
                            observer.lock().unwrap().push("before");
                            let result = next.call(());
                            observer.lock().unwrap().push("after");
                            result
                        })
                    },
                    move |source, _| {
                        opens.lock().unwrap().push(("owner", source));
                        Ok(Source {
                            connector: source.connector,
                            trace,
                        })
                    },
                    std::convert::identity,
                )
                .unwrap()
        };
        let a = VirtualScreenSource {
            connector: 4,
            card: Some(2),
        };
        let b = VirtualScreenSource {
            connector: 9,
            card: Some(1),
        };
        let m = pairing.plugin_manager();
        let original = start(a);
        m.set_enabled(
            "fixture.overlay",
            m.snapshot("fixture.overlay").unwrap().revision,
            true,
        )
        .unwrap();
        let wrapped = start(a);
        let select = |id: &str| {
            m.save(
                "capture.acquire",
                m.snapshot("capture.acquire").unwrap().revision,
                [("provider".into(), id.into())].into(),
            )
            .unwrap()
        };
        select("fixture.source");
        let alternate = start(b);
        select("capture.acquire");
        let restored = start(b);
        assert_eq!(
            *opens.lock().unwrap(),
            [("owner", a), ("owner", a), ("replacement", b), ("owner", b)]
        );
        for (layer, expected) in [
            (&original, 4),
            (&wrapped, 8),
            (&alternate, 118),
            (&restored, 18),
        ] {
            let frame = layer.request_frame().unwrap().wait().unwrap().unwrap();
            assert_eq!(frame["sequence"], expected);
            assert_eq!(frame["planes"], 1);
        }
        assert_eq!(
            *trace.lock().unwrap(),
            ["before", "capture", "after"].repeat(4)
        );
    }

    #[test]
    fn session_pins_web_settings_and_runs_hooks_before_video_handoff() {
        let mut nonce = [0; 16];
        aws_lc_rs::rand::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(data_encoding::HEXLOWER.encode(&nonce));
        let registry = PluginSettings::new(Database::open(&path).unwrap());
        let module = VirtualScreenModule::register(&registry).unwrap();
        let video = VideoLayer::start(|| Ok(FrameInspector)).unwrap();
        let trace = Arc::new(Mutex::new(Vec::new()));
        let start = |module: &VirtualScreenModule| {
            let observe = trace.clone();
            let source_trace = trace.clone();
            module
                .start_with_provider(
                    &video,
                    CaptureSelection::Saved(None),
                    move |_, _, hooks| {
                        hooks.push(move |(), next, _decision| {
                            observe.lock().unwrap().push("before");
                            let result = next.call(());
                            observe.lock().unwrap().push("after");
                            result
                        })
                    },
                    move |source, _| {
                        Ok(Source {
                            connector: source.connector,
                            trace: source_trace,
                        })
                    },
                    std::convert::identity,
                )
                .unwrap()
        };
        let first = start(&module);
        let seen = module.settings.snapshot().unwrap();
        registry
            .save(
                MODULE_ID,
                seen.revision,
                [("connector".into(), json!(2))].into(),
            )
            .unwrap();
        let reopened = PluginSettings::new(Database::open(&path).unwrap());
        let second = start(&VirtualScreenModule::register(&reopened).unwrap());
        let read =
            |layer: &CaptureLayer<Value>| layer.request_frame().unwrap().wait().unwrap().unwrap();
        assert_eq!(read(&first)["sequence"], 1);
        assert_eq!(read(&second)["sequence"], 2);
        assert_eq!(
            *trace.lock().unwrap(),
            ["before", "capture", "after", "before", "capture", "after"]
        );
        std::fs::remove_file(path).unwrap();
    }
}
