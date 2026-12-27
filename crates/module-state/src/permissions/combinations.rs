//! Deployment policy comes from the trusted host and graph, never the manifest.
use crate::Error;
use serde::{Deserialize, Serialize};
use vibeshine_sdk::privileges::{
    FileAction, NetworkTransport, Operation, WORKER_INTERFACE, WORKER_MAJOR,
};
use vibeshine_sdk_security::{Combination, CombinationAction};

const BUILTINS: [&str; 4] = [
    "network-file-read",
    "network-encoder",
    "network-process",
    "network-protected",
];

pub(crate) fn validate(rules: &[Combination]) -> Result<(), Error> {
    if rules.len() > 32
        || rules
            .iter()
            .any(|r| BUILTINS.contains(&r.id.as_str()) || r.left.len() + r.right.len() > 128)
    {
        return Err("reserved combination name or deployment policy too large".into());
    }
    Combination::validate(rules)?;
    Ok(())
}

/// Restrict the display to operations the signed package can actually obtain.
/// Default consent gates cover both legacy and individually approved senders.
pub(super) fn applicable(
    available: &[Operation],
    configured: &[Combination],
) -> Result<Vec<Combination>, Error> {
    validate(configured)?;
    let mut rules: Vec<_> = configured
        .iter()
        .filter(|rule| rule.matches(available))
        .cloned()
        .collect();
    for rule in &mut rules {
        rule.left.retain(|op| available.contains(op));
        rule.right.retain(|op| available.contains(op));
    }
    let mut network = Vec::new();
    let mut data: [Vec<Operation>; 4] = Default::default();
    for op in available {
        if op.interface != WORKER_INTERFACE || op.major != WORKER_MAJOR {
            continue;
        }
        match op.operation.as_str() {
            "encoder" => data[1].push(op.clone()),
            "process" => data[2].push(op.clone()),
            "protected" => data[3].push(op.clone()),
            name if matches!(FileAction::parse(name), Some((FileAction::Read, _))) => {
                data[0].push(op.clone());
            }
            name if name == "network" || NetworkTransport::parse(name).is_some() => {
                network.push(op.clone());
            }
            _ => (),
        }
    }
    if !network.is_empty() {
        for (id, left) in BUILTINS.into_iter().zip(data) {
            if !left.is_empty() {
                rules.push(Combination {
                    id: id.into(),
                    action: CombinationAction::Confirm,
                    left,
                    right: network.clone(),
                });
            }
        }
    }
    Ok(rules)
}

/// A previous host stored a two-element array. Serde also accepts that sequence
/// as the first two fields, applying defaults only to the new trailing fields.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DeploymentPolicy {
    pub offered: Vec<Operation>,
    pub elevated: Vec<Operation>,
    #[serde(default)]
    pub combinations: Vec<Combination>,
    #[serde(default)]
    pub scoped_user: bool,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub files: std::collections::BTreeMap<String, std::path::PathBuf>,
}

impl DeploymentPolicy {
    pub fn available(
        &self,
        request: &vibeshine_sdk::privileges::Request,
        private_defaults: bool,
    ) -> Result<Vec<Operation>, Error> {
        let mut offered = self.offered.clone();
        if private_defaults {
            offered.extend(Operation::private_storage());
            offered.sort_unstable();
            offered.dedup();
        }
        Ok(super::policy(&offered, &self.elevated)?.available(request)?)
    }

    pub fn requires_v2(&self) -> bool {
        self.scoped_user
            || !self.combinations.is_empty()
            || self.offered.iter().any(|op| {
                op.interface == WORKER_INTERFACE && NetworkTransport::parse(&op.operation).is_some()
            })
    }
}

/// Show the same revision and consent requirements on a read-only listing as
/// on the next decision or registration. Do not write during a console GET.
pub(super) fn project_legacy(review: &mut super::Review) -> Result<(), Error> {
    use vibeshine_sdk::state::StateError;
    if !review.combinations.is_empty() {
        return Ok(());
    }
    if !review.confirmed_combinations.is_empty() {
        return Err(StateError::InvalidValue.into());
    }
    let rules = applicable(&review.available, &[])?;
    if rules.is_empty() {
        return Ok(());
    }
    review.revision = review
        .revision
        .checked_add(1)
        .ok_or(StateError::LimitExceeded)?;
    if rules.iter().any(|r| r.matches(&review.approved)) {
        review.status = super::Status::Pending;
        review.approved.clear();
    }
    review.combinations = rules;
    Ok(())
}

