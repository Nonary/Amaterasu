//! Windows frame limiter providers and application-owned native state.
use crate::config::Settings;
use serde_json::{Map, Value};
#[cfg(windows)]
use std::time::Instant;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::Duration,
};
use vibeshine_sdk::{
    frame_limiter::{AutomaticPolicy, FrameRate},
    logging::{FailureAction, Logger, Warning},
    outcome::{Completion, Decision, report_violation},
};

#[cfg(windows)]
mod domain;
#[cfg(windows)]
mod nvapi;
mod nvcp;
#[cfg(windows)]
mod rtss;
#[cfg(windows)]
mod rtss_installation;
mod rtss_profile;
#[cfg(test)]
mod tests;

const OPERATION: &str = "frame_limiter.prepare";
const CONTINUE: &str = "The application continues without an Amaterasu frame limit";
const RETIRE: &str = "The application closes and limiter cleanup stays reserved for recovery";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Backend {
    Rtss,
    Nvcp,
}

impl Backend {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Rtss => "rtss",
            Self::Nvcp => "nvidia-control-panel",
        }
    }
}

#[derive(Clone)]
pub(crate) struct WindowsPolicy {
    enabled: bool,
    workload_budget: u8,
    workload_borrow: bool,
    automatic: bool,
    selection: String,
    fps: f64,
    sync: String,
    #[cfg(windows)]
    disable_vsync: bool,
    keep_rtss_running: bool,
    #[cfg(windows)]
    rtss_install_path: String,
}

impl WindowsPolicy {
    pub(crate) fn read(
        settings: &Settings,
        overrides: Option<&Map<String, Value>>,
    ) -> Option<Self> {
        let value = |key: &str| {
            overrides
                .and_then(|options| options.get(key))
                .filter(|value| is_application_option(key) && !value.is_null())
                .or_else(|| settings.option(key))
        };
        let text = |key| value(key).and_then(Value::as_str).unwrap_or_default();
        let enabled = |key| value(key).and_then(Value::as_bool) == Some(true);
        let selection = text("frame_limiter_provider");
        (selection != "none").then(|| Self {
            enabled: enabled("frame_limiter_enable"),
            workload_budget: settings
                .option("multiuser_gpu_budget")
                .and_then(Value::as_f64)
                .filter(|n| (10.0..=100.0).contains(n))
                .unwrap_or(60.)
                .round() as u8,
            workload_borrow: settings
                .option("multiuser_gpu_borrow")
                .and_then(Value::as_bool)
                == Some(true),
            automatic: matches!(
                text("frame_limiter_auto_virtual_framegen"),
                "enabled" | "vrr" | "legacy"
            ),
            selection: selection.into(),
            fps: value("frame_limiter_fps_limit")
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN),
            sync: text("rtss_frame_limit_type").into(),
            #[cfg(windows)]
            disable_vsync: enabled("frame_limiter_disable_vsync"),
            keep_rtss_running: enabled("keep_rtss_running"),
            #[cfg(windows)]
            rtss_install_path: text("rtss_install_path").into(),
        })
    }

    pub(crate) fn requested(&self, context: AutomaticPolicy) -> bool {
        self.context(context).requested(self.enabled)
    }

    pub(crate) fn workload_limit(&self, context: AutomaticPolicy) -> Option<(FrameRate, u8, bool)> {
        let limit = self.resolve_rate(context)?;
        (limit.millihertz() >= 10_000).then_some((limit, self.workload_budget, self.workload_borrow))
    }

    fn resolve_rate(&self, context: AutomaticPolicy) -> Option<FrameRate> {
        if self.fps == 0.0 {
            self.context(context).resolve_rate(None)
        } else {
            rate(self.fps)
        }
    }

    fn context(&self, context: AutomaticPolicy) -> AutomaticPolicy {
        AutomaticPolicy {
            auto_virtual_frame_generation: self.automatic,
            ..context
        }
    }

    fn backends(&self) -> &'static [Backend] {
        match self.selection.as_str() {
            "auto" | "rtss" => &[Backend::Rtss, Backend::Nvcp],
            "nvidia-control-panel" | "nvcp" => &[Backend::Nvcp],
            _ => &[],
        }
    }

    fn values(&self, rate: FrameRate) -> Result<ProfileValues, Error> {
        let sync_limiter = match self.sync.as_str() {
            "async" => 0,
            "front edge sync" | "front-edge" | "front_edge_sync" => 1,
            "back edge sync" | "back-edge" | "back_edge_sync" => 2,
            "nvidia reflex" | "nvidia-reflex" | "nvidia_reflex" => 3,
            _ => {
                return Err(Error::Unavailable(
                    "The configured RTSS frame limit type is invalid",
                ));
            }
        };
        let numerator = rate.millihertz();
        let (mut remainder, mut divisor) = (numerator, 1000);
        while divisor != 0 {
            (remainder, divisor) = (divisor, remainder % divisor);
        }
        Ok(ProfileValues {
            frame_limit: (numerator / remainder) as i32,
            frame_limit_denominator: (1000 / remainder) as i32,
            sync_limiter,
        })
    }
}

