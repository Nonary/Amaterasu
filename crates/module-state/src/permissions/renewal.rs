//! A user's decision can cover several signed releases. Each release gets
//! its own immutable activation. Only withdrawals follow the shared consent.
use super::{
    Combination, DeploymentPolicy, Error, Level, Review, StateError, Status, combinations,
    insert_review, lookup,
};
use rusqlite::{OptionalExtension, Transaction, params};

/// A raw graph hash cannot be interpreted after an edit. Learn the mapping
/// only on an exact match of the old graph AND the complete resource scope.
/// Keep existing decisions, foreign host processes and revocations intact.
#[cfg(any(target_os = "linux", windows))]
pub(super) fn deployment_scope(
    tx: &Transaction<'_>,
    module: &crate::VerifiedModule,
    scope: String,
) -> Result<String, Error> {
    let Some(graph) = &module.graph else {
        return Ok(scope);
    };
    let Some(raw) = &graph.legacy else {
        return Ok(scope);
    };
    let platform = super::platform();
    let key = params![module.owner(), platform, scope];
    if let Some(original) = tx
        .query_row(
            "SELECT original FROM worker_scope_alias WHERE owner=?1 AND platform=?2 AND scope=?3",
            key,
            |r| r.get(0),
        )
        .optional()?
    {
        return Ok(original);
    }
    let original = scope.replacen(
        &format!(" · graph {}", graph.digest),
        &format!(" · graph {raw}"),
        1,
    );
    let known = |name: &str| {
        tx.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM worker_permissions WHERE owner=?1 AND platform=?2 AND scope=?3
                UNION ALL
                SELECT 1 FROM worker_deployments WHERE owner=?1 AND platform=?2 AND scope=?3
             )",
            params![module.owner(), platform, name],
            |r| r.get::<_, bool>(0),
        )
    };
    if known(&scope)? || !known(&original)? {
        return Ok(scope);
    }
    tx.execute(
        "INSERT INTO worker_scope_alias(owner,platform,scope,original) VALUES(?1,?2,?3,?4)",
        params![module.owner(), platform, scope, original],
    )?;
    Ok(original)
}

#[derive(Clone, Copy)]
pub(super) enum Source<'a> {
    /// Fixed deployments have no signed release pointer.
    Current,
    /// Managed updates must follow the actual selected artifact.
    Installed(Option<&'a str>),
}

pub(super) enum Outcome {
    Recorded(super::Record),
    Renew(Plan),
}

pub(super) struct Plan {
    new: bool,
    review: Review,
    family: Option<String>,
}

impl Plan {
    pub fn issue(mut self, tx: &Transaction<'_>) -> Result<super::Record, Error> {
        if self.new {
            insert_review(tx, &self.review)?;
        }
        let generation = save(tx, &mut self.review, self.family.as_deref())?;
        Ok((self.review, generation))
    }
}

fn current(tx: &Transaction<'_>, review: &Review) -> Result<Option<String>, Error> {
    // Do not search backwards for a more permissive or unrevoked receipt.
    let key = params![review.owner, review.platform, review.scope];
    let latest = tx
        .query_row(
            "SELECT artifact FROM worker_consent WHERE owner=?1 AND platform=?2 AND scope=?3
             ORDER BY sequence DESC LIMIT 1",
            key,
            |r| r.get(0),
        )
        .optional()?;
    if latest.is_some() {
        return Ok(latest);
    }
    // Databases predating consent tracking have no ordering information.
    // Only one previously governed artifact is unambiguous.
    Ok(tx
        .query_row(
            "SELECT min(artifact) FROM worker_permissions
             WHERE owner=?1 AND platform=?2 AND scope=?3 AND governed=1 HAVING count(*)=1",
            key,
            |r| r.get(0),
        )
        .optional()?)
}

