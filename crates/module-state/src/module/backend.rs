use crate::{
    Database, Error, PluginSettings, VerifiedModule,
    interfaces::{CaptureDiagnostics, EncoderDevice, WorkerAccount, worker_outcome_logger},
    permissions::{Activation, check_launch},
};
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;
pub(crate) use platform::spawn;
#[cfg(target_os = "linux")]
use std::{
    net::Shutdown,
    os::unix::net::UnixStream,
    process::{Child, ChildStdin, ChildStdout, Stdio},
};
#[cfg(all(target_os = "linux", test))]
use std::{path::Path, process::Command};
#[cfg(target_os = "linux")]
#[path = "media.rs"]
mod media;
#[cfg(windows)]
use std::io::{PipeReader as ChildStdout, PipeWriter as ChildStdin};
use std::{
    io::BufReader,
    process::ExitStatus,
    sync::mpsc::{self, Receiver, Sender},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use vibeshine::plugin_cleanup::{CLEANUP_GRACE, warn_within};
use vibeshine_sdk::interfaces::Services;
use vibeshine_sdk::lifecycle::{CleanupFailure, ResourceClaim, ResourceReuse};
#[cfg(all(test, target_os = "linux"))]
use vibeshine_sdk::logging::worker::forward;
use vibeshine_sdk::logging::{Logger, worker::forward_with_stages};
use vibeshine_sdk::outcome::{Violation, report_violation};
use vibeshine_sdk::state::{ProtectedStateStore, worker};
use vibeshine_sdk::trace::{Outcome, Trace};
#[cfg(windows)]
use vibeshine_worker_windows::Child;

#[derive(Default)]
pub(crate) struct Resources<'a> {
    pub activation: Option<Activation>,
    pub network: Option<vibeshine::PluginNetwork>,
    pub encoder: Option<&'a EncoderDevice>,
    /// Dedicated frame processor grant. Never inferred from the encoder grant.
    #[cfg(target_os = "linux")]
    pub processor: Option<&'a std::path::Path>,
    /// Separate from the GPU grant. Only an approved encoder session receives it.
    #[cfg(target_os = "linux")]
    pub encoder_channel: Option<&'a UnixStream>,
    pub settings: Option<std::sync::Arc<dyn worker::SettingsRegistration>>,
    pub services: Option<std::sync::Arc<dyn Services>>,
    pub state: Option<std::sync::Arc<dyn vibeshine_sdk::state::StateStore>>,
    pub observer_error_replies: bool,
    pub stdio_settings: bool,
}

