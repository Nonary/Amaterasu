//! Host-owned application operation and retirement boundary.
use std::{
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use vibeshine::plugin_cleanup::{CLEANUP_GRACE, worker_logger};
use vibeshine_sdk::trace::{Outcome, Trace};
use vibeshine_sdk::{
    application::{ApplicationExit, ApplicationProvider, LaunchRequest},
    lifecycle::{ProviderScope, ProviderStop, ResourceReuse, ReuseBlocked},
    logging::{FailureAction, Logger, Warning},
    outcome::{Completion, report_violation},
};

/// Holds only the retirement signal. The worker owns the provider and its
/// resource claim, so a slow cleanup never delays stream closure or reuse of
/// an independent resource. Conflicting launches remain fenced until release.
enum Command {
    Stop,
    Poll(mpsc::Sender<io::Result<Option<ApplicationExit>>>),
}
pub(super) struct Running {
    commands: mpsc::Sender<Command>,
    provider_stop: ProviderStop,
    pending: Option<mpsc::Receiver<io::Result<Option<ApplicationExit>>>>,
    status_available: bool,
    next_poll: std::time::Instant,
    finished: Option<mpsc::Receiver<()>>,
    logger: Logger,
}

impl Running {
    fn status_lost(&mut self) {
        self.status_available = false;
        let _ = self.logger.record_warning(
            Warning::new(
                "Application status is unavailable",
                "The application worker stopped before reporting a confirmed exit",
                "The stream continues without automatic application exit detection",
            )
            .for_operation("application.running", FailureAction::Degrade),
        );
    }

    /// Poll without blocking the media loop. An unavailable provider does not
    /// gain authority to terminate an active stream.
    pub(super) fn poll_exit(&mut self) -> Option<ApplicationExit> {
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok(Ok(exit)) => {
                    self.pending = None;
                    if exit.is_some() {
                        self.status_available = false;
                        return exit;
                    }
                }
                Ok(Err(_)) => {
                    self.pending = None;
                    // Keep streaming on an inconclusive query. A later poll
                    // can still observe this generation's actual exit.
                    self.next_poll = Instant::now() + Duration::from_secs(2);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                    self.status_lost();
                }
                Err(mpsc::TryRecvError::Empty) => return None,
            }
        }
        if self.status_available && std::time::Instant::now() >= self.next_poll {
            let (send, recv) = mpsc::channel();
            if self.commands.send(Command::Poll(send)).is_ok() {
                self.pending = Some(recv);
            } else {
                self.status_lost();
            }
            self.next_poll = std::time::Instant::now() + Duration::from_secs(1);
        }
        None
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // A status query can itself be waiting for an SDK helper. Signal the
        // scope directly before queuing Stop behind that query.
        self.provider_stop.cancel();
        let _ = self.commands.send(Command::Stop);
        if let Some(finished) = self.finished.take() {
            watch_cleanup(finished, self.logger.clone());
        }
    }
}

fn watch_cleanup(wait: mpsc::Receiver<()>, logger: Logger) {
    fn warn(logger: &Logger, cause: &str) {
        let _ = logger.record_warning(
            Warning::new(
                "Application cleanup is unconfirmed",
                cause,
                "The stream closes while the host retains any outstanding resource claims",
            )
            .for_operation("provider.cleanup", FailureAction::Degrade),
        );
    }
    let worker = logger.clone();
    if thread::Builder::new()
        .name("application-cleanup-watch".into())
        .spawn(move || match wait.recv_timeout(CLEANUP_GRACE) {
            Ok(()) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                warn(&worker, "The provider exceeded its retirement deadline")
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                warn(&worker, "The worker stopped before confirming retirement")
            }
        })
        .is_err()
    {
        warn(&logger, "The host could not start the retirement monitor");
    }
}

/// Only the trusted reservation sites can certify that no application or
/// preparation command has run. An arbitrary provider error cannot do so.
#[derive(Debug)]
struct BeforeCommands(ReuseBlocked);

