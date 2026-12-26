use super::{App, GLOBAL_PREP, PREP_GATE, Prep, local_prep};
use crate::{frame_limiter, pairing::Pairing};
use process::{Process, dispatch_steam};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{
        Arc, OnceLock,
        mpsc::{Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};
use vibeshine_sdk::{
    application::{ApplicationExit, ApplicationProvider, LaunchRequest},
    frame_limiter::AutomaticPolicy,
    lifecycle::{CleanupFailure, CleanupResult, ProviderContext, ResourceClaim, ResourceReuse},
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    stream::ProviderResult,
};

mod placement;
mod process;

pub(in crate::moonlight) use placement::WindowsPlacement;

const LAUNCH_OPERATION: &str = "application.launch";
const POLL_OPERATION: &str = "application.running";

struct Prepared {
    process: Option<Process>,
    undo: String,
    keys: BTreeSet<String>,
    resource: Option<String>,
    setup_complete: bool,
}

pub(in crate::moonlight) struct Provider {
    app: App,
    pub(super) launch_plan: Option<super::launch_plan::Plan>,
    global: Vec<Prep>,
    logger: Logger,
    limiter: Option<(
        frame_limiter::Policy,
        AutomaticPolicy,
        Arc<OnceLock<frame_limiter::Backend>>,
    )>,
    limit: Option<frame_limiter::windows::WindowsLease>,
    application: Option<Process>,
    placement: Option<WindowsPlacement>,
    placement_result: Option<Receiver<Option<&'static str>>>,
    started: Option<Instant>,
    finished_early: Option<Decision>,
    status_failure: Option<Decision>,
    prepared: Vec<Prepared>,
    claims: BTreeMap<String, ResourceClaim>,
    prep_gate: Option<ResourceClaim>,
}

impl Provider {
    pub(in crate::moonlight) fn new(
        app: App,
        global: Vec<Prep>,
        logger: Logger,
        placement: Option<WindowsPlacement>,
    ) -> Self {
        Self {
            app,
            launch_plan: None,
            global,
            logger,
            limiter: None,
            limit: None,
            application: None,
            placement,
            placement_result: None,
            started: None,
            finished_early: None,
            status_failure: None,
            prepared: Vec::new(),
            claims: BTreeMap::new(),
            prep_gate: None,
        }
    }

    pub(in crate::moonlight) fn with_pairing(self, _pairing: Arc<Pairing>) -> Self {
        self
    }

    pub(in crate::moonlight) fn with_limiter(
        mut self,
        policy: Option<frame_limiter::Policy>,
        fps: u32,
        backend: Arc<OnceLock<frame_limiter::Backend>>,
    ) -> Self {
        let context = self.app.limiter_context(fps);
        self.limiter = policy.map(|policy| (policy, context, backend));
        self
    }

    pub(in crate::moonlight) fn with_virtual_display(mut self, active: bool) -> Self {
        if let Some((_, context, _)) = &mut self.limiter {
            context.virtual_display_active = active;
        }
        self
    }

    fn prepare(&mut self, request: &LaunchRequest) -> io::Result<()> {
        let local = local_prep(&self.app);
        let prep = self
            .global
            .iter()
            .map(|p| (p, GLOBAL_PREP))
            .chain(self.app.prep.iter().map(|p| (p, local.as_str())))
            .filter(|(p, _)| p.active());
        let keys: BTreeSet<_> = prep.clone().flat_map(|(p, owner)| p.keys(owner)).collect();
        if !keys.is_empty() {
            let gate = if prep.clone().any(|(p, _)| p.resource.is_none()) {
                ResourceReuse::AfterRelease(PREP_GATE.into())
            } else {
                ResourceReuse::Shared(PREP_GATE.into())
            };
            self.prep_gate = Some(
                gate.claim(&self.logger)
                    .map_err(super::super::application::reservation_failed)?,
            );
        }
        for key in keys {
            let claim = ResourceReuse::AfterRelease(key.clone())
                .claim(&self.logger)
                .map_err(super::super::application::reservation_failed)?;
            self.claims.insert(key, claim);
        }
        for (prep, owner) in prep {
            check_request(request, &self.app)?;
            let process = (!prep.command.trim().is_empty())
                .then(|| {
                    Process::start_with_environment(
                        &prep.command,
                        self.app.directory.as_deref(),
                        &self.app.environment,
                    )
                })
                .transpose()?;
            self.prepared.push(Prepared {
                process,
                undo: prep.undo.clone(),
                keys: prep.keys(owner),
                resource: prep.resource.clone(),
                setup_complete: false,
            });
            let prepared = self.prepared.last_mut().unwrap();
            if let Some(process) = &prepared.process {
                loop {
                    check_request(request, &self.app)?;
                    match process.root_status(25)? {
                        Some(0) => break,
                        Some(_) => return Err(io::Error::other("Preparation command failed")),
                        None => continue,
                    }
                }
            }
            prepared.setup_complete = true;
        }
        Ok(())
    }

    fn start(&mut self, request: &LaunchRequest) -> io::Result<Decision> {
        check_request(request, &self.app)?;
        self.prepare(request)?;
        let mut environment = self.app.environment_at("RUNNING");
        for command in &self.app.detached {
            check_request(request, &self.app)?;
            Process::detach(command, self.app.directory.as_deref(), &environment)?;
        }
        check_request(request, &self.app)?;
        if let Some((policy, context, _)) = &self.limiter
            && policy.requested(*context)
        {
            self.limit = frame_limiter::windows::prepare(policy, *context, &self.logger);
        }
        check_request(request, &self.app)?;
        let external = self.app.has_command() && external_command(&self.app);
        let launch = super::launch_plan::apply(
            self.launch_plan.take(),
            &self.app,
            external,
            &self.logger,
            |key| {
                let available = std::env::var_os(key).is_none();
                if !available || environment.keys().any(|k| k.eq_ignore_ascii_case(key)) {
                    return false;
                }
                environment.insert(key.into(), "0".into());
                true
            },
        );
        if self.app.has_command() {
            check_request(request, &self.app)?;
            self.start_command(&environment, external)?;
        }
        if let Some((_, _, backend)) = &self.limiter
            && let Some(limit) = &self.limit
        {
            let _ = backend.set(limit.backend());
        }
        Ok(launch)
    }

    fn start_command(
        &mut self,
        environment: &crate::client::actions::Environment,
        external: bool,
    ) -> io::Result<()> {
        if let Some(id) = steam_dispatch_id(&self.app) {
            dispatch_steam(id)?;
        } else if external {
            Process::handoff(
                &self.app.command,
                self.app.directory.as_deref(),
                environment,
            )?;
        } else {
            self.application = Some(Process::start_with_environment(
                &self.app.command,
                self.app.directory.as_deref(),
                environment,
            )?);
            self.started = Some(Instant::now());
            if self
                .application
                .as_ref()
                .unwrap()
                .root_status(100)?
                .is_some_and(|code| code != 0)
            {
                return Err(io::Error::other("Application shell exited unsuccessfully"));
            }
        }
        Ok(())
    }

    fn watch_placement(&mut self, request: &LaunchRequest, context: &ProviderContext) {
        let Some(target) = self.placement.take() else {
            return;
        };
        let Some(app) = &self.application else {
            self.warn_placement("The external launcher did not provide a game process owned by this application job");
            return;
        };
        match app
            .placement_job()
            .and_then(|job| target.watch(context, request.clone(), job))
        {
            Ok(result) => self.placement_result = Some(result),
            Err(_) => self.warn_placement("The owned application placement worker could not start"),
        }
    }

    fn poll_placement(&mut self) {
        let Some(result) = &self.placement_result else {
            return;
        };
        let failure = match result.try_recv() {
            Ok(failure) => failure,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                Some("The application placement worker stopped before reporting a result")
            }
        };
        self.placement_result = None;
        if let Some(reason) = failure {
            self.warn_placement(reason);
        }
    }

    fn warn_placement(&self, reason: &'static str) {
        let _ = self.logger.record_warning(
            Warning::new(
                "Application window placement is unavailable",
                reason,
                "The application may open on another display and the stream continues on the prepared output",
            ).for_operation("application.placement", FailureAction::Degrade)
        );
    }

    fn app_status(&mut self) -> io::Result<Option<ApplicationExit>> {
        let Some(app) = &self.application else {
            return Ok(None);
        };
        let Some(code) = app.root_status(0)? else {
            return Ok(None);
        };
        if self.app.wait_all && app.has_members()? {
            return Ok(None);
        }
        if code != 0 {
            let _ = self.logger.log_warning(
                "Library application exited unsuccessfully",
                &format!("The owned application shell returned exit code {code}"),
                "The host assesses ending the session for this application",
            );
            return Ok(Some(ApplicationExit::Unsuccessful));
        }
        if self.app.auto_detach
            && self
                .started
                .is_some_and(|time| time.elapsed() < Duration::from_secs(5))
        {
            self.finished_early = Some(Decision::explained(&self.logger, Warning::new(
                "Application shell exited shortly after launch",
                "The configured auto-detach policy treats an early successful exit as a possible handoff",
                "The stream stays open until the client quits",
            ).for_operation(POLL_OPERATION, FailureAction::Degrade)));
            return Ok(None);
        }
        Ok(Some(ApplicationExit::Success))
    }
}

