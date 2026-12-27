use super::{Record, RequiredChannel, Status, legacy_allowed, platform, register, write};
use crate::{
    Database, Error, VerifiedModule,
    interfaces::{Grant, WorkerAccount, WorkerMedia, display},
};
use rusqlite::{Connection, params};
use std::{
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use vibeshine_sdk::privileges::{Level, NativeApproval, Operation, WORKER_INTERFACE, WORKER_MAJOR};
use vibeshine_sdk_sandbox::Supervision;
pub(crate) use vibeshine_sdk_security::Lease as ActivationGate;
use vibeshine_sdk_security::{Binding, Mediator};

/// Selection comes from the trusted caller, never the worker's environment.
/// Keep operation grants separate from the concrete account and endpoints.
pub(crate) struct Deployment<'a> {
    role: String,
    account: WorkerAccount,
    grants: &'a [Grant],
    media: Option<&'a WorkerMedia>,
    display: Option<&'a display::Target>,
    channels: Vec<&'static str>,
    required: Option<RequiredChannel<'static>>,
}

impl<'a> Deployment<'a> {
    pub fn standalone(account: WorkerAccount, protected: bool) -> Self {
        let deployment = Self::new(
            if protected {
                "protected worker"
            } else {
                "standalone worker"
            },
            account,
        )
        .channel("state", true)
        .channel("settings", true);
        if protected {
            deployment.requiring("protected")
        } else {
            deployment
        }
    }

    pub fn new(role: impl Into<String>, account: WorkerAccount) -> Self {
        Self {
            role: role.into(),
            account,
            grants: &[],
            media: None,
            display: None,
            channels: vec![],
            required: None,
        }
    }

    pub fn services(mut self, grants: &'a [Grant]) -> Self {
        self.grants = grants;
        self
    }

    pub fn media(mut self, media: &'a WorkerMedia) -> Self {
        self.media = Some(media);
        self.channel(
            "network",
            !media.udp_peers.is_empty() || !media.tcp_peers.is_empty(),
        )
        .channel("encoder", media.encoder.is_some())
        .channel("gpu", media.gpu.is_some())
    }

    pub fn display(mut self, target: Option<&'a display::Target>) -> Self {
        self.display = target;
        self
    }

    pub fn channel(mut self, channel: &'static str, available: bool) -> Self {
        if available && !self.channels.contains(&channel) {
            self.channels.push(channel);
        }
        self
    }

    pub fn plans(
        mut self,
        channels: Vec<&'static str>,
        scope: &crate::interfaces::ProcessingScope,
    ) -> Self {
        scope.describe(&mut self.role, &channels);
        for channel in channels {
            self = self.channel(channel, true);
        }
        self
    }

    /// A route that delivers frames or opens the protected store cannot
    /// start at all without its corresponding mandatory channel.
    pub fn requiring(mut self, channel: &'static str) -> Self {
        self.required = Some(RequiredChannel {
            operation: channel,
            user_only: false,
        });
        self.channel(channel, true)
    }

    /// A live media role cannot acquire broader authority through a package
    /// update. The restriction also applies to first launch and reapproval.
    #[cfg(target_os = "linux")]
    pub fn requiring_user(mut self, channel: &'static str) -> Self {
        self.required = Some(RequiredChannel {
            operation: channel,
            user_only: true,
        });
        self.channel(channel, true)
    }

