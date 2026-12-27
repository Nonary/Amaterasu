//! The host owns this catalog. A signed request describes an upper bound.
//! Only verified packages and host-selected deployment resources can create
//! reviews. Operator decisions can select existing rows, never supply grants.
use crate::{Database, Error, VerifiedModule};
use combinations::DeploymentPolicy;
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use vibeshine_sdk::{
    privileges::{Level, Operation, Request},
    state::StateError,
};
use vibeshine_sdk_security::{Combination, CombinationAction};

#[cfg(any(target_os = "linux", windows))]
mod activation;
pub(crate) mod combinations;
#[cfg(any(target_os = "linux", windows))]
mod native;
mod renewal;
#[cfg(any(target_os = "linux", windows))]
pub(crate) use activation::{Activation, ActivationGate, Deployment, check_launch};
#[cfg(any(target_os = "linux", windows))]
pub use native::{RootApproval, RootTrust, approve_root};

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS worker_deployments (
    owner TEXT NOT NULL, platform TEXT NOT NULL, scope TEXT NOT NULL,
    available TEXT NOT NULL, required_channel TEXT, PRIMARY KEY (owner, platform, scope)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS worker_permissions (
    owner TEXT NOT NULL, platform TEXT NOT NULL, scope TEXT NOT NULL,
    artifact TEXT NOT NULL, review TEXT NOT NULL,
    generation TEXT UNIQUE, governed INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (owner, platform, scope, artifact)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS worker_scope_alias (
    owner TEXT NOT NULL, platform TEXT NOT NULL, scope TEXT NOT NULL, original TEXT NOT NULL,
    PRIMARY KEY (owner, platform, scope)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS worker_consent (
    sequence INTEGER PRIMARY KEY, owner TEXT NOT NULL, platform TEXT NOT NULL,
    scope TEXT NOT NULL, artifact TEXT NOT NULL, family TEXT NOT NULL,
    UNIQUE (owner, platform, scope, artifact)
);";

fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pending,
    Approved,
    Denied,
    Revoked,
    Unsupported,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Isolation {
    pub backend: String,
    pub active: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<Isolation>,
    pub owner: String,
    pub artifact: String,
    pub platform: String,
    pub scope: String,
    pub request: Request,
    /// Signed v3 packages have private data and settings by construction.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private_defaults: bool,
    /// Host-supplied names and targets for human review, never worker input.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub files: std::collections::BTreeMap<String, std::path::PathBuf>,
    /// Signed operations that this particular deployment can provide.
    pub available: Vec<Operation>,
    pub approved: Vec<Operation>,
    /// Informational snapshot for a pending update, never an authorization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_grants: Option<Vec<Operation>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub combinations: Vec<Combination>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confirmed_combinations: Vec<String>,
    pub status: Status,
    pub revision: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Approve,
    /// Add selected optional operations to an already approved sandbox.
    Extend,
    Deny,
    Revoke,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub owner: String,
    pub artifact: String,
    pub scope: String,
    pub revision: u64,
    pub action: Action,
    #[serde(default)]
    pub optional: Vec<Operation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confirm_combinations: Vec<String>,
}

type Record = (Review, Option<String>);

/// Package-level eligibility only. A deployment can still withhold access.
pub(crate) fn private_launch(request: &Request, private_defaults: bool) -> bool {
    private_defaults
        && request.level == Level::User
        && request.required.iter().all(Operation::is_private_storage)
}

fn lookup(
    tx: &Transaction<'_>,
    owner: &str,
    artifact: &str,
    scope: &str,
) -> Result<Option<Record>, Error> {
    let row = tx
        .query_row(
            "SELECT review,generation FROM worker_permissions
         WHERE owner=?1 AND platform=?2 AND scope=?3 AND artifact=?4",
            params![owner, platform(), scope, artifact],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        )
        .optional()?;
    let Some((data, token)) = row else {
        return Ok(None);
    };
    let review: Review = serde_json::from_str(&data)?;
    if review.owner != owner
        || review.artifact != artifact
        || review.scope != scope
        || review.platform != platform()
        || (review.status == Status::Approved) != token.is_some()
    {
        return Err(StateError::InvalidValue.into());
    }
    Ok(Some((review, token)))
}

fn write<T>(
    db: &Database,
    f: impl FnOnce(&Transaction<'_>) -> Result<T, Error>,
) -> Result<T, Error> {
    Ok(db
        .initialize_builtin("worker-permissions", |tx, _| f(tx))?
        .0)
}

pub fn list(db: &Database) -> Result<Vec<Review>, Error> {
    db.read_builtin(|tx| {
        let mut q = tx.prepare(
            "SELECT review,generation FROM worker_permissions WHERE platform=?1 ORDER BY owner,scope,artifact",
        )?;
        q.query_map([platform()], |row| Ok((row.get::<_, String>(0)?,row.get::<_,Option<String>>(1)?)))?
            .map(|data| {
                let (json, _generation)=data?;
                let mut review: Review=serde_json::from_str(&json)?;
                combinations::project_legacy(&mut review)?;
                #[cfg(any(target_os="linux",windows))]
                {
                    review.isolation=activation::observed(&review, _generation.as_deref());
                }
                Ok(review)
            })
            .collect()
    })
}

/// Persist the authority restriction with a deployment, independently of
/// its human-readable scope. Existing rows contain a bare operation. Older
/// hosts will reject the new tagged requirement as an unknown channel.
#[derive(Clone, Copy)]
struct RequiredChannel<'a> {
    operation: &'a str,
    user_only: bool,
}

impl<'a> RequiredChannel<'a> {
    const USER_PREFIX: &'static str = "user:";

    fn decode(value: &'a str) -> Self {
        let user = value.strip_prefix(Self::USER_PREFIX);
        Self {
            operation: user.unwrap_or(value),
            user_only: user.is_some(),
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    fn encode(self) -> String {
        if self.user_only {
            format!("{}{}", Self::USER_PREFIX, self.operation)
        } else {
            self.operation.to_owned()
        }
    }

    fn accepts(self, request: &Request) -> bool {
        (!self.user_only || request.level == Level::User)
            && request.required.iter().any(|op| {
                op.interface == vibeshine_sdk::privileges::WORKER_INTERFACE
                    && op.major == vibeshine_sdk::privileges::WORKER_MAJOR
                    && op.operation == self.operation
            })
    }
}

/// The embedding host classifies its own operations. The SDK applies the
/// same rules during review, activation and live dispatch.
fn policy(
    offered: &[Operation],
    elevated: &[Operation],
) -> Result<vibeshine_sdk_security::Policy, Error> {
    use vibeshine_sdk_security::{Access, Policy, WORKER_INTERFACE};
    let mut policy = Policy::default();
    for op in offered {
        let access =
            if elevated.contains(op) || op.interface == vibeshine_sdk::interfaces::display::ID {
                Access::Admin
            } else if op.interface == WORKER_INTERFACE {
                match op.operation.as_str() {
                    "protected" => Access::Admin,
                    "process" | "audio_plan" | "frame_plan" | "input_plan" | "gamepad_plan"
                    | "launch_plan" => Access::UserOnly,
                    "settings" | "state" | "observe" | "network" | "encoder" | "gpu" => {
                        Access::Ordinary
                    }
                    name if vibeshine_sdk::privileges::FileAction::parse(name).is_some()
                        || vibeshine_sdk::privileges::NetworkTransport::parse(name).is_some() =>
                    {
                        Access::Ordinary
                    }
                    _ => return Err("unclassified worker channel".into()),
                }
            } else {
                Access::Ordinary
            };
        policy.register(op.clone(), access)?;
    }
    Ok(policy)
}

/// Derive a candidate from verified bytes and host policy. Download-only
/// checks and partially approved multi-role installs must not issue grants.
fn candidate(
    tx: &Transaction<'_>,
    module: &VerifiedModule,
    scope: &str,
    deployment: &DeploymentPolicy,
    required_channel: Option<RequiredChannel<'_>>,
) -> Result<(Record, bool), Error> {
    let request = module.privilege_request().ok_or(StateError::InvalidValue)?;
    let available = deployment.available(request, module.private_defaults)?;
    let combinations = combinations::applicable(&available, &deployment.combinations)?;
    if let Some((review, token)) = lookup(tx, module.owner(), module.artifact_digest(), scope)? {
        if &review.request != request
            || review.available != available
            || review.private_defaults != module.private_defaults
        {
            return Err(StateError::InvalidValue.into());
        }
        if review.combinations != combinations {
            return Ok((
                combinations::upgrade(tx, review, token, combinations)?,
                false,
            ));
        }
        if review.status == Status::Approved {
            Combination::check(
                &combinations,
                &review.approved,
                &review.confirmed_combinations,
            )?;
        }
        return Ok(((review, token), false));
    }
    let review = Review {
        isolation: None,
        owner: module.owner().into(),
        artifact: module.artifact_digest().into(),
        platform: platform(),
        scope: scope.into(),
        request: request.clone(),
        private_defaults: module.private_defaults,
        files: available
            .iter()
            .filter(|op| op.interface == vibeshine_sdk::privileges::WORKER_INTERFACE)
            .filter_map(|op| vibeshine_sdk::privileges::FileAction::parse(&op.operation))
            .filter_map(|(_, name)| {
                deployment
                    .files
                    .get(name)
                    .map(|path| (name.to_owned(), path.clone()))
            })
            .collect(),
        available,
        approved: Vec::new(),
        previous_grants: None,
        confirmed_combinations: Vec::new(),
        status: if (request.level == Level::Root && !module.native_registration())
            || (deployment.scoped_user && request.level != Level::User)
            || combinations.iter().any(|rule| {
                rule.action == CombinationAction::Deny && rule.matches(&request.required)
            })
            || required_channel.is_some_and(|channel| !channel.accepts(request))
        {
            Status::Unsupported
        } else {
            Status::Pending
        },
        combinations,
        revision: 1,
    };
    Ok(((review, None), true))
}

fn insert_review(tx: &Transaction<'_>, review: &Review) -> Result<(), Error> {
    let count: usize = tx.query_row("SELECT count(*) FROM worker_permissions", [], |r| r.get(0))?;
    if count >= 1024 {
        return Err(StateError::LimitExceeded.into());
    }
    tx.execute("INSERT INTO worker_permissions(owner,platform,scope,artifact,review) VALUES(?1,?2,?3,?4,?5)",
        params![review.owner, review.platform, review.scope, review.artifact, serde_json::to_string(review)?])?;
    Ok(())
}

fn register(
    tx: &Transaction<'_>,
    module: &VerifiedModule,
    scope: &str,
    deployment: &DeploymentPolicy,
    required_channel: Option<RequiredChannel<'_>>,
) -> Result<Record, Error> {
    let (record, new) = candidate(tx, module, scope, deployment, required_channel)?;
    // Managed installs already evaluated inheritance under the release lock.
    // A fallback must have an independent decision for its exact bytes.
    #[cfg(any(target_os = "linux", windows))]
    if module.updates == crate::module::UpdateMode::RequireExact
        || (module.tracks_updates() && !new)
    {
        if new {
            insert_review(tx, &record.0)?;
        }
        return Ok(record);
    }
    let source = renewal::Source::Current;
    match renewal::evaluate(tx, record, new, deployment, source)? {
        renewal::Outcome::Recorded(result) => Ok(result),
        renewal::Outcome::Renew(plan) => plan.issue(tx),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Console,
    Local,
    Native,
}

/// Authenticated console action. Elevated approval is restricted to the local
/// deployment operator. Revocation is available for every approved tier.
pub fn decide(db: &Database, decision: Decision) -> Result<Review, Error> {
    apply(db, decision, Origin::Console).map(|(r, _)| r)
}

/// Trusted local operator entry point. Never expose this on a worker or web route.
pub fn decide_local(db: &Database, decision: Decision) -> Result<Review, Error> {
    apply(db, decision, Origin::Local).map(|(r, _)| r)
}

fn apply(db: &Database, decision: Decision, origin: Origin) -> Result<Record, Error> {
    let (review, withdrawn, generation) = write(db, |tx| {
        let (mut review, old) = lookup(tx, &decision.owner, &decision.artifact, &decision.scope)?
            .ok_or(StateError::Conflict)?;
        combinations::project_legacy(&mut review)?;
        if review.revision != decision.revision {
            return Err(StateError::Conflict.into());
        }
        if review.status == Status::Unsupported
            || (!matches!(decision.action, Action::Approve | Action::Extend)
                && (!decision.optional.is_empty() || !decision.confirm_combinations.is_empty()))
        {
            return Err(StateError::InvalidValue.into());
        }
        let request = &review.request;
        match decision.action {
            Action::Approve | Action::Extend => {
                let extend = decision.action == Action::Extend;
                if extend != (review.status == Status::Approved)
                    || (extend && (request.level == Level::Root || decision.optional.is_empty()))
                    || (request.level == Level::Root) != (origin == Origin::Native)
                    || (request.level == Level::Admin && origin == Origin::Console)
                    || !request
                        .required
                        .iter()
                        .all(|op| review.available.contains(op))
                {
                    return Err(StateError::InvalidValue.into());
                }
                let mut grants = if extend {
                    review.approved.clone()
                } else {
                    request.required.clone()
                };
                for op in decision.optional {
                    if !request.optional.contains(&op)
                        || !review.available.contains(&op)
                        || grants.contains(&op)
                    {
                        return Err(StateError::InvalidValue.into());
                    }
                    grants.push(op);
                }
                grants.sort_unstable();
                Combination::check(
                    &review.combinations,
                    &grants,
                    &decision.confirm_combinations,
                )
                .map_err(|_| StateError::InvalidValue)?;
                review.confirmed_combinations = decision.confirm_combinations;
                review.approved = grants;
                review.status = Status::Approved;
            }
            Action::Revoke if review.status == Status::Approved => {
                review.approved.clear();
                review.confirmed_combinations.clear();
                review.status = Status::Revoked;
            }
            Action::Deny if review.status == Status::Pending => review.status = Status::Denied,
            _ => return Err(StateError::Conflict.into()),
        }
        review.previous_grants = None;
        let mut withdrawn = Vec::new();
        if let Some(generation) = old {
            if decision.action == Action::Revoke {
                renewal::withdraw_related(tx, &review, &generation, &mut withdrawn)?;
            }
            withdrawn.push(generation);
        }
        let generation = renewal::save(tx, &mut review, None)?;
        Ok((review, withdrawn, generation))
    })?;
    for _generation in withdrawn {
        #[cfg(any(target_os = "linux", windows))]
        activation::invalidate(&_generation);
    }
    #[cfg(any(target_os = "linux", windows))]
    let review = Review {
        isolation: activation::observed(&review, None),
        ..review
    };
    Ok((review, generation))
}

fn legacy_allowed(tx: &Transaction<'_>, owner: &str) -> Result<bool, Error> {
    Ok(!tx.query_row("SELECT EXISTS(SELECT 1 FROM worker_permissions WHERE owner=?1 AND platform=?2 AND governed=1)",
        params![owner,platform()],|row|row.get::<_,bool>(0))?)
}

/// Hold the update pointer until the exact candidate has approval in all
/// registered deployments. The existing package stays selectable while pending.
pub(crate) fn check_selection(
    db: &Database,
    module: &VerifiedModule,
    installed: Option<&str>,
    install: bool,
) -> Result<(), Error> {
    let source = renewal::Source::Installed(installed);
    let ready = write(db, |tx| {
        if module
            .privilege_request()
            .is_some_and(|r| r.level == Level::Root)
        {
            // A release pointer is never a trusted native installation.
            return Ok(false);
        }
        let legacy = module.privilege_request().is_none();
        let mut scopes = tx.prepare(
            "SELECT scope, available, required_channel FROM worker_deployments WHERE owner=?1 AND platform=?2",
        )?;
        let mut rows = scopes.query(params![module.owner(), platform()])?;
        let mut found = false;
        let mut ready = true;
        let mut renewals = Vec::new();
        while let Some(row) = rows.next()? {
            found = true;
            let deployment: DeploymentPolicy = serde_json::from_str(&row.get::<_, String>(1)?)?;
            let required = row.get::<_, Option<String>>(2)?;
            let channel = required.as_deref().map(RequiredChannel::decode);
            if legacy {
                // A scoped role requires review even while the first decision is pending.
                if deployment.requires_v2() || channel.is_some_and(|c| c.user_only) {
                    return Ok(false);
                }
                continue;
            }
            let (record, new) =
                candidate(tx, module, &row.get::<_, String>(0)?, &deployment, channel)?;
            match renewal::evaluate(tx, record, new, &deployment, source)? {
                renewal::Outcome::Renew(plan) => renewals.push(plan),
                renewal::Outcome::Recorded((review, _)) => {
                    ready &= review.status == Status::Approved
                }
            }
        }
        if legacy {
            return legacy_allowed(tx, module.owner());
        }
        if ready && install {
            for plan in renewals {
                plan.issue(tx)?;
            }
        }
        Ok(found && ready)
    })?;
    if !ready {
        let _ = crate::diagnostic_logger("package-updates").log_warning(
            "Package selection held",
            "The signed worker has no approval for this deployment or would remove a permission contract",
            "The current selection stays in place. Review the staged worker before installing.");
        return Err("worker update requires deployment approval".into());
    }
    Ok(())
}

#[cfg(any(target_os = "linux", windows))]
#[derive(Debug)]
struct Blocked(Error);
#[cfg(any(target_os = "linux", windows))]
impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
#[cfg(any(target_os = "linux", windows))]
impl std::error::Error for Blocked {}
#[cfg(any(target_os = "linux", windows))]
pub(crate) fn blocked(error: &Error) -> bool {
    error.is::<Blocked>()
}
