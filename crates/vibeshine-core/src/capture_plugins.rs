//! Optional signed observers around the native Virtual Screen capture hook.

use serde::Deserialize;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};
use vibeshine_module_state::{
    ConfiguredPackage as Package, PluginSettings,
    interfaces::{CaptureDiagnostics, SessionInterfaces, WorkerAccount},
    read_regular_file,
};
use vibeshine_sdk::interfaces::capture_observer::{
    Color, Event, Frame, Observation, Outcome, Source,
};
use vibeshine_sdk::logging::{FailureAction, Logger, Warning};
use vibeshine_sdk::stream::{CaptureHooks, ProviderResult};
use vibeshine_display_engine::capture::{FrameColor, VirtualFrame, VirtualScreenSource};

use crate::Error;

const MAX_OBSERVERS: usize = 4;
const MAX_CONFIG: usize = 256 * 1024;
const PHASE_BUDGET: Duration = Duration::from_millis(2);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    worker_account: Option<WorkerAccount>,
    hooks: Vec<serde_json::Value>,
}

pub(crate) fn packages(path: &Path) -> Result<Vec<Package>, Error> {
    let config: Config = serde_json::from_slice(&read_regular_file(path, MAX_CONFIG)?)?;
    config
        .hooks
        .into_iter()
        .take(MAX_OBSERVERS)
        .map(|value| Ok(serde_json::from_value(value)?))
        .collect()
}

type ObserveHook = dyn FnMut(&Observation, Instant) -> io::Result<()> + Send;

struct Hook {
    module: String,
    observe: Box<ObserveHook>,
}

/// Approved isolated observers, owned by one capture provider instance.
pub struct CapturePlugins {
    hooks: Vec<Option<Hook>>,
}

impl CapturePlugins {
    /// Load the operator's pinned packages. Each unavailable observer warns and
    /// leaves native capture available.
    pub fn load(config: &Path, logger: Logger) -> Self {
        Self::load_configured(config, &CaptureDiagnostics::with_sink(logger), None)
    }

    /// Give each configured observer access to its own settings registration.
    pub fn load_with_settings(config: &Path, logger: Logger, settings: &PluginSettings) -> Self {
        Self::load_configured(
            config,
            &CaptureDiagnostics::with_sink(logger),
            Some(settings),
        )
    }

    /// Load using the capture layer's already-buffered diagnostic logger.
    pub(crate) fn load_configured(
        config: &Path,
        diagnostics: &CaptureDiagnostics,
        settings: Option<&PluginSettings>,
    ) -> Self {
        let logger = &diagnostics.logger("vibeshine-core");
        let mut result = Self { hooks: Vec::new() };
        let contents = match read_regular_file(config, MAX_CONFIG) {
            Ok(contents) => contents,
            Err(error) => {
                let reason = if error.kind() == io::ErrorKind::InvalidData {
                    "The observer configuration must be a regular file of at most 256 KiB".into()
                } else {
                    format!(
                        "The host could not read the observer configuration ({})",
                        error.kind()
                    )
                };
                warn(logger, "", &reason);
                return result;
            }
        };
        let Ok(Config {
            worker_account,
            hooks,
        }) = serde_json::from_slice(&contents)
        else {
            warn(
                logger,
                "",
                "The observer configuration has an invalid format",
            );
            return result;
        };
        if hooks.is_empty() {
            return result;
        }
        let Ok(mut registry) = SessionInterfaces::new(worker_account) else {
            warn(
                logger,
                "",
                "The host could not select an unprivileged worker account",
            );
            return result;
        };
        if let Some(settings) = settings {
            registry = registry.with_settings(settings.clone());
        }
        if hooks.len() > MAX_OBSERVERS {
            warn(
                logger,
                "",
                "Only the first four configured observers fit the capture timing budget",
            );
        }
        let directory = config.parent().unwrap_or(Path::new("."));
        for (index, package) in hooks.into_iter().take(MAX_OBSERVERS).enumerate() {
            let Ok(package) = serde_json::from_value::<Package>(package) else {
                warn(
                    logger,
                    "",
                    &format!(
                        "Configured observer package {} has an invalid format",
                        index + 1
                    ),
                );
                continue;
            };
            let Ok(module) = package.verify(directory) else {
                warn(
                    logger,
                    "",
                    &format!(
                        "The host could not read or verify configured observer package {}",
                        index + 1
                    ),
                );
                continue;
            };
            if result
                .hooks
                .iter()
                .flatten()
                .any(|hook| hook.module == package.id)
            {
                warn(
                    logger,
                    &package.id,
                    "This observer was already loaded for the session",
                );
                continue;
            }
            let module = match module.with_configured_drivers(package.drivers) {
                Ok(module) => module,
                Err(error) => {
                    warn(logger, &package.id, &error.to_string());
                    continue;
                }
            };
            let Ok(Some(launch)) =
                module.prepare_launch(settings.map(PluginSettings::database), logger)
            else {
                continue;
            };
            match registry.launch_capture_observer_with_diagnostics(launch, diagnostics) {
                Ok(mut observer) => result.hooks.push(Some(Hook {
                    module: package.id,
                    observe: Box::new(move |event, deadline| observer.observe(event, deadline)),
                })),
                Err(error) => {
                    let reason = match error.downcast_ref::<io::Error>() {
                        Some(error) => format!("The worker startup exchange failed ({})", error.kind()),
                        None => "The worker could not start with the approved capture observer interface".into(),
                    };
                    warn(logger, &package.id, &reason);
                }
            }
        }
        result
    }