    fn describe(&self, module: &VerifiedModule) -> Result<(String, Vec<Operation>), Error> {
        let mut offered = self
            .grants
            .iter()
            .filter(|g| g.interface != WORKER_INTERFACE)
            .filter(|g| {
                !display::reserved(&g.interface)
                    || (self.display.is_some() && display::supported(g))
            })
            .map(|g| Operation {
                interface: g.interface.clone(),
                major: g.major,
                operation: g.operation.clone(),
            })
            .collect::<Vec<_>>();
        offered.extend(self.channels.iter().map(|name| Operation {
            interface: WORKER_INTERFACE.into(),
            major: WORKER_MAJOR,
            operation: (*name).into(),
        }));
        offered.extend_from_slice(module.files.operations());
        if let Some(media) = self.media {
            offered.extend(media.peer_operations()?);
        }
        offered.sort_unstable();
        offered.dedup();
        #[cfg(windows)]
        let mut scope = {
            let _ = self.account;
            if self
                .media
                .is_some_and(|m| m.encoder.is_some() || m.gpu.is_some())
            {
                return Err("Windows isolated workers do not support media device grants".into());
            }
            format!(
                "{} · AppContainer · account {}",
                self.role,
                vibeshine_sdk_sandbox::windows::account()?
            )
        };
        #[cfg(target_os = "linux")]
        let mut scope = format!(
            "{} · UID {} GID {}",
            self.role, self.account.uid, self.account.gid
        );
        if module.native_registration() {
            if module.graph.is_none()
                || module.tracks_updates()
                || self.required.is_some()
                || module
                    .privilege_request()
                    .is_none_or(|r| r.level != Level::Root)
            {
                return Err("expected a pinned native interface provider or layer".into());
            }
            scope = super::native::scope(&self.role)?;
        }
        if let Some(channel) = self.required {
            if channel.user_only {
                scope.push_str(" · User only");
            }
            scope.push_str(&format!(
                " · requires vibeshine.worker v1 {}",
                channel.operation
            ));
        }
        if let Some(binding) = &module.graph {
            scope.push_str(&format!(" · graph {}", binding.digest));
        }
        if let Some(selector) = &module.session_scope {
            if !self.channels.iter().any(|name| name.ends_with("_plan")) {
                return Err("a session scope requires a registered session plan".into());
            }
            scope.push_str(&format!(
                " · session scope {}",
                serde_json::to_string(selector)?
            ));
        }
        if let Some(target) = self.display
            && offered.iter().any(|op| display::reserved(&op.interface))
        {
            scope.push_str(&format!(" · display {}", serde_json::to_string(target)?));
        }
        if !module.files.operations().is_empty() {
            scope.push_str(&format!(" · files {}", module.files.scope()));
        }
        if let Some(media) = self.media {
            let split = media.gpu.is_some()
                || module.privilege_request().is_some_and(|r| {
                    r.required
                        .iter()
                        .chain(&r.optional)
                        .any(|op| op.interface == WORKER_INTERFACE && op.operation == "gpu")
                });
            if split
                && media
                    .encoder
                    .as_ref()
                    .is_some_and(|d| !d.render_node.as_os_str().is_empty())
            {
                return Err(
                    "use media.gpu instead of encoder.render_node for a separate GPU permission"
                        .into(),
                );
            }
            if let Some(node) = &media.gpu {
                let minor = node
                    .to_str()
                    .and_then(|s| s.strip_prefix("/dev/dri/renderD"))
                    .and_then(|s| s.parse::<u32>().ok())
                    .filter(|&minor| minor >= 128)
                    .ok_or("expected a DRM render node")?;
                if node.as_os_str() != std::ffi::OsStr::new(&format!("/dev/dri/renderD{minor}")) {
                    return Err("expected a canonical DRM render node".into());
                }
                scope.push_str(&format!(" · GPU {}", node.display()));
            }
            if !media.udp_peers.is_empty() || !media.tcp_peers.is_empty() {
                scope.push_str(&format!(
                    " · UDP {:?} TCP {:?}",
                    media.udp_peers, media.tcp_peers
                ));
            }
            if !media.peers.is_empty() {
                scope.push_str(&format!(
                    " · peers {}",
                    serde_json::to_string(&media.peers)?
                ));
            }
            if let Some(device) = &media.encoder {
                scope.push_str(&format!(" · device {}", serde_json::to_string(device)?));
            }
        }
        // A change in configured services or channel scope requires review,
        // even if the currently selected subset did not change.
        use sha2::{Digest, Sha256};
        let digest = if module.combinations.is_empty() {
            Sha256::digest(serde_json::to_vec(&offered)?)
        } else {
            // Standalone encoder configurations have no interface graph hash.
            Sha256::digest(serde_json::to_vec(&(&offered, &module.combinations))?)
        };
        scope.push_str(&format!(
            " · grants {}",
            data_encoding::HEXLOWER.encode(&digest)
        ));
        if scope.len() > 8192 || offered.len() > 512 {
            return Err("worker scope is too large".into());
        }
        Ok((scope, offered))
    }