pub(super) fn upgrade(
    tx: &rusqlite::Transaction<'_>,
    mut review: super::Review,
    mut generation: Option<String>,
    rules: Vec<Combination>,
) -> Result<super::Record, Error> {
    project_legacy(&mut review)?;
    if review.combinations != rules {
        return Err(vibeshine_sdk::state::StateError::InvalidValue.into());
    }
    if review.status != super::Status::Approved {
        generation = None;
    }
    tx.execute(
        "UPDATE worker_permissions SET review=?1,generation=?2
         WHERE owner=?3 AND platform=?4 AND scope=?5 AND artifact=?6",
        rusqlite::params![
            serde_json::to_string(&review)?,
            generation,
            review.owner,
            review.platform,
            review.scope,
            review.artifact
        ],
    )?;
    Ok((review, generation))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::{
        Action, Decision, Review, Status, check_selection, decide, list, write,
    };
    use crate::{Database, VerifiedModule, package_worker, signing_message};
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use serde_json::json;

    fn worker(name: &str) -> Operation {
        Operation {
            interface: WORKER_INTERFACE.into(),
            major: WORKER_MAJOR,
            operation: name.into(),
        }
    }

    fn candidate(required: &[Operation], optional: &[Operation]) -> Result<VerifiedModule, Error> {
        let key = SigningKey::from_bytes(&[27; 32]);
        let id = "test.combinations";
        let manifest = json!({"version":2, "drivers":[],
            "privileges":{"required":required,"optional":optional}});
        let bytes = package_worker(vec![1], &serde_json::to_vec(&manifest)?)?;
        let signature = key.sign(&signing_message(id, &bytes)?).to_bytes();
        VerifiedModule::verify(
            id,
            &key.verifying_key().to_public_key_pem(Default::default())?,
            bytes,
            &signature,
        )
    }

    fn selection(review: &Review, optional: Vec<Operation>) -> Decision {
        Decision {
            owner: review.owner.clone(),
            artifact: review.artifact.clone(),
            scope: review.scope.clone(),
            revision: review.revision,
            action: Action::Approve,
            optional,
            confirm_combinations: vec![],
        }
    }

    #[test]
    fn sensitive_network_pairs_are_exact_and_require_separate_consent() -> Result<(), Error> {
        let mut grants = [
            "file.read.input",
            "file.write.output",
            "encoder",
            "process",
            "protected",
            "audio_plan",
        ]
        .map(worker)
        .to_vec();
        assert!(applicable(&grants, &[])?.is_empty());
        grants.push(worker("network.udp.video"));
        grants.push(worker("network.tcp.reports"));
        let rules = applicable(&grants, &[])?;
        assert_eq!(rules.len(), BUILTINS.len());
        for (rule, id) in rules.iter().zip(BUILTINS) {
            assert_eq!(rule.id, id);
            assert_eq!(rule.left.len(), 1);
            assert_eq!(rule.right.len(), 2);
            assert_eq!(rule.action, CombinationAction::Confirm);
            assert!(validate(std::slice::from_ref(rule)).is_err());
        }
        assert!(Combination::check(&rules, &grants, &["network-encoder".into()]).is_err());
        Combination::check(&rules, &grants, &BUILTINS.map(String::from))?;
        Ok(())
    }

    #[test]
    fn update_selection_honors_deployment_rules_and_old_deployment_format() -> Result<(), Error> {
        let db = Database::in_memory()?;
        let offered = vec![worker("state"), worker("settings")];
        let old = serde_json::to_string(&(&offered, Vec::<Operation>::new()))?;
        let mut deployment: DeploymentPolicy = serde_json::from_str(&old)?;
        assert!(!deployment.requires_v2());
        deployment.combinations.push(Combination {
            id: "private".into(),
            action: CombinationAction::Deny,
            left: vec![worker("state")],
            right: vec![worker("settings")],
        });
        assert!(deployment.requires_v2());
        let both = candidate(&offered, &[])?;
        write(&db, |tx| {
            tx.execute(
                "INSERT INTO worker_deployments(owner,platform,scope,available)
                VALUES (?1,?2,'role',?3)",
                rusqlite::params![
                    both.owner(),
                    super::super::platform(),
                    serde_json::to_string(&deployment)?
                ],
            )?;
            Ok(())
        })?;
        assert!(check_selection(&db, &both, None, true).is_err());
        let blocked = list(&db)?.remove(0);
        assert_eq!(blocked.status, Status::Unsupported);
        assert!(decide(&db, selection(&blocked, vec![])).is_err());
        let compatible = candidate(&offered[..1], &offered[1..])?;
        assert!(check_selection(&db, &compatible, None, true).is_err());
        let review = list(&db)?
            .into_iter()
            .find(|r| r.artifact == compatible.artifact_digest())
            .unwrap();
        assert_eq!(review.combinations, deployment.combinations);
        assert!(decide(&db, selection(&review, vec![worker("settings")])).is_err());
        decide(&db, selection(&review, vec![]))?;
        check_selection(&db, &compatible, None, true)?;
        assert!(check_selection(&db, &both, None, true).is_err());
        Ok(())
    }

    #[test]
    fn legacy_pending_console_review_requires_consent_before_first_registration()
    -> Result<(), Error> {
        let db = Database::in_memory()?;
        let grants = [worker("encoder"), worker("network")];
        let module = candidate(&grants, &[])?;
        let deployment: DeploymentPolicy = serde_json::from_value(json!([grants, []]))?;
        let old = write(&db, |tx| {
            let mut old = super::super::register(tx, &module, "legacy", &deployment, None)?.0;
            old.combinations.clear();
            tx.execute(
                "UPDATE worker_permissions SET review=?1",
                [serde_json::to_string(&old)?],
            )?;
            Ok(old)
        })?;
        assert!(decide(&db, selection(&old, vec![])).is_err());
        let review = list(&db)?.remove(0);
        assert_eq!(review.revision, old.revision + 1);
        assert_eq!(review.combinations[0].id, "network-encoder");
        assert!(decide(&db, selection(&review, vec![])).is_err());
        let mut choice = selection(&review, vec![]);
        choice.confirm_combinations.push("network-encoder".into());
        let approved = decide(&db, choice)?;
        assert_eq!(approved.status, Status::Approved);
        let (current, token) = write(&db, |tx| {
            super::super::register(tx, &module, "legacy", &deployment, None)
        })?;
        assert!(token.is_some());
        assert_eq!(current.revision, approved.revision);
        assert_eq!(current.confirmed_combinations, ["network-encoder"]);
        Ok(())
    }

    #[test]
    fn old_combined_approval_requires_new_consent_but_single_grant_stays_active()
    -> Result<(), Error> {
        let grants = [worker("encoder"), worker("network")];
        let module = candidate(&grants[..1], &grants[1..])?;
        let deployment: DeploymentPolicy = serde_json::from_value(json!([grants, []]))?;
        for paired in [false, true] {
            let db = Database::in_memory()?;
            let register = || {
                write(&db, |tx| {
                    super::super::register(tx, &module, "legacy", &deployment, None)
                })
            };
            let mut old = register()?.0;
            old.combinations.clear();
            old.approved = if paired {
                grants.to_vec()
            } else {
                vec![worker("encoder")]
            };
            old.status = Status::Approved;
            write(&db, |tx| {
                tx.execute(
                    "UPDATE worker_permissions SET review=?1, generation='previous', governed=1",
                    [serde_json::to_string(&old)?],
                )?;
                Ok(())
            })?;
            let listed = list(&db)?.remove(0);
            let (current, token) = register()?;
            assert_eq!(listed.revision, current.revision);
            assert_eq!(listed.status, current.status);
            assert_eq!(listed.approved, current.approved);
            assert_eq!(current.revision, 2);
            assert_eq!(current.combinations[0].id, "network-encoder");
            assert_eq!(register()?.0.revision, 2);
            assert_eq!(token.is_none(), paired);
            if paired {
                assert_eq!(current.status, Status::Pending);
                assert!(decide(&db, selection(&current, vec![worker("network")])).is_err());
                let mut choice = selection(&current, vec![worker("network")]);
                choice.confirm_combinations.push("network-encoder".into());
                decide(&db, choice)?;
                assert_ne!(register()?.1.unwrap(), "previous");
            } else {
                assert_eq!(current.status, Status::Approved);
                assert_eq!(current.approved, old.approved);
            }
        }
        Ok(())
    }
}