    /// Install notifications around the single native operation. The first
    /// observer sees the before phase first and the after phase last.
    pub fn append(mut self, hooks: &mut CaptureHooks<VirtualFrame>, source: VirtualScreenSource) {
        if self.hooks.is_empty() {
            return;
        }
        let source = Source {
            card: source.card,
            connector: source.connector,
        };
        let mut attempt = 0u64;
        hooks.push_named("capture-observers", move |(), next, _decision| {
            attempt = attempt.wrapping_add(1);
            let mut event = Observation {
                attempt,
                source,
                event: Event::Before,
            };
            let active = self.hooks.iter().flatten().count();
            notify(self.hooks.iter_mut(), active, &event);
            let result = next.call(());
            event.event = Event::After(outcome(&result));
            let active = self.hooks.iter().flatten().count();
            notify(self.hooks.iter_mut().rev(), active, &event);
            result
        });
    }
}

fn outcome(result: &ProviderResult<Option<VirtualFrame>>) -> Outcome {
    match result {
        Ok(Some(frame)) => Outcome::Frame(Frame {
            width: frame.width,
            height: frame.height,
            fourcc: frame.fourcc,
            modifier: frame.modifier,
            sequence: frame.sequence,
            timestamp_ns: frame.timestamp_ns,
            color: match frame.color {
                FrameColor::Unknown => Color::Unknown,
                FrameColor::Srgb => Color::Srgb,
                FrameColor::Bt2020Pq(_) => Color::Bt2020Pq,
            },
        }),
        Ok(None) => Outcome::NoFrame,
        Err(_) => Outcome::Failed,
    }
}

fn notify<'a>(
    slots: impl Iterator<Item = &'a mut Option<Hook>>,
    active: usize,
    observation: &Observation,
) {
    if active == 0 {
        return;
    }
    let budget = PHASE_BUDGET / active as u32;
    for slot in slots {
        let Some(hook) = slot else { continue };
        if (hook.observe)(observation, Instant::now() + budget).is_err() {
            *slot = None;
        }
    }
}