    pub fn authorize(
        self,
        module: &VerifiedModule,
        db: Option<&Database>,
    ) -> Result<Option<Activation>, Error> {
        self.resolve(module, db)
            .map_err(|e| -> Error { Box::new(super::Blocked(e)) })
            .inspect_err(|_| {
                let logger = crate::diagnostic_logger(module.owner());
                if module.native_registration() {
                    let _ = logger.log_warning(
                        "Native Root provider or layer unavailable",
                        "The host could not confirm its privileged identity, local approval and matching startup pin",
                        "This plugin will not start. Check the reviewed deployment and trusted host arguments.",
                    );
                    return;
                }
                let _ = logger.log_warning(
                    "Worker permission check failed",
                    "The current package and deployment lack a usable operator decision",
                    "This worker will not start. Review plugin permissions and the configured resources.",
                );
            })
    }

    pub fn preview(
        &self,
        module: &VerifiedModule,
        db: &Database,
    ) -> Result<Option<super::Review>, Error> {
        Ok(self.record(module, Some(db))?.map(|(r, _)| r))
    }
    fn record(
        &self,
        module: &VerifiedModule,
        db: Option<&Database>,
    ) -> Result<Option<Record>, Error> {
        let governed = module.privilege_request().is_some();
        if !governed && !module.combinations.is_empty() {
            return Err(
                "permission combination rules require a signed v2 or v3 declaration".into(),
            );
        }
        if self.media.is_some_and(|m| !m.peers.is_empty())
            && module
                .privilege_request()
                .is_none_or(|r| r.level == Level::Root)
        {
            return Err("named peers require a signed, isolated v2 or v3 worker".into());
        }
        if !governed && self.required.is_some_and(|channel| channel.user_only) {
            return Err("this worker role requires a signed User v2 or v3 declaration".into());
        }
        #[cfg(windows)]
        if !governed {
            return Err("Windows isolated workers require a signed v2 or v3 declaration".into());
        }
        let Some(db) = db else {
            if governed {
                return Err("reviewed worker requires an operator permission database".into());
            }
            return Ok(None);
        };
        if !governed && !module.tracks_updates() {
            return db.read_builtin(|tx| {
                if !legacy_allowed(tx, module.owner())? {
                    return Err("refusing downgrade to an ungoverned worker".into());
                }
                Ok(None)
            });
        }
        let (scope, offered) = self.describe(module)?;
        let deployment = super::DeploymentPolicy {
            offered,
            elevated: module.admin_operations.clone(),
            combinations: module.combinations.clone(),
            scoped_user: module.session_scope.is_some(),
            files: module.files.paths().clone(),
        };
        write(db, |tx| {
            if !governed && !legacy_allowed(tx, module.owner())? {
                return Err("refusing downgrade to an ungoverned worker".into());
            }
            let scope = super::renewal::deployment_scope(tx, module, scope)?;
            if module.tracks_updates() {
                let inserted = tx.execute(
                    "INSERT OR IGNORE INTO worker_deployments(owner,platform,scope,available,required_channel)
                  VALUES(?1,?2,?3,?4,?5)",
                    params![
                        module.owner(),
                        platform(),
                        scope,
                        serde_json::to_string(&deployment)?,
                        self.required.map(RequiredChannel::encode)
                    ],
                )?;
                // Older deployments pinned these paths in the scope without
                // saving labels for future update reviews. Preserve their
                // exact offered operations, policy and required channel.
                if inserted == 0 && !deployment.files.is_empty() {
                    let saved: String = tx.query_row(
                        "SELECT available FROM worker_deployments
                         WHERE owner=?1 AND platform=?2 AND scope=?3",
                        params![module.owner(), platform(), scope],
                        |r| r.get(0),
                    )?;
                    let mut prior: super::DeploymentPolicy = serde_json::from_str(&saved)?;
                    if prior.files.is_empty() {
                        prior.files.clone_from(&deployment.files);
                        tx.execute(
                            "UPDATE worker_deployments SET available=?4
                             WHERE owner=?1 AND platform=?2 AND scope=?3",
                            params![
                                module.owner(),
                                platform(),
                                scope,
                                serde_json::to_string(&prior)?
                            ],
                        )?;
                    }
                }
            }
            governed
                .then(|| register(tx, module, &scope, &deployment, self.required))
                .transpose()
        })
    }
    fn resolve(
        &self,
        module: &VerifiedModule,
        db: Option<&Database>,
    ) -> Result<Option<Activation>, Error> {
        let Some(record) = self.record(module, db)? else {
            return Ok(None);
        };
        let activation = Activation::new(
            db.ok_or("worker permission database unavailable")?,
            record,
            module,
        )?;
        if self.required.is_some_and(|channel| {
            !activation.allows_worker(channel.operation)
                || (channel.user_only
                    && activation.level() != vibeshine_sdk::privileges::Level::User)
        }) {
            return Err("worker lacks the mandatory operation for its configured role".into());
        }
        Ok(Some(activation))
    }
}