fn family(tx: &Transaction<'_>, review: &Review, generation: &str) -> Result<String, Error> {
    Ok(tx
        .query_row(
            "SELECT family FROM worker_consent
             WHERE owner=?1 AND platform=?2 AND scope=?3 AND artifact=?4",
            params![review.owner, review.platform, review.scope, review.artifact],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or_else(|| generation.to_owned()))
}

/// An exact past decision can predate a reduction. Re-evaluate it against
/// the current selection, but honor a decision just made on a staged update.
/// If neither old row has a sequence, the installed decision takes precedence.
fn superseded(tx: &Transaction<'_>, review: &Review, previous: &str) -> Result<bool, Error> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM worker_permissions
                       WHERE owner=?1 AND platform=?2 AND scope=?3 AND artifact=?5 AND governed=1)
             AND coalesce(max(sequence) FILTER (WHERE artifact=?4),0)
              <= coalesce(max(sequence) FILTER (WHERE artifact=?5),0)
         FROM worker_consent
         WHERE owner=?1 AND platform=?2 AND scope=?3 AND artifact IN (?4,?5)",
        params![
            review.owner,
            review.platform,
            review.scope,
            review.artifact,
            previous
        ],
        |r| r.get(0),
    )?)
}

pub(super) fn evaluate(
    tx: &Transaction<'_>,
    (mut next, mut generation): super::Record,
    new: bool,
    deployment: &DeploymentPolicy,
    source: Source<'_>,
) -> Result<Outcome, Error> {
    let previous = match source {
        Source::Current => current(tx, &next)?,
        Source::Installed(artifact) => artifact.map(str::to_owned),
    };
    // First registration only. A replacement must follow the actual previous
    // decision, including withheld private access in a legacy manifest.
    if new
        && next.status == Status::Pending
        && super::private_launch(&next.request, next.private_defaults)
        && next
            .request
            .required
            .iter()
            .all(|op| next.available.contains(op))
        && Combination::check(&next.combinations, &next.request.required, &[]).is_ok()
        && !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM worker_permissions
                WHERE owner=?1 AND platform=?2 AND scope=?3)",
            params![next.owner, next.platform, next.scope],
            |r| r.get::<_, bool>(0),
        )?
    {
        next.approved = next.request.required.clone();
        next.approved.sort_unstable();
        next.status = Status::Approved;
        return Ok(Outcome::Renew(Plan {
            new,
            review: next,
            family: None,
        }));
    }
    let old_comparison = next.previous_grants.take();
    let mut replaced = false;
    if next.request.level != Level::Root
        && let Some(artifact) = previous.filter(|id| *id != next.artifact)
    {
        if next.status == Status::Approved && superseded(tx, &next, &artifact)? {
            next.status = Status::Pending;
            next.approved.clear();
            next.confirmed_combinations.clear();
            replaced = true;
        }
        if next.status == Status::Pending
            && let Some((mut prior, Some(token))) = lookup(tx, &next.owner, &artifact, &next.scope)?
        {
            combinations::project_legacy(&mut prior)?;
            if prior.status == Status::Approved && prior.request.level != Level::Root {
                if let Some(review) = carry(&prior, &next, deployment)? {
                    return Ok(Outcome::Renew(Plan {
                        new,
                        review,
                        family: Some(family(tx, &prior, &token)?),
                    }));
                }
                next.previous_grants = Some(prior.approved);
            }
        }
    }
    if new {
        insert_review(tx, &next)?;
    } else if replaced || old_comparison != next.previous_grants {
        generation = save(tx, &mut next, None)?;
    }
    Ok(Outcome::Recorded((next, generation)))
}