pub(crate) fn is_application_option(key: &str) -> bool {
    matches!(
        key,
        "frame_limiter_enable"
            | "frame_limiter_provider"
            | "frame_limiter_fps_limit"
            | "frame_limiter_disable_vsync"
            | "frame_limiter_auto_virtual_framegen"
    )
}

pub(crate) fn rate(fps: f64) -> Option<FrameRate> {
    if !(0.0..=1000.0).contains(&fps) {
        return None;
    }
    FrameRate::from_millihertz((fps * 1000.0).round() as u32)
}

pub(crate) fn warn(logger: &Logger, reason: &str) {
    let _ = logger.log_warning("Frame limiter unavailable", reason, CONTINUE);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Error {
    Unavailable(&'static str),
    Changed,
    #[cfg(windows)]
    MissingProfile,
    Uncertain(&'static str),
}

impl Error {
    fn reason(self) -> &'static str {
        match self {
            Self::Unavailable(cause) | Self::Uncertain(cause) => cause,
            Self::Changed => "The limiter settings changed outside the current application",
            #[cfg(windows)]
            Self::MissingProfile => "The RTSS global profile file is missing",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ProfileValues {
    frame_limit: i32,
    frame_limit_denominator: i32,
    sync_limiter: i32,
}

impl ProfileValues {
    fn restore_owned(mut self, baseline: Self, applied: Self) -> Self {
        if (self.frame_limit, self.frame_limit_denominator)
            == (applied.frame_limit, applied.frame_limit_denominator)
        {
            self.frame_limit = baseline.frame_limit;
            self.frame_limit_denominator = baseline.frame_limit_denominator;
        }
        if self.sync_limiter == applied.sync_limiter {
            self.sync_limiter = baseline.sync_limiter;
        }
        self
    }
}

trait NativeLimiter: Sized {
    fn activate(
        &mut self,
        policy: &WindowsPolicy,
        rate: FrameRate,
        logger: &Logger,
        decision: &mut Decision,
    ) -> Result<Backend, Error> {
        activate(self, policy, rate, logger, decision)
    }

    fn apply(
        &mut self,
        backend: Backend,
        policy: &WindowsPolicy,
        rate: FrameRate,
    ) -> Result<Option<Warning>, Error>;

    /// Restore every still-owned change. Errors retain the native lease.
    fn restore(&mut self, keep_rtss_running: bool) -> Result<(), Error>;
}

#[cfg(windows)]
pub(crate) fn prepare(
    policy: &WindowsPolicy,
    context: AutomaticPolicy,
    logger: &Logger,
) -> Option<WindowsLease> {
    static RESERVED: std::sync::LazyLock<Arc<AtomicBool>> =
        std::sync::LazyLock::new(|| Arc::new(AtomicBool::new(false)));
    let timeout = Duration::from_secs(5);
    let deadline = Instant::now() + timeout;
    prepare_with(
        policy,
        context,
        logger,
        RESERVED.clone(),
        move || Native {
            rtss: rtss::Provider::default(),
            nvcp: nvcp::Provider::default(),
            reservation: None,
            deadline,
        },
        timeout,
    )
}

fn prepare_with<P: NativeLimiter>(
    policy: &WindowsPolicy,
    context: AutomaticPolicy,
    logger: &Logger,
    reserved: Arc<AtomicBool>,
    create: impl FnOnce() -> P + Send + 'static,
    timeout: Duration,
) -> Option<WindowsLease> {
    if !policy.requested(context) {
        return None;
    }
    let Some(rate) = policy.resolve_rate(context) else {
        warn(
            logger,
            "The configured or negotiated frame rate is out of range",
        );
        return None;
    };
    if reserved.swap(true, Ordering::AcqRel) {
        warn(
            logger,
            "An application still owns the Windows frame limiter settings",
        );
        return None;
    }

    let policy = policy.clone();
    let worker_logger = logger.clone();
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let (stop_tx, stop_rx) = mpsc::channel();
    let (finished_tx, finished_rx) = mpsc::sync_channel(1);
    let worker_reservation = reserved.clone();
    if thread::Builder::new()
        .name("windows-frame-limiter".into())
        .spawn(move || {
            let mut resolved = catch_unwind(AssertUnwindSafe(create));
            if let Ok(provider) = &mut resolved {
                let completion = catch_unwind(AssertUnwindSafe(|| {
                    Completion::run(|decision| {
                        provider.activate(&policy, rate, &worker_logger, decision)
                    })
                }));
                let backend = match completion {
                    Ok(completion) => {
                        match completion.decision.check_result(completion.result.is_ok()) {
                            Ok(()) => completion.result.ok(),
                            Err(reason) => {
                                report_violation(&worker_logger, OPERATION, reason, CONTINUE);
                                None
                            }
                        }
                    }
                    Err(_) => {
                        warn(
                            &worker_logger,
                            "The Windows frame limiter panicked during setup",
                        );
                        None
                    }
                };
                if let Some(backend) = backend {
                    if ready_tx.send(Some(backend)).is_ok() {
                        // A disconnected requester never accepted a lease.
                        let retain = stop_rx.recv().is_ok() && policy.keep_rtss_running;
                        recover(provider, retain, &worker_logger);
                    } else {
                        recover(provider, false, &worker_logger);
                    }
                } else {
                    let first_cleanup = catch_unwind(AssertUnwindSafe(|| provider.restore(false)));
                    if !matches!(first_cleanup, Ok(Ok(()))) {
                        let _ = ready_tx.send(None);
                        recover(provider, false, &worker_logger);
                    }
                }
            } else {
                warn(
                    &worker_logger,
                    "The Windows frame limiter panicked during initialization",
                );
            }
            drop(resolved);
            worker_reservation.store(false, Ordering::Release);
            let _ = ready_tx.try_send(None);
            let _ = finished_tx.send(());
        })
        .is_err()
    {
        reserved.store(false, Ordering::Release);
        warn(logger, "The Windows frame limiter worker could not start");
        return None;
    }

    match ready_rx.recv_timeout(timeout) {
        Ok(Some(backend)) => Some(WindowsLease {
            backend,
            _owner: Arc::new(LeaseOwner {
                stop: stop_tx,
                finished: std::sync::Mutex::new(finished_rx),
                logger: logger.clone(),
            }),
        }),
        Ok(None) => None,
        Err(RecvTimeoutError::Timeout) => {
            warn(
                logger,
                "The Windows frame limiter did not acknowledge setup before its deadline",
            );
            None
        }
        Err(RecvTimeoutError::Disconnected) => {
            warn(
                logger,
                "The Windows frame limiter worker exited during setup",
            );
            None
        }
    }
}

fn activate(
    provider: &mut impl NativeLimiter,
    policy: &WindowsPolicy,
    rate: FrameRate,
    logger: &Logger,
    decision: &mut Decision,
) -> Result<Backend, Error> {
    let mut first_failure = None;
    for &backend in policy.backends() {
        match provider.apply(backend, policy, rate) {
            Ok(degradation) => {
                match (first_failure, degradation) {
                    (Some(reason), degradation) => {
                        *decision = Decision::explained(logger, Warning::new(
                            "Windows frame limiter fallback", reason,
                            "The application launches with the NVIDIA Control Panel frame limit",
                        ).for_operation(OPERATION, FailureAction::UseFallback));
                        if let Some(degradation) = degradation {
                            let _ = logger.record_warning(degradation);
                        }
                    }
                    (None, Some(degradation)) => {
                        *decision = Decision::explained(
                            logger,
                            degradation.for_operation(OPERATION, FailureAction::Degrade),
                        );
                    }
                    (None, None) => *decision = Decision::fulfilled(),
                }
                return Ok(backend);
            }
            Err(error) => {
                first_failure.get_or_insert(error.reason());
                // Undo partial effects before attempting an independent backend.
                if let Err(restore) = provider.restore(false) {
                    cleanup_warning(logger, restore.reason());
                    return fail(decision, logger, restore);
                }
                if backend == *policy.backends().last().expect("selected backend") {
                    return fail(decision, logger, error);
                }
                let _ = logger.log_warning(
                    "RTSS frame limiter unavailable",
                    error.reason(),
                    "Amaterasu will try the NVIDIA Control Panel frame limiter",
                );
            }
        }
    }
    fail(
        decision,
        logger,
        Error::Unavailable("The configured provider is unavailable on Windows"),
    )
}

fn fail<T>(decision: &mut Decision, logger: &Logger, error: Error) -> Result<T, Error> {
    *decision = Decision::explained(
        logger,
        Warning::new("Frame limiter unavailable", error.reason(), CONTINUE)
            .for_operation(OPERATION, FailureAction::FailOperation),
    );
    Err(error)
}

fn recover(provider: &mut impl NativeLimiter, keep_rtss_running: bool, logger: &Logger) {
    let mut reported = false;
    loop {
        let result = catch_unwind(AssertUnwindSafe(|| provider.restore(keep_rtss_running)));
        let reason = match result {
            Ok(Ok(())) => return,
            Ok(Err(error)) => error.reason(),
            Err(_) => "The Windows frame limiter panicked during cleanup",
        };
        if !reported {
            cleanup_warning(logger, reason);
            reported = true;
        }
        thread::sleep(Duration::from_secs(2));
    }
}

fn cleanup_warning(logger: &Logger, reason: &str) {
    let _ = logger.log_warning("Windows frame limiter cleanup incomplete", reason, RETIRE);
}

/// Clones retain the same policy across joined transports and app suspension.
#[derive(Clone)]
pub(crate) struct WindowsLease {
    backend: Backend,
    _owner: Arc<LeaseOwner>,
}

impl WindowsLease {
    pub(crate) fn backend(&self) -> Backend {
        self.backend
    }
}

struct LeaseOwner {
    stop: Sender<()>,
    finished: std::sync::Mutex<Receiver<()>>,
    logger: Logger,
}

impl Drop for LeaseOwner {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if self
            .finished
            .get_mut()
            .is_ok_and(|finished| finished.recv_timeout(Duration::from_millis(500)).is_err())
        {
            cleanup_warning(
                &self.logger,
                "The frame limiter worker did not confirm cleanup within 500 ms",
            );
        }
    }
}

#[cfg(windows)]
struct Native {
    rtss: rtss::Provider,
    nvcp: nvcp::Provider<nvapi::Driver>,
    reservation: Option<domain::Domain>,
    deadline: Instant,
}

#[cfg(windows)]
impl NativeLimiter for Native {
    fn apply(
        &mut self,
        backend: Backend,
        policy: &WindowsPolicy,
        rate: FrameRate,
    ) -> Result<Option<Warning>, Error> {
        ensure_before_deadline(self.deadline)?;
        if self.reservation.is_none() {
            self.reservation = Some(domain::Domain::try_acquire()?);
        }
        match backend {
            Backend::Rtss => {
                self.rtss.apply(
                    &policy.rtss_install_path,
                    policy.values(rate)?,
                    self.deadline,
                )?;
                // A preexisting NVIDIA cap would compete with RTSS pacing.
                match self.nvcp.apply(
                    nvcp::Limit::Disable,
                    policy.disable_vsync,
                    Some(self.deadline),
                ) {
                    Ok(()) => Ok(None),
                    Err(Error::Unavailable("nvcp_driver_unavailable")) if !policy.disable_vsync => {
                        Ok(None)
                    }
                    Err(error) => Ok(Some(Warning::new(
                        "RTSS auxiliary NVIDIA settings unavailable",
                        error.reason(),
                        "The application launches with the RTSS frame limit and NVIDIA settings may still affect pacing",
                    ))),
                }
            }
            Backend::Nvcp => {
                match self.nvcp.apply(
                    nvcp::Limit::Rate(rate),
                    policy.disable_vsync,
                    Some(self.deadline),
                ) {
                    Ok(()) => Ok(None),
                    Err(error) if policy.disable_vsync => {
                        self.nvcp.restore()?;
                        self.nvcp
                            .apply(nvcp::Limit::Rate(rate), false, Some(self.deadline))?;
                        Ok(Some(Warning::new(
                            "Frame limiter VSync control unavailable",
                            error.reason(),
                            "The application launches with its frame limit and retains its VSync policy",
                        )))
                    }
                    Err(error) => Err(error),
                }
            }
        }
    }

    fn restore(&mut self, keep_rtss_running: bool) -> Result<(), Error> {
        let rtss = self.rtss.restore(keep_rtss_running);
        let nvcp = self.nvcp.restore();
        rtss.and(nvcp)
    }
}

#[cfg(windows)]
fn ensure_before_deadline(deadline: Instant) -> Result<(), Error> {
    if Instant::now() >= deadline {
        return Err(Error::Unavailable(
            "The Windows frame limiter setup deadline expired before mutation",
        ));
    }
    Ok(())
}