fn warn(logger: &Logger, module: &str, reason: &str) {
    let mut summary = "Skipped a Virtual Screen capture observer".to_owned();
    if !module.is_empty() {
        summary.push(' ');
        summary.push_str(module);
    }
    let warning = Warning::new(
        &summary,
        reason,
        "Virtual Screen capture continues with the selected native source.",
    )
    .for_operation("virtual_screen.observe", FailureAction::Degrade);
    let _ = logger.record_warning(warning);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command, sync::mpsc, thread};
    use vibeshine_sdk::logging::Diagnostic;

    #[test]
    fn observer_stack_lifecycle_preserves_capture_result_and_retires_failed_notifications() {
        use std::sync::{Arc, Mutex};
        use vibeshine::stream_layers::{CaptureLayer, VideoLayer};
        use vibeshine_sdk::{
            lifecycle::{
                CleanupResult,
                contract::{self, Fixture},
            },
            stream::{CaptureProvider, VideoProvider},
        };
        struct Capture(Fixture);
        impl CaptureProvider for Capture {
            type Frame = VirtualFrame;
            fn capture(
                &mut self,
                decision: &mut vibeshine_sdk::outcome::Decision,
            ) -> ProviderResult<Option<VirtualFrame>> {
                self.0.operate()?;
                *decision = vibeshine_sdk::outcome::Decision::fulfilled();
                Ok(None)
            }
            fn cleanup(&mut self) -> CleanupResult {
                self.0.cleanup()
            }
        }
        struct Sink;
        impl VideoProvider<VirtualFrame> for Sink {
            type Output = ();
            fn encode(
                &mut self,
                _: VirtualFrame,
                decision: &mut vibeshine_sdk::outcome::Decision,
            ) -> ProviderResult<Option<()>> {
                *decision = vibeshine_sdk::outcome::Decision::fulfilled();
                Ok(Some(()))
            }
        }
        let video = VideoLayer::start(|| Ok(Sink)).unwrap();
        contract::verify(Duration::from_millis(500), |fixture| {
            let events = Arc::new(Mutex::new(Vec::new()));
            let observed = events.clone();
            let layer = CaptureLayer::start_with_context(
                fixture.logger(),
                move |ctx| {
                    fixture.prepare_with_cleanup_hook(&ctx)?;
                    fixture.start()?;
                    let mut hooks = CaptureHooks::default();
                    let plugins = CapturePlugins {
                        hooks: (0..3)
                            .map(|id| {
                                let events = observed.clone();
                                Some(Hook {
                                    module: format!("observer-{id}"),
                                    observe: Box::new(move |event, _| {
                                        events.lock().unwrap().push((id, event.event));
                                        // One observer fails locally. Native capture and the
                                        // independent observers still complete both phases.
                                        if id == 1 {
                                            Err(io::ErrorKind::BrokenPipe.into())
                                        } else {
                                            Ok(())
                                        }
                                    }),
                                })
                            })
                            .collect(),
                    };
                    plugins.append(
                        &mut hooks,
                        VirtualScreenSource {
                            card: None,
                            connector: 1,
                        },
                    );
                    Ok(hooks.wrap(Capture(fixture)))
                },
                &video,
            )
            .map_err(|error| error.to_string())?;
            let result = layer.request_frame().and_then(|pending| pending.wait());
            let after = if result.is_ok() {
                Outcome::NoFrame
            } else {
                Outcome::Failed
            };
            assert_eq!(
                *events.lock().unwrap(),
                vec![
                    (0, Event::Before),
                    (1, Event::Before),
                    (2, Event::Before),
                    (2, Event::After(after)),
                    (0, Event::After(after)),
                ]
            );
            result.map(|_| ()).map_err(|error| error.to_string())
        });
    }

    #[test]
    fn invalid_observer_configs_fall_back_even_when_the_sink_stalls() {
        let mut nonce = [0; 16];
        aws_lc_rs::rand::fill(&mut nonce).unwrap();
        let config = std::env::temp_dir().join(data_encoding::HEXLOWER.encode(&nonce));
        assert!(
            Command::new("mkfifo")
                .arg(&config)
                .status()
                .unwrap()
                .success()
        );

        let check = |config: &Path| {
            let (send, records) = mpsc::channel();
            let (release, released) = mpsc::channel::<()>();
            let released = std::sync::Mutex::new(released);
            let logger = Logger::with_diagnostics(move |record| {
                send.send(record.clone()).unwrap();
                let _ = released.lock().unwrap().recv();
                Ok(())
            });
            let (finish, finished) = mpsc::channel();
            let config_path = config.to_owned();
            let load = thread::spawn(move || {
                let observers = CapturePlugins::load(&config_path, logger);
                finish.send(observers.hooks.is_empty()).unwrap();
            });
            let record = records.recv_timeout(Duration::from_secs(1));
            let skipped = finished.recv_timeout(Duration::from_secs(1));
            drop(release);
            fs::remove_file(config).unwrap();
            assert!(skipped.expect("invalid observer configuration stalled startup"));
            load.join().unwrap();
            let Diagnostic::Warning(warning) = record.unwrap() else {
                panic!("expected an observer fallback warning");
            };
            assert!(warning.reason.contains("regular file of at most 256 KiB"));
            assert!(
                warning
                    .outcome
                    .contains("continues with the selected native source")
            );
        };
        check(&config);

        fs::File::create(&config)
            .unwrap()
            .set_len(MAX_CONFIG as u64 + 1)
            .unwrap();
        check(&config);
    }
}
