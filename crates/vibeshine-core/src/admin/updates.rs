//! The console and the host timer share one queue. No network or package I/O
//! runs on a listener, a stream thread, or while holding the status mutex.
use super::{Pairing, auth::now, wire::Fault};
use crate::{Error, https};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use vibeshine::NetworkHost;
use vibeshine_module_state::{
    Database, diagnostic_logger, read_regular_file,
    updates::{BUNDLE_ID, MAX_RELEASE, Package, PermissionRequired, Release},
};
use vibeshine_sdk::state::config::ConfigRecord;

const FIRST_CHECK: u64 = 120;
const INTERVAL: u64 = 6 * 60 * 60;

#[derive(Clone, Copy, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    #[default]
    Off,
    Check,
    Download,
    Install,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    revision: u64,
    mode: Mode,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Action {
    Check,
    Download,
    Install,
}

#[derive(Clone, Copy, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
enum Phase {
    Check,
    Download {
        received: usize,
        size: Option<usize>,
    },
    Verify,
    Install,
}

// A scheduled install can spend most of its time checking or downloading.
// Report the actual step and the position in this job's fixed package list.
#[derive(Serialize)]
struct Progress {
    #[serde(skip)]
    action: Action,
    #[serde(skip)]
    id: String,
    #[serde(flatten)]
    phase: Phase,
    position: usize,
    total: usize,
}

#[derive(Default)]
pub(super) struct Notices {
    pub available: usize,
    pub failed: bool,
    pub restart: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Command {
    action: Action,
    id: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    id: String,
    #[serde(skip)]
    package: Option<Package>,
    installed: Option<String>,
    #[serde(skip)]
    candidate: Option<Release>,
    downloaded: bool,
    checked: bool,
    restart_required: bool,
    error: Option<&'static str>,
}

impl Entry {
    fn new(id: &str, source: Result<Option<Package>, Error>) -> Self {
        let mut entry = Self {
            id: id.to_string(),
            package: None,
            installed: None,
            candidate: None,
            downloaded: false,
            checked: false,
            restart_required: false,
            error: None,
        };
        match source {
            Ok(Some(package)) => {
                entry.installed = package.verified_version().ok();
                if entry.installed.is_none() {
                    entry.fail("installed");
                } else {
                    match package.downloaded() {
                        Ok(candidate) => {
                            entry.downloaded = candidate.is_some();
                            entry.candidate = candidate;
                        }
                        Err(_) => entry.fail("cache"),
                    }
                }
                entry.package = Some(package);
            }
            Ok(None) => (),
            Err(_) => entry.fail("configuration"),
        }
        entry
    }

    fn fail(&mut self, code: &'static str) {
        self.error = Some(code);
        let reason = match code {
            "configuration" => "The package configuration or publisher key is invalid or ambiguous",
            "installed" => "The installed release record failed verification",
            "cache" => "The downloaded package failed verification",
            "repository" => {
                "The release metadata could not be retrieved from the configured repository"
            }
            "metadata" => {
                "The release metadata did not match the pinned publisher, module and target"
            }
            "download" => "The repository did not return the requested artifact",
            "stage" => {
                "The artifact failed verification or could not be written to the package directory"
            }
            "permissions" => {
                "The worker lacks operator approval for this deployment. The verified update remains staged"
            }
            "install" => "The verified download changed or could not be selected for installation",
            _ => "The update worker stopped unexpectedly",
        };
        let operation = match &self.package {
            Some(package) => format!("Update for {} did not complete", package.id()),
            None => "Plugin update did not complete".to_string(),
        };
        let _ = diagnostic_logger("package-updates").log_warning(
            &operation,
            reason,
            "This package was skipped. Running plugins and other updates can continue.",
        );
    }