// Index only live generations. A worker keeps its exact original decision,
// never a mutable view that might inherit a later approval.
static LIVE: Mutex<Vec<Weak<Live>>> = Mutex::new(Vec::new());
struct Live {
    artifact: String,
    generation: String,
    mediator: Mediator,
    confirmed: AtomicBool,
    reader: Mutex<Connection>,
    logger: vibeshine_sdk::logging::Logger,
}

// A missing generation is an ordinary withdrawal. Keep storage failures
// distinguishable without logging paths, SQLite text or approval tokens.
fn generation_present(reader: &Mutex<Connection>, generation: &str) -> Result<bool, &'static str> {
    use rusqlite::ErrorCode;
    // SQLite's busy handler does not cover SQLITE_LOCKED. Bound the whole
    // retry sequence, including readers on a rollback-journal database.
    // A retry must verify this exact generation, never a replacement approval.
    let deadline = Instant::now() + Duration::from_millis(500);
    let db = reader
        .lock()
        .map_err(|_| "The approval reader is unavailable")?;
    loop {
        let error = match db.query_row(
            "SELECT EXISTS(SELECT 1 FROM worker_permissions WHERE generation=?1)",
            [generation],
            |row| row.get(0),
        ) {
            Ok(present) => return Ok(present),
            Err(error) => error,
        };
        if !matches!(
            error.sqlite_error_code(),
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
        ) {
            return Err("The approval database could not be read");
        }
        if Instant::now() >= deadline {
            return Err("The approval database remained locked during the permission check");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub(super) fn invalidate(generation: &str) {
    LIVE.lock()
        .unwrap_or_else(|p| p.into_inner())
        .retain(|weak| {
            let Some(live) = weak.upgrade() else {
                return false;
            };
            if live.generation == generation {
                live.mediator.revoke();
                return false;
            }
            true
        });
}

#[derive(Clone)]
pub(crate) struct Activation(Arc<Live>);

impl Activation {
    fn new(
        db: &Database,
        (review, generation): Record,
        module: &VerifiedModule,
    ) -> Result<Self, Error> {
        let Some(generation) = generation else {
            return Err(match review.status {
                Status::Pending => "worker is pending operator approval",
                Status::Unsupported => "worker level or required role capability is unsupported",
                _ => "worker permission denied or revoked",
            }
            .into());
        };
        if review.status != Status::Approved {
            return Err("worker has no current operator decision".into());
        }
        let request = &review.request;
        let mut policy = super::policy(&review.available, &module.admin_operations)?;
        policy.restrict_combinations(&review.combinations)?;
        let mediator = match (request.level, &module.native_trust) {
            (Level::Root, Some(pins)) => {
                pins.check(&review, &generation)?;
                let native = NativeApproval::new(
                    review.owner,
                    review.artifact.clone(),
                    review.revision,
                    review.approved,
                )?;
                policy.activate_native_confirmed(
                    review.scope,
                    request,
                    native,
                    &review.confirmed_combinations,
                )?
            }
            (Level::Root, None) | (_, Some(_)) => {
                return Err("worker execution path does not match the approved level".into());
            }
            (_, None) => policy.activate_confirmed(
                Binding {
                    owner: review.owner,
                    scope: review.scope,
                    revision: review.revision,
                },
                request,
                review.approved,
                &review.confirmed_combinations,
            )?,
        };
        // An independent, bounded read-only connection keeps supervision
        // outside the streaming path and the main state connection's mutex.
        let reader = db.approval_reader()?;
        let this = Self(Arc::new(Live {
            artifact: review.artifact,
            generation,
            mediator,
            reader: Mutex::new(reader),
            logger: crate::diagnostic_logger(module.owner()),
            confirmed: AtomicBool::new(false),
        }));
        {
            let mut live = LIVE.lock().unwrap_or_else(|p| p.into_inner());
            live.retain(|p| p.strong_count() > 0);
            live.push(Arc::downgrade(&this.0));
        }
        if !this.refresh() {
            return Err("worker approval changed before launch".into());
        }
        Ok(this)
    }

    pub fn mediator(&self) -> &Mediator {
        &self.0.mediator
    }
    pub fn confirm(&self) {
        self.0.confirmed.store(true, Ordering::Release);
    }
    pub fn stop(&self) {
        self.0.mediator.revoke();
    }
    pub fn active(&self) -> bool {
        self.0.mediator.active()
    }
    // Execution kind is immutable even after revocation. Never switch a
    // retiring process to the other launcher.
    pub fn is_native(&self) -> bool {
        self.level() == Level::Root
    }
    pub fn is_admin(&self) -> bool {
        self.active() && matches!(self.level(), Level::Admin | Level::Root)
    }
    pub fn user_gate(&self, channel: &str) -> Option<ActivationGate> {
        let mediator = &self.0.mediator;
        if self.level() != Level::User {
            return None;
        }
        mediator.lease(
            &mediator.binding().scope,
            WORKER_INTERFACE,
            WORKER_MAJOR,
            channel,
        )
    }
    pub fn has_files(&self) -> bool {
        self.mediator().grants().operations().iter().any(|op| {
            op.interface == WORKER_INTERFACE
                && vibeshine_sdk::privileges::FileAction::parse(&op.operation).is_some()
        })
    }
    pub fn has_peers(&self) -> bool {
        self.mediator().grants().operations().iter().any(|op| {
            op.interface == WORKER_INTERFACE
                && vibeshine_sdk::privileges::NetworkTransport::parse(&op.operation).is_some()
        })
    }
    pub fn allows_worker(&self, operation: &str) -> bool {
        self.0.mediator.allows_worker(operation)
    }
    pub fn allows_service(&self, g: &Grant) -> bool {
        g.interface != WORKER_INTERFACE
            && self.0.mediator.allows(&g.interface, g.major, &g.operation)
    }
    pub fn refresh(&self) -> bool {
        if !self.active() {
            return false;
        }
        let checked = generation_present(&self.0.reader, &self.0.generation);
        if checked != Ok(true) {
            self.0.mediator.revoke();
            if let Err(reason) = checked {
                vibeshine_sdk::lifecycle::warn_within(
                    &self.0.logger,
                    reason,
                    "Worker approval could not be verified",
                    "This worker can no longer use its grants. Start it again after storage recovers.",
                    Duration::ZERO,
                );
            }
        }
        self.active()
    }
}

/// Supervision refreshes the durable decision off the streaming thread.
/// Dispatch always consults the original, immutable SDK activation.
impl Supervision for Activation {
    fn owner(&self) -> Option<&str> {
        Some(&self.0.mediator.binding().owner)
    }
    fn snapshot(&self) -> vibeshine_sdk_sandbox::Snapshot<'_> {
        self.0.mediator.snapshot()
    }
    fn active(&self) -> bool {
        self.active()
    }
    fn refresh(&self) -> bool {
        self.refresh()
    }
    fn stop(&self) {
        self.stop();
    }
    fn confirm(&self) {
        self.confirm();
    }
    fn allows(&self, interface: &str, major: u16, operation: &str) -> bool {
        self.0.mediator.allows(interface, major, operation)
    }
}

pub(crate) fn check_launch(
    module: &VerifiedModule,
    activation: Option<&Activation>,
) -> Result<(), Error> {
    match (module.privilege_request(), activation) {
        (None, None) if !module.native_registration() => Ok(()),
        (Some(request), Some(a))
            if a.is_native() == module.native_registration()
                && a.level() == request.level
                && a.0.mediator.binding().owner == module.owner()
                && a.0.artifact == module.artifact_digest()
                && a.refresh() =>
        {
            Ok(())
        }
        _ => {
            let _ = crate::diagnostic_logger(module.owner()).log_warning(
                "Worker approval changed",
                "A launch check could not confirm the approved revision",
                "This launch was cancelled. Review permissions before retrying.",
            );
            Err("no current approval for the selected worker".into())
        }
    }
}

/// Runtime evidence is process-local and never persisted with a decision.
pub(super) fn observed(
    review: &super::Review,
    generation: Option<&str>,
) -> Option<super::Isolation> {
    let native = review.request.level == Level::Root;
    if native && review.status == Status::Unsupported {
        return None;
    }
    let active = generation.map_or(0, |generation| {
        LIVE.lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|v| {
                v.generation == generation
                    && v.confirmed.load(Ordering::Acquire)
                    && v.mediator.active()
            })
            .count()
    });
    Some(super::Isolation {
        backend: if native {
            "native"
        } else if cfg!(windows) {
            "appcontainer"
        } else {
            "bubblewrap"
        }
        .into(),
        active,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::OpenFlags;
    use vibeshine_sdk::{logging::Logger, privileges::NetworkTransport};
    use vibeshine_sdk_security::Request;

    #[test]
    fn locked_approval_store_retires_the_original_sender_even_after_recovery() -> Result<(), Error>
    {
        let path = std::env::temp_dir().join(format!("approval-{}.sqlite", getrandom::u64()?));
        let db = Database::open(&path)?;
        write(&db, |tx| {
            tx.execute(
                "INSERT INTO worker_permissions(owner,platform,scope,artifact,review,generation)
                VALUES('sender','test','play','package','{}','original')",
                [],
            )?;
            Ok(())
        })?;
        let request = Request {
            required: vec![NetworkTransport::Udp.operation("video")?],
            ..Default::default()
        };
        let mediator = super::super::policy(&request.required, &[])?.activate(
            Binding {
                owner: "sender".into(),
                scope: "play".into(),
                revision: 1,
            },
            &request,
            request.required.clone(),
        )?;
        let (send, receive) = std::sync::mpsc::channel();
        let reader = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        reader.busy_timeout(Duration::from_millis(5))?;
        let activation = Activation(Arc::new(Live {
            artifact: "package".into(),
            generation: "original".into(),
            mediator,
            confirmed: AtomicBool::new(true),
            reader: Mutex::new(reader),
            logger: Logger::new(move |failure| {
                let _ = send.send(failure.reason.clone());
                Err(std::io::ErrorKind::BrokenPipe.into())
            }),
        }));
        assert!(activation.refresh());
        let lease = activation.user_gate("network.udp.video").unwrap();
        let writer = Connection::open(&path)?;
        // Exercise the rollback-journal fallback. A transient lock is
        // neither a withdrawal nor permission to return a cached success.
        writer.execute_batch("BEGIN EXCLUSIVE")?;
        std::thread::scope(|scope| -> Result<(), Error> {
            let checked = scope.spawn(|| activation.refresh());
            std::thread::sleep(Duration::from_millis(150));
            assert!(!checked.is_finished());
            writer.execute_batch("ROLLBACK")?;
            assert!(checked.join().unwrap());
            Ok(())
        })?;
        assert!(lease.active());
        writer.execute_batch("BEGIN EXCLUSIVE")?;
        assert!(!activation.refresh());
        assert!(!lease.active());
        writer.execute_batch("ROLLBACK")?;
        assert!(
            receive
                .recv_timeout(Duration::from_secs(2))?
                .contains("locked")
        );
        assert_eq!(
            generation_present(&activation.0.reader, "original"),
            Ok(true)
        );
        assert_eq!(
            generation_present(&activation.0.reader, "removed"),
            Ok(false)
        );
        assert!(!activation.refresh());
        assert!(!lease.active());
        writer.execute_batch("BEGIN EXCLUSIVE; UPDATE worker_permissions SET generation='new'")?;
        std::thread::scope(|scope| -> Result<(), Error> {
            let checked = scope.spawn(|| generation_present(&activation.0.reader, "original"));
            std::thread::sleep(Duration::from_millis(100));
            writer.execute_batch("COMMIT")?;
            assert_eq!(checked.join().unwrap(), Ok(false));
            Ok(())
        })?;
        drop((writer, activation, db));
        std::fs::remove_file(path)?;
        Ok(())
    }
}