impl ApplicationProvider for Provider {
    fn launch(
        &mut self,
        request: &LaunchRequest,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<()> {
        let launch = self.start(request).inspect_err(|error| {
            *decision = Decision::explained(
                &self.logger,
                Warning::new(
                    "Windows application launch failed",
                    &match error.raw_os_error() {
                        Some(code) => format!("Windows could not start or inspect the launch (system error {code})"),
                        None => error.to_string(),
                    },
                    "The application is unavailable for this launch. The host rolls back owned preparation and the client can retry",
                ).for_operation(LAUNCH_OPERATION, FailureAction::FailOperation),
            );
        })?;
        if self.app.has_command() {
            self.watch_placement(request, context);
        }
        let mut degraded = Vec::new();
        if self.app.unsupported_options {
            degraded.push((
                "per-application streaming settings",
                "uses host streaming settings",
            ));
        }
        if self.app.output_requested {
            degraded.push((
                "application output file",
                "starts without writing the requested output file",
            ));
        }
        if self.app.has_command() && external_command(&self.app) {
            degraded.push((
                "external game process ownership",
                "continues until the client quits, and leaves the external game under its launcher",
            ));
        }
        *decision = if degraded.is_empty() {
            launch
        } else {
            let (causes, effects): (Vec<_>, Vec<_>) = degraded.into_iter().unzip();
            Decision::explained(
                &self.logger,
                Warning::new(
                    "Application launch uses reduced capabilities",
                    &format!("Windows could not provide {}", causes.join(", ")),
                    &format!("This launch {}", effects.join(", ")),
                )
                .for_operation(LAUNCH_OPERATION, FailureAction::Degrade),
            )
        };
        Ok(())
    }

    fn poll_exit(&mut self, decision: &mut Decision) -> ProviderResult<Option<ApplicationExit>> {
        self.poll_placement();
        if let Some(previous) = &self.finished_early {
            *decision = previous.clone();
            return Ok(None);
        }
        match self.app_status() {
            Ok(result) => {
                self.status_failure = None;
                *decision = self
                    .finished_early
                    .clone()
                    .unwrap_or_else(Decision::fulfilled);
                Ok(result)
            }
            Err(error) => {
                *decision = self
                    .status_failure
                    .get_or_insert_with(|| {
                        Decision::explained(
                            &self.logger,
                            Warning::new(
                                "Windows application status is unavailable",
                                "The owned process or its Job Object could not be inspected",
                                "The stream continues while the host retries the query",
                            )
                            .for_operation(POLL_OPERATION, FailureAction::FailOperation),
                        )
                    })
                    .clone();
                Err(error.into())
            }
        }
    }

    fn cleanup(&mut self) -> CleanupResult {
        let timeout = Duration::from_secs(self.app.exit_timeout);
        let application_released = self
            .application
            .take()
            .is_none_or(|app| app.stop(timeout).is_ok());
        self.limit.take();
        let mut unresolved_keys = BTreeSet::new();
        let mut unresolved_jobs = BTreeSet::new();
        // Stop setup helpers first. Skip rollback only when a live helper can
        // still mutate that resource. Continue all independently safe rollbacks.
        for prep in &mut self.prepared {
            if prep
                .process
                .take()
                .is_some_and(|process| process.stop(timeout).is_err())
            {
                unresolved_keys.extend(prep.keys.iter().cloned());
                unresolved_jobs.insert(prep.resource.clone());
            }
        }
        let environment = self.app.environment_at("TERMINATING");
        for prep in self.prepared.drain(..).rev() {
            let overlaps = unresolved_jobs.contains(&None)
                || unresolved_jobs.contains(&prep.resource)
                || (prep.resource.is_none() && !unresolved_jobs.is_empty());
            let released = if prep.undo.trim().is_empty() {
                prep.setup_complete
            } else if overlaps {
                false
            } else {
                match undo(&prep.undo, self.app.directory.as_deref(), &environment) {
                    Rollback::Complete => true,
                    Rollback::Failed => false,
                    Rollback::ReleaseUnconfirmed => {
                        unresolved_jobs.insert(prep.resource);
                        false
                    }
                }
            };
            if !released {
                unresolved_keys.extend(prep.keys);
            }
        }
        for (key, claim) in std::mem::take(&mut self.claims) {
            if !unresolved_keys.contains(&key) {
                claim.confirm_release();
            }
        }
        // The gate only represents helpers that could still mutate state.
        // A completed but unsuccessful undo keeps its own keys fenced.
        if let Some(gate) = self.prep_gate.take()
            && unresolved_jobs.is_empty()
        {
            gate.confirm_release();
        }
        if application_released && unresolved_keys.is_empty() {
            Ok(())
        } else {
            Err(CleanupFailure::new(
                "A Windows application Job Object or preparation rollback did not confirm release",
            ))
        }
    }
}

fn check_request(request: &LaunchRequest, app: &App) -> io::Result<()> {
    if request.app_id != app.id {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Application ID did not match",
        ));
    }
    if request.is_cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Application launch was cancelled",
        ));
    }
    Ok(())
}