fn carry(
    prior: &Review,
    next: &Review,
    deployment: &DeploymentPolicy,
) -> Result<Option<Review>, Error> {
    if next.request.level == Level::Admin && prior.request.level != Level::Admin {
        return Ok(None);
    }
    // Re-evaluate the original decision with today's policy. A legacy row
    // awaiting consent or a new confirmation rule cannot be carried forward.
    if prior.available != deployment.available(&prior.request, prior.private_defaults)?
        || prior.combinations
            != combinations::applicable(&prior.available, &deployment.combinations)?
        || !prior
            .request
            .required
            .iter()
            .all(|op| prior.approved.contains(op))
        || !prior.approved.iter().all(|op| prior.available.contains(op))
    {
        return Ok(None);
    }
    Combination::check(
        &prior.combinations,
        &prior.approved,
        &prior.confirmed_combinations,
    )?;
    let mut review = next.clone();
    // Intersect with grants the operator actually chose. Newly declared
    // options stay off, even when the deployment can provide them.
    review.approved = prior
        .approved
        .iter()
        .filter(|op| review.available.contains(op))
        .cloned()
        .collect();
    if !review
        .request
        .required
        .iter()
        .all(|op| review.approved.contains(op))
    {
        return Ok(None);
    }
    review.confirmed_combinations = review
        .combinations
        .iter()
        .filter(|rule| {
            rule.matches(&review.approved) && prior.confirmed_combinations.contains(&rule.id)
        })
        .map(|rule| rule.id.clone())
        .collect();
    if Combination::check(
        &review.combinations,
        &review.approved,
        &review.confirmed_combinations,
    )
    .is_err()
    {
        return Ok(None);
    }
    review.status = Status::Approved;
    review.previous_grants = None;
    review.revision = prior.revision.max(next.revision);
    Ok(Some(review))
}

pub(super) fn save(
    tx: &Transaction<'_>,
    review: &mut Review,
    inherited: Option<&str>,
) -> Result<Option<String>, Error> {
    review.revision = review
        .revision
        .checked_add(1)
        .ok_or(StateError::LimitExceeded)?;
    let approved = review.status == Status::Approved;
    let generation: Option<String> = tx.query_row(
        "UPDATE worker_permissions SET review=?1,
         generation=CASE WHEN ?2 THEN hex(randomblob(16)) ELSE NULL END,
         governed=governed OR ?2 WHERE owner=?3 AND platform=?4 AND scope=?5 AND artifact=?6
         RETURNING generation",
        params![
            serde_json::to_string(review)?,
            approved,
            review.owner,
            review.platform,
            review.scope,
            review.artifact
        ],
        |row| row.get(0),
    )?;
    if let Some(token) = &generation
        && review.request.level != Level::Root
    {
        tx.execute(
            "INSERT OR REPLACE INTO worker_consent(owner,platform,scope,artifact,family)
             VALUES(?1,?2,?3,?4,?5)",
            params![
                review.owner,
                review.platform,
                review.scope,
                review.artifact,
                inherited.unwrap_or(token)
            ],
        )?;
    }
    Ok(generation)
}

pub(super) fn withdraw_related(
    tx: &Transaction<'_>,
    review: &Review,
    generation: &str,
    withdrawn: &mut Vec<String>,
) -> Result<(), Error> {
    if review.request.level == Level::Root {
        return Ok(());
    }
    // A comparison can preselect previously granted options in the console.
    // Expire outstanding forms in this scope in the withdrawal transaction.
    tx.execute(
        "UPDATE worker_permissions
         SET review=json_set(json_remove(review, '$.previous_grants'), '$.revision',
                             json_extract(review, '$.revision') + 1)
         WHERE owner=?1 AND platform=?2 AND scope=?3 AND generation IS NULL
         AND json_type(review,'$.previous_grants')='array'",
        params![review.owner, review.platform, review.scope],
    )?;
    let family = family(tx, review, generation)?;
    // Include the pre-migration original even when it has no consent row.
    let related = tx
        .prepare(
            "SELECT artifact FROM worker_permissions
         WHERE owner=?1 AND platform=?2 AND scope=?3 AND artifact!=?4 AND generation IS NOT NULL
         AND (generation=?5 OR artifact IN (
             SELECT artifact FROM worker_consent
             WHERE owner=?1 AND platform=?2 AND scope=?3 AND family=?5))",
        )?
        .query_map(
            params![
                review.owner,
                review.platform,
                review.scope,
                review.artifact,
                family
            ],
            |row| row.get::<_, String>(0),
        )?
        .collect::<Result<Vec<_>, _>>()?;
    for artifact in related {
        let Some((mut other, Some(token))) = lookup(tx, &review.owner, &artifact, &review.scope)?
        else {
            return Err(StateError::Conflict.into());
        };
        other.status = Status::Revoked;
        other.approved.clear();
        other.confirmed_combinations.clear();
        save(tx, &mut other, None)?;
        withdrawn.push(token);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
