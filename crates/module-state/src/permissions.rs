//! The host owns this catalog. A signed request describes an upper bound.
//! Only verified packages and host-selected deployment resources can create
//! reviews. Operator decisions can select existing rows, never supply grants.
use crate::{Database, Error, VerifiedModule};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use vibeshine_sdk::{
    privileges::{Level, Operation, Request},
    state::StateError,
};

#[cfg(any(target_os = "linux", windows))]
mod activation;
#[cfg(any(target_os = "linux", windows))]
mod native;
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
) WITHOUT ROWID;";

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
    /// Signed operations that this particular deployment can provide.
    pub available: Vec<Operation>,
    pub approved: Vec<Operation>,
    pub status: Status,
    pub revision: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Approve,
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
}

type Record = (Review, Option<String>);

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

/// Managed updates and launch both use the digest of the entire verified
/// package. The signed request alone can never authorize a new binary.
fn register(
    tx: &Transaction<'_>,
    module: &VerifiedModule,
    scope: &str,
    offered: &[Operation],
    elevated: &[Operation],
    required_channel: Option<RequiredChannel<'_>>,
) -> Result<Record, Error> {
    let request = module.privilege_request().ok_or(StateError::InvalidValue)?;
    let mut available: Vec<_> = request
        .required
        .iter()
        .chain(&request.optional)
        .filter(|op| {
            offered.contains(op)
                && (request.level == Level::Admin
                    || module.native_registration()
                    || (!elevated.contains(op)
                        && op.interface != vibeshine_sdk::interfaces::display::ID))
        })
        .cloned()
        .collect();
    available.sort_unstable();
    if let Some((review, token)) = lookup(tx, module.owner(), module.artifact_digest(), scope)? {
        if &review.request != request || review.available != available {
            return Err(StateError::InvalidValue.into());
        }
        return Ok((review, token));
    }
    let count: usize = tx.query_row("SELECT count(*) FROM worker_permissions", [], |r| r.get(0))?;
    if count >= 1024 {
        return Err(StateError::LimitExceeded.into());
    }
    let review = Review {
        isolation: None,
        owner: module.owner().into(),
        artifact: module.artifact_digest().into(),
        platform: platform(),
        scope: scope.into(),
        request: request.clone(),
        available,
        approved: Vec::new(),
        status: if (request.level == Level::Root && !module.native_registration())
            || required_channel.is_some_and(|channel| !channel.accepts(request))
        {
            Status::Unsupported
        } else {
            Status::Pending
        },
        revision: 1,
    };
    tx.execute("INSERT INTO worker_permissions(owner,platform,scope,artifact,review) VALUES(?1,?2,?3,?4,?5)",
        params![review.owner, review.platform, review.scope, review.artifact, serde_json::to_string(&review)?])?;
    Ok((review, None))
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
    let (review, old, generation) = write(db, |tx| {
        let (mut review, old) = lookup(tx, &decision.owner, &decision.artifact, &decision.scope)?
            .ok_or(StateError::Conflict)?;
        if review.revision != decision.revision {
            return Err(StateError::Conflict.into());
        }
        if review.status == Status::Unsupported
            || (decision.action != Action::Approve && !decision.optional.is_empty())
        {
            return Err(StateError::InvalidValue.into());
        }
        let request = &review.request;
        match decision.action {
            Action::Approve => {
                if review.status == Status::Approved
                    || (request.level == Level::Root) != (origin == Origin::Native)
                    || (request.level == Level::Admin && origin == Origin::Console)
                    || !request
                        .required
                        .iter()
                        .all(|op| review.available.contains(op))
                {
                    return Err(StateError::InvalidValue.into());
                }
                let mut grants = request.required.clone();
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
                review.approved = grants;
                review.status = Status::Approved;
            }
            Action::Revoke if review.status == Status::Approved => {
                review.approved.clear();
                review.status = Status::Revoked;
            }
            Action::Deny if review.status == Status::Pending => review.status = Status::Denied,
            _ => return Err(StateError::Conflict.into()),
        }
        review.revision = review
            .revision
            .checked_add(1)
            .ok_or(StateError::LimitExceeded)?;
        // Each approval has a fresh instance identity. A later reapproval
        // cannot make an old worker valid, even across separate host processes.
        let approved = review.status == Status::Approved;
        tx.execute(
            "UPDATE worker_permissions SET review=?1,
            generation=CASE WHEN ?2 THEN hex(randomblob(16)) ELSE NULL END,
            governed=governed OR ?2 WHERE owner=?3 AND platform=?4 AND scope=?5 AND artifact=?6",
            params![
                serde_json::to_string(&review)?,
                approved,
                review.owner,
                review.platform,
                review.scope,
                review.artifact
            ],
        )?;
        // Fetch the exact generation written by this transaction. Do not
        // reread a later approval after dropping the database lock.
        let generation = if approved && origin == Origin::Native {
            tx.query_row(
                "SELECT generation FROM worker_permissions WHERE owner=?1 AND platform=?2 AND scope=?3 AND artifact=?4",
                params![review.owner, platform(), review.scope, review.artifact], |row| row.get(0),
            )?
        } else {
            None
        };
        Ok((review, old, generation))
    })?;
    if let Some(_generation) = old {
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
pub(crate) fn approve_update(db: &Database, module: &VerifiedModule) -> Result<(), Error> {
    let ready = write(db, |tx| {
        if module
            .privilege_request()
            .is_some_and(|r| r.level == Level::Root)
        {
            // A release pointer is never a trusted native installation.
            return Ok(false);
        }
        if module.privilege_request().is_none() {
            // A registered live role always requires a v2 declaration, even
            // when the initial request is still pending.
            let restricted: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM worker_deployments WHERE owner=?1 AND platform=?2 AND required_channel LIKE ?3)",
                params![module.owner(), platform(), format!("{}%", RequiredChannel::USER_PREFIX)],
                |row| row.get(0),
            )?;
            return Ok(!restricted && legacy_allowed(tx, module.owner())?);
        }
        let mut scopes = tx.prepare(
            "SELECT scope, available, required_channel FROM worker_deployments WHERE owner=?1 AND platform=?2",
        )?;
        let mut rows = scopes.query(params![module.owner(), platform()])?;
        let mut found = false;
        let mut ready = true;
        while let Some(row) = rows.next()? {
            found = true;
            let (offered, elevated): (Vec<Operation>, Vec<Operation>) =
                serde_json::from_str(&row.get::<_, String>(1)?)?;
            let (review, _) = register(
                tx,
                module,
                &row.get::<_, String>(0)?,
                &offered,
                &elevated,
                row.get::<_, Option<String>>(2)?
                    .as_deref()
                    .map(RequiredChannel::decode),
            )?;
            ready &= review.status == Status::Approved;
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