    fn run(
        &mut self,
        host: &NetworkHost,
        db: &Database,
        check: bool,
        action: Action,
        progress: impl Fn(Phase),
    ) -> Result<(), &'static str> {
        let package = self.package.as_ref().ok_or("configuration")?;
        self.error = None;
        self.installed = package.verified_version().ok();
        if self.installed.is_none() {
            self.candidate = None;
            self.downloaded = false;
            self.restart_required = false;
            return Err("installed");
        }
        if check {
            // An offline check may keep a verified local download, but cannot
            // install it automatically or repeat an unverified offer.
            self.candidate = package.downloaded().ok().flatten();
            self.downloaded = self.candidate.is_some();
            self.checked = false;
            let bytes =
                fetch(host, package, "latest.json", MAX_RELEASE, None).map_err(|_| "repository")?;
            let release = package.verify_release(&bytes).map_err(|_| "metadata")?;
            self.checked = true;
            if !package.newer(&release).map_err(|_| "installed")? {
                self.candidate = None;
                self.downloaded = false;
                return Ok(());
            }
            self.downloaded = self.candidate.as_ref() == Some(&release);
            self.candidate = Some(release);
        } else {
            self.downloaded = self.candidate.is_some()
                && package
                    .downloaded()
                    .is_ok_and(|cached| cached == self.candidate);
        }
        let Some(release) = self.candidate.as_ref() else {
            return Ok(());
        };
        if action == Action::Check {
            return Ok(());
        }
        if !self.downloaded {
            progress(Phase::Download {
                received: 0,
                size: None,
            });
            let bytes = fetch(
                host,
                package,
                &release.filename(),
                package.limit(),
                Some(&|received, size| {
                    progress(Phase::Download {
                        received,
                        size: Some(size),
                    })
                }),
            )
            .map_err(|_| "download")?;
            progress(Phase::Verify);
            package.stage(release, bytes).map_err(|_| "stage")?;
            self.downloaded = true;
        }
        let held = |error: Error| {
            if error.is::<PermissionRequired>() {
                "permissions"
            } else {
                "install"
            }
        };
        if action == Action::Install {
            progress(Phase::Install);
            package.install_with_policy(release, db).map_err(held)?;
            self.installed = Some(release.version().into());
            self.restart_required = true;
            self.candidate = None;
            self.downloaded = false;
        } else {
            package.review_download(release, db).map_err(held)?;
        }
        Ok(())
    }
}

fn fetch(
    host: &NetworkHost,
    package: &Package,
    file: &str,
    limit: usize,
    progress: Option<&dyn Fn(usize, usize)>,
) -> Result<Vec<u8>, Error> {
    let source = package.repository();
    let suffix = format!("{}/{file}", package.target());
    if Path::new(source).is_absolute() {
        return Ok(read_regular_file(&Path::new(source).join(suffix), limit)?);
    }
    let url = source
        .strip_prefix("https://")
        .ok_or("invalid repository")?
        .trim_end_matches('/');
    let (origin, base) = url.split_once('/').unwrap_or((url, ""));
    if origin.is_empty()
        || !origin
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c))
        || !base
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c))
    {
        return Err("invalid repository".into());
    }
    let path = if base.is_empty() {
        format!("/{suffix}")
    } else {
        format!("/{base}/{suffix}")
    };
    https::get(
        host,
        https::Request {
            owner: "package-updates",
            purpose: "Fetch signed plugin releases",
            origin,
            path: &path,
            accept: "application/octet-stream, application/json",
            limit,
            timeout: Duration::from_secs(120),
            progress,
        },
        Ok,
    )
    .map_err(|error| {
        // The broker reports only fixed diagnostics and host audit IDs.
        let _ = diagnostic_logger("package-updates").log_warning(
            "Package repository request failed",
            &error.to_string(),
            "The host did not retrieve the release file.",
        );
        error.into()
    })
}

struct State {
    entries: Vec<Entry>,
    discovery_failed: bool,
    progress: Option<Progress>,
    last_check: Option<u64>,
    next_check: u64,
}

impl State {
    fn enabled(&self) -> bool {
        self.entries.iter().any(|entry| entry.package.is_some())
    }

