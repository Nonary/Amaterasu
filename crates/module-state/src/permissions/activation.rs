use super::{Record, RequiredChannel, Status, legacy_allowed, platform, register, write};
use crate::{
    Database, Error, VerifiedModule,
    interfaces::{Grant, WorkerAccount, WorkerMedia, display},
};
use rusqlite::{Connection, OpenFlags, params};
use std::{
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use vibeshine_sdk::privileges::{
    EffectiveGrants, Level, NativeApproval, Operation, WORKER_INTERFACE, WORKER_MAJOR,
};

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
        offered.sort_unstable();
        offered.dedup();
        #[cfg(windows)]
        let mut scope = {
            let _ = self.account;
            if self.media.is_some_and(|m| {
                !m.udp_peers.is_empty() || !m.tcp_peers.is_empty() || m.encoder.is_some()
            }) {
                return Err(
                    "Windows isolated workers do not support media device or peer grants".into(),
                );
            }
            format!(
                "{} · AppContainer · account {}",
                self.role,
                vibeshine_worker_windows::account()?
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
            scope.push_str(&format!(" · graph {binding}"));
        }
        if let Some(target) = self.display
            && offered.iter().any(|op| display::reserved(&op.interface))
        {
            scope.push_str(&format!(" · display {}", serde_json::to_string(target)?));
        }
        if let Some(media) = self.media {
            if !media.udp_peers.is_empty() || !media.tcp_peers.is_empty() {
                scope.push_str(&format!(
                    " · UDP {:?} TCP {:?}",
                    media.udp_peers, media.tcp_peers
                ));
            }
            if let Some(device) = &media.encoder {
                scope.push_str(&format!(" · device {}", serde_json::to_string(device)?));
            }
        }
        // A change in configured services or channel scope requires review,
        // even if the currently selected subset did not change.
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(serde_json::to_vec(&offered)?);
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
        if !governed && self.required.is_some_and(|channel| channel.user_only) {
            return Err("this worker role requires a signed User v2 declaration".into());
        }
        #[cfg(windows)]
        if !governed {
            return Err("Windows isolated workers require a signed v2 declaration".into());
        }
        let Some(db) = db else {
            if governed {
                return Err("v2 worker requires an operator permission database".into());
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
        write(db, |tx| {
            if !governed && !legacy_allowed(tx, module.owner())? {
                return Err("refusing downgrade to an ungoverned worker".into());
            }
            if module.tracks_updates() {
                tx.execute(
                    "INSERT OR IGNORE INTO worker_deployments(owner,platform,scope,available,required_channel)
                  VALUES(?1,?2,?3,?4,?5)",
                    params![
                        module.owner(),
                        platform(),
                        scope,
                        serde_json::to_string(&(&offered,&module.admin_operations))?,
                        self.required.map(RequiredChannel::encode)
                    ],
                )?;
            }
            governed
                .then(|| {
                    register(
                        tx,
                        module,
                        &scope,
                        &offered,
                        &module.admin_operations,
                        self.required,
                    )
                })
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
            module.native_trust.as_ref(),
        )?;
        if self.required.is_some_and(|channel| {
            !activation.allows_worker(channel.operation)
                || (channel.user_only
                    && activation.0.grants.level() != vibeshine_sdk::privileges::Level::User)
        }) {
            return Err("worker lacks the mandatory operation for its configured role".into());
        }
        Ok(Some(activation))
    }
}

// Index only live generations. A worker keeps its exact original decision,
// never a mutable view that might inherit a later approval.
static LIVE: Mutex<Vec<Weak<Live>>> = Mutex::new(Vec::new());
// Retain a separate wire type for native startup. A native approval
// cannot be decoded or supplied as an isolated worker's grant snapshot.
#[derive(serde::Serialize)]
#[serde(untagged)]
enum Grants {
    Sandbox(EffectiveGrants),
    Native(NativeApproval),
}

impl Grants {
    fn level(&self) -> Level {
        match self {
            Self::Sandbox(g) => g.level(),
            Self::Native(_) => Level::Root,
        }
    }

    fn allows(&self, interface: &str, major: u16, operation: &str) -> bool {
        match self {
            Self::Sandbox(g) => g.allows(interface, major, operation),
            Self::Native(g) => g.allows(interface, major, operation),
        }
    }
}

struct Live {
    owner: String,
    artifact: String,
    generation: String,
    valid: Arc<AtomicBool>,
    confirmed: AtomicBool,
    reader: Mutex<Connection>,
    grants: Grants,
    json: String,
}

// Plans keep only the validity bit. They must neither retain workers and
// database connections nor observe a subsequent approval of the same package.
pub(crate) struct ActivationGate(Arc<AtomicBool>);

impl ActivationGate {
    pub fn active(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.valid.store(false, Ordering::Release);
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
                live.valid.store(false, Ordering::Release);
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
        trust: Option<&super::RootTrust>,
    ) -> Result<Self, Error> {
        let Some(generation) = generation else {
            return Err(match review.status {
                Status::Pending => "worker is pending operator approval",
                Status::Unsupported => "worker level or required role capability is unsupported",
                _ => "worker permission denied or revoked",
            }
            .into());
        };
        let request = &review.request;
        if !request
            .required
            .iter()
            .all(|op| review.approved.contains(op))
            || !review
                .approved
                .iter()
                .all(|op| review.available.contains(op))
        {
            return Err("inconsistent worker approval".into());
        }
        let grants = match (request.level, trust) {
            (Level::Root, Some(pins)) => {
                pins.check(&review, &generation)?;
                Grants::Native(NativeApproval::new(
                    review.owner.clone(),
                    review.artifact.clone(),
                    review.revision,
                    review.approved,
                )?)
            }
            (Level::Root, None) | (_, Some(_)) => {
                return Err("worker execution path does not match the approved level".into());
            }
            (level, None) => Grants::Sandbox(EffectiveGrants::new(
                level,
                review.revision,
                review.approved,
            )?),
        };
        let json = serde_json::to_string(&grants)?;
        // An independent, bounded read-only connection keeps supervision
        // outside the streaming path and the main state connection's mutex.
        let reader = db.read_builtin(|tx| {
            let path = tx.path().ok_or("no deployment database path")?;
            Ok(Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )?)
        })?;
        reader.busy_timeout(Duration::from_millis(80))?;
        let this = Self(Arc::new(Live {
            owner: review.owner,
            artifact: review.artifact,
            generation,
            grants,
            json,
            reader: Mutex::new(reader),
            valid: Arc::new(AtomicBool::new(true)),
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

    pub fn confirm(&self) {
        self.0.confirmed.store(true, Ordering::Release);
    }
    pub fn stop(&self) {
        self.0.valid.store(false, Ordering::Release);
    }
    pub fn active(&self) -> bool {
        self.0.valid.load(Ordering::Acquire)
    }
    // Execution kind is immutable even after revocation. Never switch a
    // retiring process to the other launcher.
    pub fn is_native(&self) -> bool {
        matches!(self.0.grants, Grants::Native(_))
    }
    pub fn is_admin(&self) -> bool {
        self.active() && matches!(self.0.grants.level(), Level::Admin | Level::Root)
    }
    pub fn user_gate(&self, channel: &str) -> Option<ActivationGate> {
        (self.0.grants.level() == vibeshine_sdk::privileges::Level::User
            && self.allows_worker(channel))
        .then(|| ActivationGate(self.0.valid.clone()))
    }
    pub fn grants_json(&self) -> &str {
        &self.0.json
    }
    pub fn allows_worker(&self, operation: &str) -> bool {
        self.active()
            && self
                .0
                .grants
                .allows(WORKER_INTERFACE, WORKER_MAJOR, operation)
    }
    pub fn allows_service(&self, g: &Grant) -> bool {
        g.interface != WORKER_INTERFACE
            && self.active()
            && self.0.grants.allows(&g.interface, g.major, &g.operation)
    }
    pub fn refresh(&self) -> bool {
        if self.active()
            && !self.0.reader.lock().is_ok_and(|db| {
                db.query_row(
                    "SELECT 1 FROM worker_permissions WHERE generation=?1",
                    [&self.0.generation],
                    |_| Ok(()),
                )
                .is_ok()
            })
        {
            self.0.valid.store(false, Ordering::Release);
        }
        self.active()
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
                && a.0.grants.level() == request.level
                && a.0.owner == module.owner()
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
                    && v.valid.load(Ordering::Acquire)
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