type Reap = (Child, ResourceClaim, Vec<(&'static str, JoinHandle<()>)>);

pub(crate) struct WorkerProcess {
    pub(crate) trace: Trace,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    owner: Option<Owner>,
    watch: Option<Watch>,
}

// Exactly one party can take this instance for retirement. Moving Child and
// its claim together keeps a late revocation from touching a replacement.
struct Owner {
    #[cfg(target_os = "linux")]
    channels: Vec<(&'static str, UnixStream, JoinHandle<()>)>,
    #[cfg(windows)]
    channels: Vec<(&'static str, JoinHandle<()>)>,
    child: Child,
    #[cfg(target_os = "linux")]
    media_revocation: Option<media::Revocation>,
    claim: ResourceClaim,
    reaper: Sender<Reap>,
    finished: Receiver<()>,
    logger: Logger,
}

struct Watch {
    activation: Activation,
    owner: Arc<Mutex<Option<Owner>>>,
}

impl Watch {
    // Start supervision before spawning a worker or transferring any grants.
    // A failed launch drops this slot and the background reader stops.
    fn start(activation: Activation, trace: Trace) -> std::io::Result<Self> {
        let watch = Self {
            activation: activation.clone(),
            owner: Arc::new(Mutex::new(None)),
        };
        let pending = Arc::downgrade(&watch.owner);
        // Query the durable policy only on this thread, never while holding
        // the ownership lock. Local decisions also close broker gates directly.
        thread::Builder::new()
            .name("plugin-permissions".into())
            .spawn(move || {
                while pending.strong_count() != 0 {
                    let revoked = !activation.refresh();
                    let Some(slot) = pending.upgrade() else { break };
                    let retired = {
                        let mut current = slot.lock().unwrap_or_else(|e| e.into_inner());
                        // A dead provider may still have a published endpoint.
                        // Retire its claim even if nobody calls it again.
                        if revoked
                            || current
                                .as_mut()
                                .is_some_and(|o| matches!(o.child.try_wait(), Ok(Some(_))))
                        {
                            activation.stop();
                            current.take()
                        } else {
                            None
                        }
                    };
                    drop(slot);
                    if let Some(owner) = retired {
                        owner.retire_by(&trace, !revoked, Instant::now() + CLEANUP_GRACE, revoked);
                        break;
                    }
                    if revoked {
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            })?;
        Ok(watch)
    }
}

fn cleanup_warning(logger: &Logger, reason: impl Into<String>) {
    CleanupFailure::new(reason).warn(
        logger,
        "Worker cleanup was incomplete",
        "The host continues teardown and may start another provider.",
    );
}

// Linux ties --die-with-parent to the spawning thread. A transient setup
// thread can hand a live provider to a different session owner. Spawn on
// the reaper itself so the sandbox stays tied to its full host lifetime.
// Collect the process before waiting for any stalled diagnostic channel.
fn start_reaper(
    log: Logger,
    diagnostics: JoinHandle<()>,
    spawn: impl FnOnce() -> std::io::Result<Child> + Send + 'static,
) -> std::io::Result<(Child, Sender<Reap>, Receiver<()>)> {
    let (started, child) = mpsc::sync_channel(0);
    let (reaper, retiring) = mpsc::channel::<Reap>();
    let (done, finished) = mpsc::channel();
    thread::Builder::new()
        .name("plugin-reaper".into())
        .spawn(move || {
            if let Err(mpsc::SendError(result)) = started.send(spawn()) {
                if let Ok(mut child) = result {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return;
            }
            if let Ok((mut child, claim, channels)) = retiring.recv() {
                match child.wait() {
                    Ok(_) => claim.confirm_release(),
                    Err(e) => cleanup_warning(
                        &log,
                        format!("Reaping the worker process failed ({})", e.kind()),
                    ),
                }
                if diagnostics.join().is_err() {
                    cleanup_warning(
                        &log,
                        "The worker diagnostic thread panicked during teardown",
                    );
                }
                for (name, channel) in channels {
                    if channel.join().is_err() {
                        cleanup_warning(
                            &log,
                            format!("The worker {name} channel thread panicked during teardown"),
                        );
                    }
                }
            }
            let _ = done.send(());
        })?;
    let child = child
        .recv()
        .map_err(|_| std::io::Error::other("Worker owner stopped during startup"))??;
    Ok((child, reaper, finished))
}

fn exit_by(child: &mut Child, deadline: Instant) -> std::io::Result<Option<ExitStatus>> {
    loop {
        if let Some(exit) = child.try_wait()? {
            return Ok(Some(exit));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        thread::sleep(remaining.min(Duration::from_millis(2)));
    }
}

impl WorkerProcess {
    /// Some is an observed process exit. Cleanup faults are diagnostics only.
    fn retire(&mut self, report_exit: bool) -> Option<ExitStatus> {
        self.retire_by(report_exit, Instant::now() + CLEANUP_GRACE)
    }

    pub(crate) fn retire_by(&mut self, report_exit: bool, deadline: Instant) -> Option<ExitStatus> {
        let revoked = !self.active();
        drop(self.stdin.take());
        drop(self.stdout.take());
        let owner = if let Some(watch) = self.watch.take() {
            watch.activation.stop();
            watch.owner.lock().unwrap_or_else(|e| e.into_inner()).take()
        } else {
            self.owner.take()
        }?;
        owner.retire_by(&self.trace, report_exit && !revoked, deadline, revoked)
    }

    pub(crate) fn confirm(&self) {
        if let Some(watch) = &self.watch {
            watch.activation.confirm();
        }
    }
    pub(crate) fn active(&self) -> bool {
        self.owner.is_some()
            || self
                .watch
                .as_ref()
                .is_some_and(|watch| watch.activation.active())
    }

    pub(crate) fn activation(&self) -> Option<Activation> {
        self.watch.as_ref().map(|watch| watch.activation.clone())
    }

    #[cfg(target_os = "linux")]
    fn new(trace: Trace, mut owner: Owner) -> Self {
        Self {
            trace,
            stdin: owner.child.stdin.take(),
            stdout: owner.child.stdout.take(),
            owner: Some(owner),
            watch: None,
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn test_child(child: Child) -> Self {
        let logger = Logger::stderr("test worker");
        let (child, reaper, finished) =
            start_reaper(logger.clone(), thread::spawn(|| {}), move || Ok(child)).unwrap();
        Self::new(
            Trace::default(),
            Owner {
                child,
                channels: Vec::new(),
                media_revocation: None,
                claim: ResourceReuse::Independent.claim(&logger).unwrap(),
                reaper,
                finished,
                logger,
            },
        )
    }
}

impl Owner {
    fn retire_by(
        mut self,
        trace: &Trace,
        report_exit: bool,
        deadline: Instant,
        revoked: bool,
    ) -> Option<ExitStatus> {
        let mut child = self.child;
        let retiring = trace.action(
            "worker.cleanup",
            deadline.saturating_duration_since(Instant::now()),
        );
        let _scope = retiring.enter();
        #[cfg(target_os = "linux")]
        let media_error = self
            .media_revocation
            .take()
            .and_then(|revoke| revoke.revoke());
        // Reserve the tail of the same budget for diagnostics and reaping.
        let exit_deadline = deadline - Duration::from_millis(25);
        let warn = |reason: String| {
            warn_within(
                &self.logger,
                reason,
                "Worker cleanup was incomplete",
                "The host continues teardown and may start another provider.",
                deadline.saturating_duration_since(Instant::now()),
            )
        };
        if revoked {
            // The exact child has not been reaped or handed to anyone else.
            if let Err(e) = child.kill() {
                warn(format!("Stopping the revoked worker failed ({})", e.kind()));
            }
            warn_within(
                &self.logger,
                "The activation is no longer approved or its policy could not be verified",
                "Worker permissions withdrawn",
                "This worker is retiring. Independent routes remain available.",
                Duration::ZERO,
            );
        }
        #[cfg(windows)]
        let channels = std::mem::take(&mut self.channels);
        #[cfg(target_os = "linux")]
        let channels = self
            .channels
            .drain(..)
            .map(|(name, socket, thread)| {
                if let Err(e) = socket.shutdown(Shutdown::Both)
                    && e.kind() != std::io::ErrorKind::NotConnected
                {
                    warn(format!(
                        "Closing the worker {name} channel failed ({})",
                        e.kind()
                    ));
                }
                (name, thread)
            })
            .collect();
        #[cfg(target_os = "linux")]
        if let Some(kind) = media_error {
            warn(format!("Revoking worker media sockets failed ({kind})"));
        }
        let observed = exit_by(&mut child, exit_deadline)
            .map_err(|e| format!("Checking worker exit failed ({})", e.kind()))
            .and_then(|exit| {
                exit.ok_or_else(|| {
                    "The worker did not exit within its shutdown deadline".to_owned()
                })
            });
        let exit = match observed {
            Ok(exit) => Some(exit),
            Err(reason) => {
                if let Err(e) = child.kill() {
                    warn(format!("Stopping the worker failed ({})", e.kind()));
                }
                warn(reason);
                // Reap a promptly killed process even if its diagnostic sink is stalled.
                // The reaper retains ownership if the kernel needs longer.
                if let Err(e) = exit_by(&mut child, deadline) {
                    warn(format!(
                        "Checking the stopped process failed ({})",
                        e.kind()
                    ));
                }
                None
            }
        };
        // The dedicated reaper owns the final wait, independently of diagnostics
        // and channel joins, even after our deadline.
        if self.reaper.send((child, self.claim, channels)).is_err() {
            warn("The worker reaper exited prematurely".into());
        } else if self
            .finished
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .is_err()
            && exit.is_some()
        {
            warn("The worker exited but its host channels did not finish within the shutdown deadline".into());
        }
        if report_exit
            && let Some(status) = exit
            && !status.success()
        {
            warn(format!("The retiring provider exited with {status}"));
        }
        retiring.finish(if exit.is_some() {
            Outcome::Completed
        } else {
            Outcome::TimedOut
        });
        exit
    }
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        self.retire(true);
    }
}

pub(crate) fn run(
    module: &VerifiedModule,
    db: &Database,
    protected: Option<&dyn ProtectedStateStore>,
    services: Option<&dyn Services>,
    account: WorkerAccount,
    mut resources: Resources<'_>,
    activation: Option<Activation>,
) -> Result<(), Error> {
    // Stdio and the optional private channel belong to the same worker instance.
    check_launch(module, activation.as_ref())?;
    let allowed = |name| activation.as_ref().is_none_or(|a| a.allows_worker(name));
    let settings = if allowed("settings") {
        Some(match &resources.settings {
            Some(registration) => registration.clone(),
            None => Arc::new(PluginSettings::for_worker(db, module)?),
        })
    } else {
        None
    };
    let store = allowed("state").then(|| db.worker_store(module));
    let host = worker::Broker {
        ordinary: store
            .as_ref()
            .map(|s| s as &dyn vibeshine_sdk::state::StateStore),
        protected: protected.filter(|_| allowed("protected")),
        services,
        settings: settings.as_deref(),
    };
    resources.stdio_settings = true;
    resources.activation = activation.clone();
    #[cfg(target_os = "linux")]
    let mut process = spawn(module, account, resources, Stdio::piped(), Stdio::piped())?;
    #[cfg(windows)]
    let mut process = platform::spawn_piped(module, account, resources)?;
    let running = process.trace.action("worker.run", Duration::from_secs(1));
    let _scope = running.enter();
    let operation_logger =
        || worker_outcome_logger(module.owner(), &crate::diagnostic_logger(module.owner()));
    let reported = host
        .serve_run_while(
            process.stdout.take().unwrap(),
            process.stdin.take().unwrap(),
            || {
                activation.as_ref().is_none_or(|a| {
                    a.confirm();
                    a.active()
                })
            },
        )
        .inspect_err(|error| {
            let logger = operation_logger();
            if let Some(violation) = error.get_ref().and_then(|e| e.downcast_ref::<Violation>()) {
                report_violation(
                    &logger,
                    "worker.run",
                    violation.0,
                    "The host cannot confirm the worker operation.",
                );
            } else {
                let _ = logger.log_warning(
                    "Lost the worker operation channel",
                    &format!("The state exchange failed ({})", error.kind()),
                    "The host cannot confirm the worker operation.",
                );
            }
        })?;
    let Some(completion) = reported else {
        process.retire(false);
        report_violation(
            &operation_logger(),
            "worker.run",
            "The worker exited without a completion record",
            "The host cannot confirm the worker operation.",
        );
        return Err("The isolated worker did not confirm its operation result".into());
    };
    let checked = completion.decision.check_result(completion.result);
    running.finish(if completion.result && checked.is_ok() {
        Outcome::Completed
    } else {
        Outcome::Failed
    });
    process.retire(completion.result && checked.is_ok());
    if let Err(reason) = checked {
        report_violation(
            &operation_logger(),
            "worker.run",
            reason,
            if completion.result {
                "The host cannot confirm the worker operation."
            } else {
                "The host keeps the worker's reported failure."
            },
        );
    }
    if completion.result {
        checked.map_err(|reason| Violation(reason).into())
    } else {
        Err(super::WorkerOperationFailure {
            explanation: checked
                .ok()
                .and_then(|()| completion.decision.explanation().cloned()),
        }
        .into())
    }
}

fn prepare(
    module: &VerifiedModule,
    resources: &mut Resources<'_>,
) -> Result<Option<Activation>, Error> {
    let activation = resources.activation.take();
    check_launch(module, activation.as_ref())?;
    #[cfg(target_os = "linux")]
    if resources.processor.is_some()
        && (resources.encoder.is_some()
            || resources.encoder_channel.is_some()
            || !activation.as_ref().is_some_and(|a| {
                !a.is_admin() && a.allows_worker(vibeshine_sdk::frame_processor::OPERATION)
            }))
    {
        return Err("Missing or conflicting processor device grant".into());
    }
    if let Some(approval) = &activation {
        if approval.is_native()
            && (resources.stdio_settings
                || resources.observer_error_replies
                || resources.encoder.is_some()
                || resources.network.is_some())
        {
            return Err(
                "native Root approval is valid only for an interface provider or layer".into(),
            );
        }
        if !approval.allows_worker("network") {
            resources.network = None;
        }
        if !approval.allows_worker("encoder") {
            resources.encoder = None;
            #[cfg(target_os = "linux")]
            {
                resources.encoder_channel = None;
            }
        }
        if !approval.allows_worker("state") {
            resources.state = None;
        }
        if !approval.allows_worker("settings") {
            resources.settings = None;
        }
        if resources.observer_error_replies && !approval.allows_worker("observe") {
            return Err("The worker does not have a capture observer grant".into());
        }
    }
    Ok(activation)
}

fn start(
    module: &VerifiedModule,
    observer: bool,
    trace: Trace,
    activation: Option<Activation>,
    host: impl std::io::Read + Send + 'static,
    launch: impl FnOnce() -> std::io::Result<Child> + Send + 'static,
) -> Result<(WorkerProcess, Option<Watch>), Error> {
    let logger = if observer {
        CaptureDiagnostics::stderr().logger(module.owner())
    } else {
        crate::diagnostic_logger(module.owner())
    };
    let log = logger.clone();
    let stage_trace = trace.clone();
    // Forward diagnostics during graceful exit, independently of process reaping.
    let diagnostics_thread = thread::Builder::new()
        .name("plugin-log".into())
        .spawn(move || {
            let forwarded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                forward_with_stages(BufReader::new(host), &log, |name, omitted| {
                    stage_trace.worker_stage(name, omitted)
                })
            }));
            match forwarded {
                // A worker can exit without consuming an optional descriptor.
                // Unix then reports reset on the shared diagnostic socket after its last record.
                Ok(Ok(())) => (),
                Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionReset => (),
                Ok(Err(e)) => cleanup_warning(
                    &log,
                    format!("Reading worker diagnostics failed ({})", e.kind()),
                ),
                Err(_) => cleanup_warning(&log, "The worker diagnostic reader panicked"),
            }
        })?;
    let watch = activation
        .clone()
        .map(|approved| Watch::start(approved, trace.clone()))
        .transpose()
        .inspect_err(|error| {
            let _ = logger.log_warning(
                "Could not supervise worker permissions",
                &format!("The policy watcher could not start ({})", error.kind()),
                "This worker will not launch. Other providers remain available.",
            );
        })?;
    let key = format!("worker:{}", module.owner());
    let reuse = match module.reuse {
        crate::module::manifest::WorkerReuse::Independent => ResourceReuse::Shared(key),
        crate::module::manifest::WorkerReuse::AfterProcessExit => ResourceReuse::AfterRelease(key),
    };
    let claim = reuse
        .claim(&logger)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::WouldBlock, error))?;
    if let Err(error) = check_launch(module, activation.as_ref()) {
        claim.confirm_release();
        return Err(error);
    }
    let permit = activation.clone();
    let (child, reaper, finished) =
        match start_reaper(logger.clone(), diagnostics_thread, move || {
            if permit.as_ref().is_some_and(|a| !a.active()) {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            launch()
        }) {
            Ok(owner) => owner,
            Err(error) => {
                // No process ever received the reserved resources.
                claim.confirm_release();
                return Err(error.into());
            }
        };

    let owner = Owner {
        child,
        #[cfg(target_os = "linux")]
        media_revocation: None,
        channels: Vec::new(),
        claim,
        reaper,
        finished,
        logger,
    };
    #[cfg(target_os = "linux")]
    let process = WorkerProcess::new(trace, owner);
    #[cfg(windows)]
    let process = WorkerProcess {
        trace,
        owner: Some(owner),
        watch: None,
        stdin: None,
        stdout: None,
    };
    Ok((process, watch))
}
fn supervise(mut process: WorkerProcess, watch: Option<Watch>) -> Result<WorkerProcess, Error> {
    if let Some(watch) = watch {
        // Revocation during startup can invalidate the grant before there is
        // an owner to take. In that case Drop immediately retires this child.
        *watch.owner.lock().unwrap_or_else(|e| e.into_inner()) = process.owner.take();
        process.watch = Some(watch);
        if !process.active() {
            return Err("Worker approval was withdrawn during startup".into());
        }
    }
    Ok(process)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::sync::Condvar;
    use vibeshine_sdk::logging::{Failure, FailureAction};

    #[test]
    fn final_handoff_reaps_an_exited_child_while_diagnostic_sink_is_blocked() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (entered, blocked) = mpsc::channel();
        let logger = Logger::new({
            let gate = gate.clone();
            move |_| {
                let _ = entered.send(());
                let (lock, wake) = &*gate;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = wake.wait(released).unwrap();
                }
                Ok(())
            }
        });
        let event = Failure::new("cleanup", FailureAction::Degrade, "test warning");
        let mut wire = serde_json::to_vec(&event).unwrap();
        wire.push(b'\n');
        let diagnostic_log = logger.clone();
        let diagnostics = thread::spawn(move || {
            forward(BufReader::new(wire.as_slice()), &diagnostic_log).unwrap();
        });
        blocked.recv_timeout(Duration::from_secs(2)).unwrap();
        let claim = ResourceReuse::Independent.claim(&logger).unwrap();
        let (child, reaper, finished) =
            start_reaper(logger, diagnostics, || Command::new("/bin/true").spawn()).unwrap();
        let proc_path = format!("/proc/{}/stat", child.id());
        let deadline = Instant::now() + Duration::from_secs(2);
        // Confirm the child has exited without collecting it with try_wait.
        loop {
            let stat = std::fs::read_to_string(&proc_path).unwrap();
            if stat.rsplit_once(") ").unwrap().1.starts_with('Z') {
                break;
            }
            assert!(Instant::now() < deadline, "child did not exit");
            thread::sleep(Duration::from_millis(2));
        }
        reaper.send((child, claim, Vec::new())).unwrap();
        while Path::new(&proc_path).exists() {
            assert!(Instant::now() < deadline, "child was not reaped");
            thread::sleep(Duration::from_millis(2));
        }
        assert!(
            finished.try_recv().is_err(),
            "diagnostic sink should still be blocked"
        );
        let (lock, wake) = &*gate;
        *lock.lock().unwrap() = true;
        wake.notify_one();
        finished.recv_timeout(Duration::from_secs(2)).unwrap();
    }
}