    #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
    fn discover(
        &mut self,
        path: &Path,
        result: Result<Vec<vibeshine_module_state::ConfiguredPackage>, Error>,
    ) {
        let Ok(packages) = result else {
            self.discovery_failed = true;
            let _ = diagnostic_logger("package-updates").log_warning(
                "Plugin inventory is incomplete",
                "The host could not read a worker configuration",
                "Plugins in that configuration are unavailable for updates.",
            );
            return;
        };
        for config in packages {
            let package = config.update_package(path.parent().unwrap_or(Path::new(".")));
            if let Some(existing) = self.entries.iter_mut().find(|entry| entry.id == config.id) {
                if package.as_ref().ok() != Some(&existing.package) {
                    // An ID alone cannot disambiguate two publishers or deployments.
                    existing.package = None;
                    existing.candidate = None;
                    existing.downloaded = false;
                    existing.fail("configuration");
                }
            } else {
                self.entries.push(Entry::new(&config.id, package));
            }
        }
    }
}

/// A process-wide queue shared across management listener rebinds.
#[derive(Clone)]
pub struct PackageUpdates {
    host: NetworkHost,
    db: Database,
    policy: Arc<ConfigRecord<Mode>>,
    state: Arc<Mutex<State>>,
}

impl PackageUpdates {
    pub fn new(
        pairing: &Pairing,
        host: NetworkHost,
        bundle: Option<&Path>,
        sessions: &[PathBuf],
        capture: Option<&Path>,
    ) -> Result<Self, Error> {
        let bundle = Entry::new(BUNDLE_ID, bundle.map(Package::bundle).transpose());
        let mut state = State {
            entries: vec![bundle],
            discovery_failed: false,
            progress: None,
            last_check: None,
            next_check: now() + FIRST_CHECK,
        };
        if state.entries[0].package.is_none() {
            state.entries[0].installed = Some(env!("CARGO_PKG_VERSION").into());
        }
        #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
        for path in sessions {
            state.discover(path, vibeshine_module_state::session_config::packages(path));
        }
        #[cfg(not(any(target_os = "linux", all(windows, target_arch = "x86_64"))))]
        let _ = sessions;
        #[cfg(target_os = "linux")]
        if let Some(path) = capture {
            state.discover(path, crate::capture_plugins::packages(path));
        }
        #[cfg(target_os = "linux")]
        if let Some(path) = pairing.encoder().playback_source() {
            state.discover(
                path,
                vibeshine_module_state::interfaces::SignedEncoderProvider::configured_package(path)
                    .map(|package| vec![package]),
            );
        }
        #[cfg(not(target_os = "linux"))]
        let _ = capture;
        Ok(Self {
            host,
            db: pairing.plugin_settings().database().clone(),
            policy: Arc::new(ConfigRecord::new(
                pairing.host.records.clone(),
                "packages/automatic-v1",
            )?),
            state: Arc::new(Mutex::new(state)),
        })
    }

    pub(super) fn notices(&self) -> Notices {
        self.state
            .lock()
            .map(|state| Notices {
                available: state
                    .entries
                    .iter()
                    .filter(|e| e.candidate.is_some())
                    .count(),
                failed: state.discovery_failed || state.entries.iter().any(|e| e.error.is_some()),
                restart: state.entries.iter().any(|e| e.restart_required),
            })
            .unwrap_or_default()
    }

    pub(super) fn status(&self) -> Result<Value, Fault> {
        let state = self.state.lock().map_err(|_| Fault::Unavailable)?;
        self.snapshot(&state)
    }

    fn snapshot(&self, state: &State) -> Result<Value, Fault> {
        let policy = self.policy.snapshot()?;
        let packages = state
            .entries
            .iter()
            .map(|entry| {
                let mut value = json!(entry);
                value["managed"] = json!(entry.package.is_some());
                if let Some(settings) = entry.package.as_ref().and_then(Package::settings_id) {
                    value["settingsId"] = json!(settings);
                }
                value["available"] = json!(entry.candidate.as_ref().map(Release::version));
                value
            })
            .collect::<Vec<_>>();
        Ok(json!({
            "mode": policy.value, "revision": policy.revision, "packages": packages,
            "discoveryFailed": state.discovery_failed,
            "busy": state.progress.as_ref().map(|job| job.action),
            "processing": state.progress.as_ref().map(|job| &job.id),
            "progress": state.progress,
            "lastCheck": state.last_check,
            "nextCheck": (state.enabled() && policy.value != Mode::Off).then_some(state.next_check),
        }))
    }