impl std::fmt::Display for BeforeCommands {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for BeforeCommands {}

pub(super) fn reservation_failed(blocked: ReuseBlocked) -> io::Error {
    let kind = match blocked {
        ReuseBlocked::Owned => io::ErrorKind::WouldBlock,
        ReuseBlocked::ReleaseUnconfirmed => io::ErrorKind::ResourceBusy,
    };
    io::Error::new(kind, BeforeCommands(blocked))
}

fn provider_error(error: vibeshine_sdk::stream::ProviderError) -> io::Error {
    if let Some(blocked) = error
        .downcast_ref::<io::Error>()
        .and_then(io::Error::get_ref)
        .and_then(|cause| cause.downcast_ref::<BeforeCommands>())
    {
        return reservation_failed(blocked.0);
    }
    io::Error::other(error)
}

#[cfg(test)]
pub(super) fn launch_for_play<P: ApplicationProvider>(
    provider: impl FnMut() -> P,
    request: LaunchRequest,
    logger: Logger,
    resource: ResourceReuse,
    deadline: Instant,
) -> io::Result<Running> {
    launch_for_play_with_hooks(
        provider,
        request,
        logger,
        resource,
        deadline,
        Default::default(),
    )
}

pub(super) fn launch_for_play_with_hooks<P: ApplicationProvider>(
    mut provider: impl FnMut() -> P,
    request: LaunchRequest,
    logger: Logger,
    resource: ResourceReuse,
    deadline: Instant,
    hooks: super::extensions::Bindings,
) -> io::Result<Running> {
    super::retry_setup(
        &logger,
        deadline,
        || request.is_cancelled(),
        "The application worker or an exclusive launch resource is temporarily unavailable",
        || {
            let result = launch_until(
                provider(),
                request.clone(),
                logger.clone(),
                resource.clone(),
                deadline,
                hooks.clone(),
            );
            match result {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => None,
                result => Some(result),
            }
        },
    )
    .unwrap_or_else(|| Err(io::ErrorKind::TimedOut.into()))
}

#[cfg(test)]
pub(super) fn launch<P: ApplicationProvider>(
    provider: P,
    request: LaunchRequest,
    logger: Logger,
    resource: ResourceReuse,
) -> io::Result<Running> {
    launch_with_timeout(provider, request, logger, resource, Duration::from_secs(20))
}

#[cfg(test)]
fn launch_with_timeout<P: ApplicationProvider>(
    provider: P,
    request: LaunchRequest,
    logger: Logger,
    resource: ResourceReuse,
    timeout: Duration,
) -> io::Result<Running> {
    launch_with_hooks(
        provider,
        request,
        logger,
        resource,
        timeout,
        Default::default(),
    )
}

#[cfg(test)]
pub(super) fn launch_with_hooks<P: ApplicationProvider>(
    provider: P,
    request: LaunchRequest,
    logger: Logger,
    resource: ResourceReuse,
    timeout: Duration,
    hooks: super::extensions::Bindings,
) -> io::Result<Running> {
    launch_until(
        provider,
        request,
        logger,
        resource,
        Instant::now() + timeout,
        hooks,
    )
}

fn launch_until<P: ApplicationProvider>(
    mut provider: P,
    request: LaunchRequest,
    logger: Logger,
    resource: ResourceReuse,
    deadline: Instant,
    hooks: super::extensions::Bindings,
) -> io::Result<Running> {
    use vibeshine_sdk::session::ApplicationPhase;
    let timeout = deadline.saturating_duration_since(Instant::now());
    if timeout.is_zero() || request.is_cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "The application launch budget expired before preparation",
        ));
    }
    let (reply, receive) = mpsc::sync_channel(1);
    let (stop, retired) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let provider_stop = Arc::new(Mutex::new(None));
    let worker_stop = provider_stop.clone();
    let logger = worker_logger(&logger);
    let worker_logger = logger.clone();
    let worker_request = request.clone();
    let trace = Trace::bind(logger.owner().unwrap_or("application"));
    let launching = trace.action("application.launch", timeout);
    thread::Builder::new().name("application-provider".into()).spawn(move || {
        let logger = worker_logger;
        let launch_context = launching.enter();
        let mut scope = ProviderScope::new(logger.clone());
        // Publish before checking the request. If timeout acquires this lock
        // first, its cancellation is visible before provider entry.
        *worker_stop.lock().unwrap() = Some(scope.stop_handle());
        if let Err(blocked) = scope.context().reserve(resource) {
            launching.finish(Outcome::Failed);
            let _ = reply.send(Err(reservation_failed(blocked)));
            scope.drop_owner(provider);
            drop(scope);
            let _ = done.send(());
            return;
        }
        if worker_request.is_cancelled() || Instant::now() >= deadline {
            launching.finish(Outcome::Discarded);
            let _ = reply.send(Err(io::Error::other("Application launch was cancelled before provider entry")));
            scope.drop_owner(provider);
            drop(scope);
            let _ = done.send(());
            return;
        }
        let mut report = hooks.application(&scope.context());
        if worker_request.is_cancelled() || Instant::now() >= deadline {
            launching.finish(Outcome::Discarded);
            let _ = reply.send(Err(io::Error::other("Application launch was cancelled during hook setup")));
            scope.finish();
            scope.drop_owner(provider);
            drop(scope);
            let _ = done.send(());
            return;
        }
        report(ApplicationPhase::Starting);
        let completion = catch_unwind(AssertUnwindSafe(|| Completion::run(|decision| provider.launch(&worker_request, &scope.context(), decision))));
        let accepted = match completion {
            Ok(completion) => {
                let valid = completion.decision.check_result(completion.result.is_ok());
                if let Err(cause) = valid {
                    report_violation(&logger, "application.launch", cause,
                        "The host treats an unconfirmed application launch as failed and retires the provider.");
                    match completion.result {
                        Err(error) => Err(io::Error::other(error)),
                        Ok(()) => Err(io::Error::other("Application launch outcome was not confirmed")),
                    }
                } else {
                    completion.result.map_err(provider_error)
                }
            }
            Err(_) => {
                scope.stop_handle().cancel();
                let _ = logger.record_warning(Warning::new(
                    "Application provider failed",
                    "The provider panicked during launch",
                    "The host retires the provider and the client can retry",
                ).for_operation("application.launch", FailureAction::FailOperation));
                Err(io::Error::other("Application provider panicked"))
            }
        };
        launching.result(&accepted);
        drop(launch_context);
        let success = accepted.is_ok();
        report(if success { ApplicationPhase::Running } else { ApplicationPhase::LaunchFailed });
        if success { scope.started(); }
        if reply.send(accepted).is_ok() && success {
            while let Ok(Command::Poll(response)) = retired.recv() {
                if scope.context().cancellation().is_cancelled() {
                    break;
                }
                let checking = trace.action("application.poll", Duration::from_secs(1));
                let _context = checking.enter();
                let completion = catch_unwind(AssertUnwindSafe(|| Completion::run(|decision| provider.poll_exit(decision))));
                let running = match completion {
                    Ok(completion) => {
                        let valid = if matches!(completion.result, Ok(Some(_))) {
                            // Ending a session requires a confirmed status observation.
                            completion.decision.check(Some(vibeshine_sdk::outcome::Disposition::Fulfilled))
                        } else {
                            completion.decision.check_result(completion.result.is_ok())
                        };
                        if let Err(cause) = valid {
                            report_violation(&logger, "application.running", cause,
                                "The host continues the stream because application status is unconfirmed");
                            Err(io::Error::other(cause))
                        } else { completion.result.map_err(io::Error::other) }
                    }
                    Err(_) => {
                        let _ = logger.record_warning(Warning::new(
                            "Application status is unavailable",
                            "The provider panicked while checking its status",
                            "The host continues the stream",
                        ).for_operation("application.running", FailureAction::FailOperation));
                        Err(io::Error::other("Application status provider panicked"))
                    }
                };
                report(match &running {
                    Ok(None) => ApplicationPhase::Running,
                    Ok(Some(ApplicationExit::Success)) => ApplicationPhase::Exited,
                    Ok(Some(ApplicationExit::Unsuccessful)) => ApplicationPhase::UnsuccessfulExit,
                    Err(_) => ApplicationPhase::StatusUnavailable,
                });
                checking.result(&running);
                let _ = response.send(running);
            }
        }
        report(ApplicationPhase::Retiring);
        let retiring = trace.action("application.cleanup", CLEANUP_GRACE);
        let _context = retiring.enter();
        scope.finish_with(|| provider.cleanup());
        scope.drop_owner(provider);
        drop(scope);
        retiring.finish(Outcome::Completed);
        let _ = done.send(());
    }).map_err(|error| {
        let _ = logger.log_warning(
            "Application startup could not begin",
            "The host could not start the application worker",
            "No launch command ran and the host can retry within PLAY",
        );
        io::Error::new(io::ErrorKind::WouldBlock, error)
    })?;
    let result = loop {
        if request.is_cancelled() || Instant::now() >= deadline {
            request.cancel_attempt();
            if let Some(stop) = provider_stop.lock().unwrap().take() {
                stop.cancel();
            }
            let _ = logger.log_warning(
                "Application launch did not complete",
                "The provider exceeded the launch deadline or the request was cancelled",
                "The host returns control to the client and retires the provider",
            );
            watch_cleanup(finished, logger);
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Application launch did not complete",
            ));
        }
        match receive.recv_timeout(
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(25)),
        ) {
            // A late success cannot revive an attempt cancelled during the wait.
            Ok(Ok(())) if request.is_cancelled() || Instant::now() >= deadline => continue,
            Ok(result) => break result,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = logger.log_warning(
                    "Application launch is unconfirmed",
                    "The application worker disconnected without a launch result",
                    "The host cannot safely repeat commands that may have run",
                );
                watch_cleanup(finished, logger);
                return Err(io::Error::other(
                    "Application provider exited without a result",
                ));
            }
        }
    };
    match result {
        Ok(()) => Ok(Running {
            commands: stop,
            provider_stop: provider_stop
                .lock()
                .unwrap()
                .take()
                .expect("registered before launch"),
            pending: None,
            status_available: true,
            next_poll: std::time::Instant::now(),
            finished: Some(finished),
            logger,
        }),
        Err(error) => {
            watch_cleanup(finished, logger);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use vibeshine_sdk::{
        lifecycle::{
            CleanupResult, ProviderContext,
            contract::{self, Fixture},
        },
        logging::{FailureAction, Warning},
        outcome::Decision,
        stream::ProviderResult,
    };

    struct Provider {
        fixture: Fixture,
        started: bool,
    }
    impl ApplicationProvider for Provider {
        fn launch(
            &mut self,
            _: &LaunchRequest,
            context: &ProviderContext,
            decision: &mut Decision,
        ) -> ProviderResult<()> {
            let result = (|| {
                self.fixture.prepare_with_cleanup_hook(context)?;
                self.fixture.start()?;
                self.started = true;
                self.fixture.operate()
            })();
            match result {
                Ok(()) => {
                    *decision = Decision::fulfilled();
                    Ok(())
                }
                Err(error) => {
                    *decision = Decision::explained(
                        &self.fixture.logger(),
                        Warning::new(
                            "Application attempt failed",
                            "The controlled provider failed",
                            "The caller can retry",
                        )
                        .for_operation("application.launch", FailureAction::FailOperation),
                    );
                    Err(error.into())
                }
            }
        }
        fn cleanup(&mut self) -> CleanupResult {
            if self.started {
                self.fixture.cleanup()
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn application_provider_lifecycle() {
        contract::verify(Duration::from_millis(250), |fixture| {
            let logger = fixture.logger();
            let result = launch(
                Provider {
                    fixture,
                    started: false,
                },
                LaunchRequest::new(2, Arc::new(AtomicBool::new(false))),
                logger,
                ResourceReuse::Independent,
            );
            result.map(drop).map_err(|error| error.to_string())
        });
    }

    struct Missing(bool);

    #[test]
    fn play_retries_a_busy_claim_without_replaying_a_provider_error() {
        use vibeshine_sdk::logging::Diagnostic;
        let resource = ResourceReuse::AfterRelease("test.application.play.retry".into());
        let held = resource
            .clone()
            .claim(&Logger::stderr("play claims"))
            .unwrap();
        let held = Mutex::new(Some(held));
        let logger = Logger::with_diagnostics(move |event| {
            if let Diagnostic::Warning(warning) = event
                && warning.warning == "Moonlight PLAY preparation will be retried"
            {
                held.lock().unwrap().take().unwrap().confirm_release();
            }
            Err(io::Error::other("diagnostic delivery failed"))
        });
        let request = LaunchRequest::new(2, Arc::new(AtomicBool::new(false)));
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut attempts = 0;
        let running = launch_for_play(
            || {
                attempts += 1;
                Missing(true)
            },
            request.clone(),
            logger.clone(),
            resource.clone(),
            deadline,
        )
        .unwrap();
        assert_eq!(attempts, 2);
        assert!(matches!(resource.claim(&logger), Err(ReuseBlocked::Owned)));
        drop(running);

        struct Entered;
        impl ApplicationProvider for Entered {
            fn launch(
                &mut self,
                _: &LaunchRequest,
                ctx: &ProviderContext,
                decision: &mut Decision,
            ) -> ProviderResult<()> {
                *decision = Decision::explained(
                    ctx.logger(),
                    Warning::new(
                        "Application launch stopped",
                        "A command has already started",
                        "The host may not repeat the launch",
                    )
                    .for_operation("application.launch", FailureAction::FailOperation),
                );
                Err(io::Error::new(io::ErrorKind::WouldBlock, ReuseBlocked::Owned).into())
            }
            fn cleanup(&mut self) -> CleanupResult {
                Ok(())
            }
        }
        let mut entered = 0;
        let result = launch_for_play(
            || {
                entered += 1;
                Entered
            },
            request,
            logger,
            ResourceReuse::Independent,
            deadline,
        );
        assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::Other));
        assert_eq!(entered, 1);
    }

    #[test]
    fn expired_play_budget_does_not_enter_an_application_provider() {
        let result = launch_with_timeout(
            Missing(true),
            LaunchRequest::new(1, Arc::new(AtomicBool::new(false))),
            Logger::stderr("expired launch fixture"),
            ResourceReuse::Independent,
            Duration::ZERO,
        );
        assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::TimedOut));
    }

    impl ApplicationProvider for Missing {
        fn launch(
            &mut self,
            _: &LaunchRequest,
            _: &ProviderContext,
            decision: &mut Decision,
        ) -> ProviderResult<()> {
            if self.0 {
                *decision = Decision::fulfilled();
            }
            Ok(())
        }
        fn cleanup(&mut self) -> CleanupResult {
            Ok(())
        }
    }

    #[test]
    fn blocked_panic_diagnostic_does_not_replace_the_launch_error_or_block_rollback() {
        struct Panicking(mpsc::Sender<()>);
        impl ApplicationProvider for Panicking {
            fn launch(
                &mut self,
                _: &LaunchRequest,
                context: &ProviderContext,
                _: &mut Decision,
            ) -> ProviderResult<()> {
                let release = self.0.clone();
                context.defer_cleanup(move || {
                    release.send(()).unwrap();
                    Ok(())
                });
                panic!("failed after acquisition");
            }
            fn cleanup(&mut self) -> CleanupResult {
                Ok(())
            }
        }
        let (release, blocked) = mpsc::channel();
        let blocked = Mutex::new(blocked);
        let (record, seen) = mpsc::channel();
        let logger = Logger::new(move |failure| {
            record.send(failure.clone()).unwrap();
            let _ = blocked.lock().unwrap().recv_timeout(Duration::from_secs(4));
            Err(io::ErrorKind::BrokenPipe.into())
        });
        let (done, released) = mpsc::channel();
        let result = launch_with_timeout(
            Panicking(done),
            LaunchRequest::new(1, Arc::new(AtomicBool::new(false))),
            logger,
            ResourceReuse::Independent,
            Duration::from_secs(2),
        );
        assert_eq!(
            result.err().unwrap().to_string(),
            "Application provider panicked"
        );
        let failure = seen.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(failure.operation, "application.launch");
        assert_eq!(failure.action, FailureAction::FailOperation);
        released.recv_timeout(Duration::from_secs(1)).unwrap();
        release.send(()).unwrap();
    }

    #[test]
    fn missing_outcome_fails_opaque_launch_and_healthy_call_recovers() {
        use vibeshine_sdk::logging::Diagnostic;
        let (send, recv) = mpsc::channel();
        let logger = Logger::with_diagnostics(move |diagnostic| {
            if let Diagnostic::Warning(warning) = diagnostic {
                let _ = send.send(warning.clone());
            }
            Err(io::Error::other("diagnostic sink unavailable"))
        });
        let request = LaunchRequest::new(2, Arc::new(AtomicBool::new(false)));
        assert!(
            launch(
                Missing(false),
                request.clone(),
                logger.clone(),
                ResourceReuse::Independent
            )
            .is_err()
        );
        let warning = recv.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(warning.operation, "application.launch");
        assert!(launch(Missing(true), request, logger, ResourceReuse::Independent).is_ok());
    }

    struct Status(bool);
    impl ApplicationProvider for Status {
        fn launch(
            &mut self,
            _: &LaunchRequest,
            _: &ProviderContext,
            decision: &mut Decision,
        ) -> ProviderResult<()> {
            *decision = Decision::fulfilled();
            Ok(())
        }
        fn running(&mut self, decision: &mut Decision) -> ProviderResult<bool> {
            if self.0 {
                *decision = Decision::fulfilled();
            }
            Ok(false)
        }
        fn cleanup(&mut self) -> CleanupResult {
            Ok(())
        }
    }

    #[test]
    fn only_confirmed_normal_completion_ends_stream() {
        let request = LaunchRequest::new(2, Arc::new(AtomicBool::new(false)));
        for confirmed in [false, true] {
            let mut running = launch(
                Status(confirmed),
                request.clone(),
                Logger::stderr("status test"),
                ResourceReuse::Independent,
            )
            .unwrap();
            assert_eq!(running.poll_exit(), None);
            let value = running
                .pending
                .take()
                .unwrap()
                .recv_timeout(Duration::from_secs(1))
                .unwrap();
            let (send, recv) = mpsc::channel();
            send.send(value).unwrap();
            running.pending = Some(recv);
            assert_eq!(
                running.poll_exit(),
                confirmed.then_some(ApplicationExit::Success)
            );
        }
    }

    #[test]
    fn inconclusive_status_is_retried_and_a_healthy_exit_is_observed() {
        struct Transient(bool);
        impl ApplicationProvider for Transient {
            fn launch(
                &mut self,
                _: &LaunchRequest,
                _: &ProviderContext,
                decision: &mut Decision,
            ) -> ProviderResult<()> {
                *decision = Decision::fulfilled();
                Ok(())
            }
            fn poll_exit(
                &mut self,
                decision: &mut Decision,
            ) -> ProviderResult<Option<ApplicationExit>> {
                if !self.0 {
                    self.0 = true;
                    // Missing explanation must not turn an unknown status into an exit.
                    return Err(io::Error::other("temporary status failure").into());
                }
                *decision = Decision::fulfilled();
                Ok(Some(ApplicationExit::Success))
            }
            fn cleanup(&mut self) -> CleanupResult {
                Ok(())
            }
        }
        let mut running = launch(
            Transient(false),
            LaunchRequest::new(2, Arc::new(AtomicBool::new(false))),
            Logger::stderr("transient status"),
            ResourceReuse::Independent,
        )
        .unwrap();
        assert_eq!(running.poll_exit(), None);
        let first = running
            .pending
            .take()
            .unwrap()
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        assert!(first.is_err());
        let (send, recv) = mpsc::channel();
        send.send(first).unwrap();
        running.pending = Some(recv);
        assert_eq!(running.poll_exit(), None);
        assert!(running.status_available);
        running.next_poll = Instant::now();
        assert_eq!(running.poll_exit(), None);
        let second = running
            .pending
            .take()
            .unwrap()
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        let (send, recv) = mpsc::channel();
        send.send(second).unwrap();
        running.pending = Some(recv);
        assert_eq!(running.poll_exit(), Some(ApplicationExit::Success));
    }

    struct FailedCleanup;
    impl ApplicationProvider for FailedCleanup {
        fn launch(
            &mut self,
            _: &LaunchRequest,
            _: &ProviderContext,
            decision: &mut Decision,
        ) -> ProviderResult<()> {
            *decision = Decision::fulfilled();
            Ok(())
        }
        fn cleanup(&mut self) -> CleanupResult {
            Err(vibeshine_sdk::lifecycle::CleanupFailure::new(
                "test undo failed",
            ))
        }
    }

    #[test]
    fn failed_cleanup_fences_only_claimed_resources() {
        let logger = Logger::stderr("application cleanup claim test");
        let app = ResourceReuse::AfterRelease("test.failed.cleanup.app".into());
        let other = ResourceReuse::AfterRelease("test.failed.cleanup.other".into());
        let request = LaunchRequest::new(2, Arc::new(AtomicBool::new(false)));
        let running = launch(FailedCleanup, request.clone(), logger.clone(), app.clone()).unwrap();
        drop(running);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match app.clone().claim(&logger) {
                Err(vibeshine_sdk::lifecycle::ReuseBlocked::ReleaseUnconfirmed) => break,
                Ok(claim) => {
                    claim.confirm_release();
                    panic!("failed cleanup released its app claim");
                }
                Err(_) => {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
        let mut attempts = 0;
        let result = launch_for_play(
            || {
                attempts += 1;
                Missing(true)
            },
            request.clone(),
            logger.clone(),
            app,
            deadline,
        );
        assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::ResourceBusy));
        assert_eq!(attempts, 1);
        assert!(launch(Missing(true), request, logger, other).is_ok());
    }

    #[test]
    fn retirement_cancels_the_helper_during_an_in_flight_status_poll() {
        struct Waiting {
            events: mpsc::Sender<&'static str>,
            helper_done: Option<mpsc::Receiver<()>>,
        }
        impl ApplicationProvider for Waiting {
            fn launch(
                &mut self,
                _: &LaunchRequest,
                context: &ProviderContext,
                decision: &mut Decision,
            ) -> ProviderResult<()> {
                let (done, finished) = mpsc::channel();
                self.helper_done = Some(finished);
                let events = self.events.clone();
                let helper = context.spawn_helper(
                    std::num::NonZeroUsize::new(2).unwrap(),
                    move |job, cancel| {
                        events.send(job).unwrap();
                        let deadline = Instant::now() + Duration::from_secs(5);
                        while !cancel.is_cancelled() && Instant::now() < deadline {
                            thread::park_timeout(Duration::from_millis(50));
                        }
                        done.send(()).unwrap();
                    },
                )?;
                helper.try_send("started").unwrap();
                helper.try_send("stale job").unwrap();
                decision.fulfill(());
                Ok(())
            }
            fn poll_exit(
                &mut self,
                decision: &mut Decision,
            ) -> ProviderResult<Option<ApplicationExit>> {
                self.events.send("polling").unwrap();
                self.helper_done
                    .as_ref()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))?;
                Ok(decision.fulfill(None))
            }
            fn cleanup(&mut self) -> CleanupResult {
                self.events.send("cleanup").unwrap();
                Ok(())
            }
        }
        let (events, seen) = mpsc::channel();
        let request = LaunchRequest::new(2, Arc::new(AtomicBool::new(false)));
        let logger = Logger::stderr("poll retirement");
        let resource = ResourceReuse::AfterRelease("test.application.poll.retirement".into());
        let mut running = launch(
            Waiting {
                events,
                helper_done: None,
            },
            request.clone(),
            logger.clone(),
            resource.clone(),
        )
        .unwrap();
        let next = || seen.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(next(), "started");
        assert_eq!(running.poll_exit(), None);
        assert_eq!(next(), "polling");
        let finished = running.finished.take().unwrap();
        drop(running);
        assert_eq!(next(), "cleanup");
        finished.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(!request.is_cancelled());
        assert!(launch(Missing(true), request, logger, resource).is_ok());
    }

    struct Stalled {
        release: mpsc::Receiver<()>,
        observed_cancel: mpsc::Sender<(bool, bool)>,
    }
    impl ApplicationProvider for Stalled {
        fn launch(
            &mut self,
            request: &LaunchRequest,
            context: &ProviderContext,
            decision: &mut Decision,
        ) -> ProviderResult<()> {
            let _ = self.release.recv();
            let _ = self.observed_cancel.send((
                request.is_cancelled(),
                context.cancellation().is_cancelled(),
            ));
            *decision = Decision::fulfilled();
            Ok(())
        }
        fn cleanup(&mut self) -> CleanupResult {
            Ok(())
        }
    }

    #[test]
    fn stalled_launch_and_shutdown_leave_session_intact_and_fence_until_cleanup() {
        use std::sync::atomic::Ordering;
        for shutdown in [false, true] {
            let session_cancelled = Arc::new(AtomicBool::new(false));
            let stopping = Arc::new(AtomicBool::new(false));
            let request =
                LaunchRequest::new(2, session_cancelled.clone()).with_stopping(stopping.clone());
            let resource =
                ResourceReuse::AfterRelease(format!("test.stalled.application.{shutdown}"));
            let (release, wait) = mpsc::channel();
            let (observed, cancellation) = mpsc::channel();
            if shutdown {
                let stop = stopping.clone();
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(20));
                    stop.store(true, Ordering::Release);
                });
            }
            let started = Instant::now();
            assert!(
                launch_with_timeout(
                    Stalled {
                        release: wait,
                        observed_cancel: observed
                    },
                    request,
                    Logger::stderr("stalled test"),
                    resource.clone(),
                    Duration::from_millis(100)
                )
                .is_err()
            );
            assert!(started.elapsed() < Duration::from_secs(1));
            assert!(!session_cancelled.load(Ordering::Acquire));
            let fresh = LaunchRequest::new(2, Arc::new(AtomicBool::new(false)));
            assert!(
                launch(
                    Missing(true),
                    fresh.clone(),
                    Logger::stderr("retry"),
                    resource.clone()
                )
                .is_err()
            );
            release.send(()).unwrap();
            assert_eq!(
                cancellation.recv_timeout(Duration::from_secs(1)).unwrap(),
                (true, true)
            );
            let deadline = Instant::now() + Duration::from_secs(1);
            loop {
                if launch(
                    Missing(true),
                    fresh.clone(),
                    Logger::stderr("retry"),
                    resource.clone(),
                )
                .is_ok()
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "cleanup did not release the application claim"
                );
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}