fn steam_dispatch_id(app: &App) -> Option<u32> {
    const PREFIXES: &[&str] = &[
        "steam://rungameid/",
        "steam steam://rungameid/",
        "steam.exe -applaunch ",
    ];
    let command = app.command.trim();
    let value = PREFIXES.iter().find_map(|prefix| {
        let (start, rest) = command.split_at_checked(prefix.len())?;
        start.eq_ignore_ascii_case(prefix).then_some(rest)
    })?;
    value
        .parse::<u32>()
        .ok()
        .filter(|id| *id != 0 && id.to_string() == value)
}

fn external_command(app: &App) -> bool {
    if app.external_launcher || steam_dispatch_id(app).is_some() {
        return true;
    }
    let command = app.command.trim_start();
    let executable = match command.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"').map(|(path, _)| path),
        None => command.split_whitespace().next(),
    };
    executable
        .and_then(|path| path.rsplit(['/', '\\']).next())
        .is_some_and(|name| {
            name.eq_ignore_ascii_case("steam.exe") || name.eq_ignore_ascii_case("steam")
        })
}

enum Rollback {
    Complete,
    Failed,
    ReleaseUnconfirmed,
}

fn undo(
    command: &str,
    directory: Option<&str>,
    environment: &crate::client::actions::Environment,
) -> Rollback {
    let Ok(process) = Process::start_with_environment(command, directory, environment) else {
        return Rollback::Failed;
    };
    let timeout = Duration::from_secs(20);
    let deadline = Instant::now() + timeout;
    let mut complete = false;
    if matches!(process.root_status(timeout.as_millis() as u32), Ok(Some(0))) {
        loop {
            match process.has_members() {
                Ok(false) => {
                    complete = true;
                    break;
                }
                Ok(true) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => break,
            }
        }
    }
    if process.stop(Duration::from_millis(250)).is_err() {
        Rollback::ReleaseUnconfirmed
    } else if complete {
        Rollback::Complete
    } else {
        Rollback::Failed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::moonlight::{application, library};
    use serde_json::json;
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::atomic::AtomicBool,
        thread,
        time::{SystemTime, UNIX_EPOCH},
    };

    struct Directory(PathBuf);

    impl Directory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "vibeshine-application-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn wait_for(&self, file: &str) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !Path::new(&self.0).join(file).exists() {
                assert!(Instant::now() < deadline, "{file} did not appear");
                thread::sleep(Duration::from_millis(10));
            }
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn launch_plan_defaults_are_private_to_the_windows_game() {
        use crate::moonlight::extensions::Leased;
        use vibeshine_sdk::session::processing::LaunchPlan;

        let folder = Directory::new();
        let record = |file: &str| {
            // SET treats trailing spaces as part of the queried name and
            // reports failure for an unset variable. Only the game needs it.
            format!(
                "set SDL_RENDER_VSYNC>{file}&\
                 (if defined SDL_VIDEO_MINIMIZE_ON_FOCUS_LOSS set SDL_VIDEO_MINIMIZE_ON_FOCUS_LOSS>>{file})&\
                 echo ok>{file}-ready"
            )
        };
        let mut app = library::catalog_records(&[json!({
            "uuid": "windows-launch-plan",
            "name": "Windows launch plan",
            "working-dir": folder.0,
            "cmd": record("game"),
            "prep-cmd": [{"do":record("prep"), "undo":record("undo"), "resource":"test.windows.launch-plan"}],
            "detached": [record("detached")],
            "auto-detach": false,
            "exit-timeout": 0
        })]).remove(0);
        app.environment
            .insert("SDL_RENDER_VSYNC".into(), "1".into());
        let inherited = std::env::var("SDL_VIDEO_MINIMIZE_ON_FOCUS_LOSS").ok();
        let logger = Logger::stderr("Windows launch plan test");
        let request = LaunchRequest::new(app.id, Arc::new(AtomicBool::new(false)));
        let resource = library::resource(&app);
        let (lease, _) = Leased::for_test(LaunchPlan::new(app.id, 17, true, true).unwrap());
        let provider =
            Provider::new(app, vec![], logger.clone(), None).with_launch_plan(Some(lease));
        let running = application::launch(provider, request, logger, resource).unwrap();
        folder.wait_for("game-ready");
        folder.wait_for("detached-ready");
        drop(running);
        folder.wait_for("undo-ready");
        for file in ["prep", "game", "detached", "undo"] {
            let settings = fs::read_to_string(folder.0.join(file)).unwrap();
            let value = |key: &str| {
                settings
                    .lines()
                    .filter_map(|line| line.split_once('='))
                    .find_map(|(name, value)| name.eq_ignore_ascii_case(key).then_some(value))
            };
            let expected = if file == "game" {
                inherited.as_deref().or(Some("0"))
            } else {
                inherited.as_deref()
            };
            assert_eq!(value("SDL_VIDEO_MINIMIZE_ON_FOCUS_LOSS"), expected);
            assert_eq!(value("SDL_RENDER_VSYNC"), Some("1"));
        }
        assert_eq!(
            std::env::var("SDL_VIDEO_MINIMIZE_ON_FOCUS_LOSS").ok(),
            inherited
        );
    }

    #[test]
    fn windows_application_worker_observes_exit_and_runs_rollback() {
        let folder = Directory::new();
        let app = library::catalog_records(&[json!({
            "uuid": "windows-owned-lifecycle",
            "name": "Windows fixture",
            "working-dir": folder.0,
            "cmd": "type prepared>started",
            "prep-cmd": [{"do":"echo prepared>prepared", "undo":"echo undone>undone", "resource":"test.windows.owned-lifecycle"}],
            "auto-detach": false,
            "exit-timeout": 0
        })])
        .remove(0);
        let logger = Logger::stderr("Windows application test");
        let app_id = app.id;
        let resource = library::resource(&app);
        let mut running = application::launch(
            Provider::new(app, vec![], logger.clone(), None),
            LaunchRequest::new(app_id, Arc::new(AtomicBool::new(false))),
            logger,
            resource,
        )
        .unwrap();
        folder.wait_for("started");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(exit) = running.poll_exit() {
                assert_eq!(exit, ApplicationExit::Success);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "application exit was not observed"
            );
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            std::fs::read_to_string(folder.0.join("started"))
                .unwrap()
                .trim(),
            "prepared"
        );
        assert!(!folder.0.join("undone").exists());
        drop(running);
        folder.wait_for("undone");
    }

    #[test]
    fn windows_application_failed_undo_only_fences_its_own_resources() {
        use vibeshine_sdk::lifecycle::ReuseBlocked;
        let folder = Directory::new();
        let logger = Logger::stderr("Windows rollback test");
        let app = |uuid: &str, resource: &str, undo: &str| {
            library::catalog_records(&[json!({
                "uuid": uuid, "name": uuid, "working-dir": folder.0,
                "prep-cmd": [{"do":"exit /b 0", "undo":undo, "resource":resource}],
                "exit-timeout": 0,
            })])
            .remove(0)
        };
        let launch = |app: App| {
            let resource = library::resource(&app);
            let request = LaunchRequest::new(app.id, Arc::new(AtomicBool::new(false)));
            application::launch(
                Provider::new(app, vec![], logger.clone(), None),
                request,
                logger.clone(),
                resource,
            )
        };
        let failed = app(
            "windows-undo-failed",
            "test.windows.failed-undo",
            "exit /b 9",
        );
        let owner = local_prep(&failed);
        drop(launch(failed).unwrap());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match ResourceReuse::AfterRelease(owner.clone()).claim(&logger) {
                Err(ReuseBlocked::Owned) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(ReuseBlocked::ReleaseUnconfirmed) => break,
                _ => panic!("the failed undo must fence its owner"),
            }
        }
        assert!(launch(app("windows-undo-conflict", "test.windows.failed-undo", "")).is_err());
        drop(
            launch(app(
                "windows-undo-independent",
                "test.windows.isolated",
                "echo ok>independent",
            ))
            .unwrap(),
        );
        folder.wait_for("independent");
    }

    #[test]
    fn windows_application_worker_recovers_from_failed_preparation() {
        let folder = Directory::new();
        let logger = Logger::stderr("Windows preparation test");
        let start = |command: &str| {
            let app = library::catalog_records(&[json!({
                "uuid": "windows-preparation-retry",
                "name": "Preparation",
                "working-dir": folder.0,
                "cmd": "echo started>started",
                "prep-cmd": [{"do": command, "undo": "echo rolled-back>rolled-back", "resource":"test.windows.preparation-retry"}],
            })])
            .remove(0);
            let app_id = app.id;
            let resource = library::resource(&app);
            application::launch(
                Provider::new(app, vec![], logger.clone(), None),
                LaunchRequest::new(app_id, Arc::new(AtomicBool::new(false))),
                logger.clone(),
                resource,
            )
        };
        assert!(start("exit /b 9").is_err());
        folder.wait_for("rolled-back");
        fs::remove_file(folder.0.join("rolled-back")).unwrap();
        assert!(!folder.0.join("started").exists());
        let deadline = Instant::now() + Duration::from_secs(5);
        let running = loop {
            if let Ok(running) = start("exit /b 0") {
                break running;
            }
            assert!(
                Instant::now() < deadline,
                "application resource remained fenced"
            );
            thread::sleep(Duration::from_millis(10));
        };
        folder.wait_for("started");
        drop(running);
        folder.wait_for("rolled-back");
    }

    #[test]
    fn unverified_monitor_warns_without_failing_the_application_worker() {
        let folder = Directory::new();
        let (warnings, received) = std::sync::mpsc::channel();
        let logger = Logger::with_diagnostics(move |diagnostic| {
            if let vibeshine_sdk::logging::Diagnostic::Warning(warning) = diagnostic
                && warning.operation == "application.placement"
            {
                let _ = warnings.send(warning.clone());
            }
            Ok(())
        });
        let app = library::catalog_records(&[json!({
            "uuid":"windows-placement-monitor-mismatch",
            "name":"Placement fixture",
            "working-dir":folder.0,
            "cmd":"echo started>started"
        })])
        .remove(0);
        let resource = library::resource(&app);
        let request = LaunchRequest::new(app.id, Arc::new(AtomicBool::new(false)));
        let target = WindowsPlacement::new(r"\\.\DISPLAY1".into(), "incorrect interface".into());
        let mut running = application::launch(
            Provider::new(app, vec![], logger.clone(), Some(target)),
            request,
            logger,
            resource,
        )
        .unwrap();
        folder.wait_for("started");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert_eq!(running.poll_exit(), None);
            if let Ok(warning) = received.try_recv() {
                assert!(warning.outcome.contains("stream continues"));
                break;
            }
            assert!(
                Instant::now() < deadline,
                "placement degradation was not reported"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn retiring_a_job_leaves_an_independent_application_running() {
        let first = Directory::new();
        let other = Directory::new();
        fs::write(first.0.join("job-fixture"), []).unwrap();
        fs::write(other.0.join("job-fixture"), []).unwrap();
        let executable = std::env::current_exe().unwrap();
        let command = format!(
            "\"{}\" --exact moonlight::library::windows::tests::job_child --ignored",
            executable.display()
        );
        let owned = Process::start(&command, first.0.to_str()).unwrap();
        let independent = Process::start(&command, other.0.to_str()).unwrap();
        first.wait_for("child-running");
        other.wait_for("child-running");
        assert!(owned.has_members().unwrap());
        assert!(independent.has_members().unwrap());
        owned.stop(Duration::from_secs(1)).unwrap();
        assert!(independent.has_members().unwrap());
        independent.stop(Duration::from_secs(1)).unwrap();
    }

    #[test]
    #[ignore = "invoked as a disposable process by the Job Object test"]
    fn job_child() {
        if Path::new("job-fixture").is_file() {
            fs::write("child-running", []).unwrap();
            thread::sleep(Duration::from_secs(15));
        }
    }

    #[test]
    fn steam_handoff_accepts_only_known_numeric_forms() {
        let app = |command: &str| {
            library::catalog_records(&[json!({
                "uuid":"steam-handoff", "name":"Steam", "cmd": command
            })])
            .remove(0)
        };
        let project = |command: &str| steam_dispatch_id(&app(command));
        assert_eq!(project("steam.exe -applaunch 42"), Some(42));
        assert_eq!(project("steam steam://rungameid/42"), Some(42));
        assert_eq!(project("steam://rungameid/42"), Some(42));
        assert_eq!(project("STEAM://RUNGAMEID/42"), Some(42));
        assert_eq!(project("steam://rungameid/042"), None);
        assert_eq!(project("other.exe --test 42"), None);
        assert_eq!(project("steam.exe -applaunch 42 & echo test"), None);
        assert!(external_command(&app(
            r#""C:\Program Files\Steam\steam.exe" -applaunch 42"#
        )));
        assert!(!external_command(&app(r#""C:\Games\Game.exe" --steam"#)));
    }
}