    pub(super) fn save(&self, body: Value) -> Result<Value, Fault> {
        let policy: Policy = serde_json::from_value(body).map_err(|_| Fault::Invalid)?;
        let mut state = self.state.lock().map_err(|_| Fault::Unavailable)?;
        if state.progress.is_some() {
            return Err(Fault::Conflict);
        }
        if policy.mode != Mode::Off && !state.enabled() {
            return Err(Fault::Invalid);
        }
        self.policy
            .update(Some(policy.revision), |_| Ok(policy.mode))?;
        state.next_check = now() + FIRST_CHECK;
        self.snapshot(&state)
    }

    pub(super) fn request(&self, body: Value) -> Result<Value, Fault> {
        let command: Command = serde_json::from_value(body).map_err(|_| Fault::Invalid)?;
        let mut state = self.state.lock().map_err(|_| Fault::Unavailable)?;
        self.start(&mut state, Some(command), now())?;
        // Acknowledge this job even when it runs entirely from the local cache.
        self.snapshot(&state)
    }

    /// Called from the distribution's existing one-minute service tick.
    pub fn tick(&self) {
        self.tick_at(now());
    }

    pub(crate) fn tick_at(&self, time: u64) {
        let scheduled = self
            .state
            .lock()
            .map_err(|_| Fault::Unavailable)
            .and_then(|mut state| self.start(&mut state, None, time));
        if scheduled.is_err() {
            let _ = diagnostic_logger("package-updates").log_warning(
                "Could not schedule automatic updates",
                "The update policy or task queue is unavailable",
                "The host will retry at a later service tick.",
            );
        }
    }

    fn start(&self, state: &mut State, manual: Option<Command>, time: u64) -> Result<(), Fault> {
        let (action, id, check) = if let Some(command) = manual {
            if state.progress.is_some() {
                return Err(Fault::Conflict);
            }
            (command.action, command.id, command.action == Action::Check)
        } else {
            if state.progress.is_some() || !state.enabled() || time < state.next_check {
                return Ok(());
            }
            let action = match self.policy.snapshot()?.value {
                Mode::Off => return Ok(()),
                Mode::Check => Action::Check,
                Mode::Download => Action::Download,
                Mode::Install => Action::Install,
            };
            (action, None, true)
        };
        let jobs: Vec<_> = state
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                entry.package.is_some()
                    && id.as_ref().is_none_or(|id| *id == entry.id)
                    && (check || entry.candidate.is_some())
            })
            .map(|(index, entry)| (index, entry.clone()))
            .collect();
        if jobs.is_empty() {
            return Err(Fault::Conflict);
        }
        let initial_phase = if check { Phase::Check } else { Phase::Verify };
        state.progress = Some(Progress {
            action,
            id: jobs[0].1.id.clone(),
            phase: initial_phase,
            position: 1,
            total: jobs.len(),
        });
        let queue = self.clone();
        std::thread::Builder::new()
            .name("package-updates".into())
            .spawn(move || {
                let mut jobs = jobs.into_iter().peekable();
                while let Some((index, mut entry)) = jobs.next() {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        entry.run(&queue.host, &queue.db, check, action, |phase| {
                            if let Ok(mut state) = queue.state.lock()
                                && let Some(progress) = &mut state.progress
                            {
                                progress.phase = phase;
                            }
                        })
                    }))
                    .unwrap_or(Err("worker"));
                    if let Err(code) = result {
                        entry.fail(code);
                    }
                    if let Ok(mut state) = queue.state.lock() {
                        state.entries[index] = entry;
                        if let (Some((_, next)), Some(progress)) =
                            (jobs.peek(), &mut state.progress)
                        {
                            progress.position += 1;
                            progress.id.clone_from(&next.id);
                            progress.phase = initial_phase;
                        }
                    }
                }
                if let Ok(mut state) = queue.state.lock() {
                    state.progress = None;
                    if check && id.is_none() {
                        let finished = now();
                        state.last_check = Some(finished);
                        state.next_check = finished + INTERVAL;
                    }
                }
            })
            .map_err(|_| {
                state.progress = None;
                Fault::Unavailable
            })?;
        Ok(())
    }
}
