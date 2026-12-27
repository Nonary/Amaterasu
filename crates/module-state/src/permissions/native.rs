//! The trusted host's startup arguments form a second, independent consent
//! boundary. Nothing in a graph, package, web request or database can add a pin.
use super::{Action, Database, Decision, Error, Origin, Review, Status, apply};
use data_encoding::HEXLOWER;
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, sync::Arc};
use vibeshine_sdk::privileges::Level;

/// Pins supplied by the local operator to this host instance. The default
/// permits no native third-party code. These are identifiers, not secrets.
#[derive(Clone, Default)]
pub struct RootTrust(Arc<BTreeSet<[u8; 32]>>);

impl RootTrust {
    /// Consume repeated --trust-root-plugin PIN pairs before other arguments.
    pub fn parse_prefix(mut args: &[String]) -> Result<(Self, &[String]), Error> {
        let mut pins = BTreeSet::new();
        while args
            .first()
            .is_some_and(|flag| flag == "--trust-root-plugin")
        {
            let [_, pin, tail @ ..] = args else {
                return Err("missing Root plugin approval pin".into());
            };
            let mut bytes = [0; 32];
            if pin.len() != 64
                || HEXLOWER.decode_mut(pin.as_bytes(), &mut bytes).is_err()
                || !pins.insert(bytes)
            {
                return Err("expected a distinct 64-character lowercase Root plugin pin".into());
            }
            args = tail;
        }
        Ok((Self(Arc::new(pins)), args))
    }

    pub(super) fn check(&self, review: &Review, generation: &str) -> Result<(), Error> {
        if !self.0.contains(&pin(review, generation)?) {
            return Err("missing matching local startup pin for this Root approval".into());
        }
        require_elevated()
    }
}

// Include the exact original approval generation. A revoke/approve cycle
// for identical bytes requires an independent new startup pin.
fn pin(review: &Review, generation: &str) -> Result<[u8; 32], Error> {
    if review.request.level != Level::Root
        || review.status != Status::Approved
        || generation.is_empty()
        || !review.scope.starts_with(PREFIX)
    {
        return Err("expected an approved native Root deployment".into());
    }
    let mut digest = Sha256::new();
    digest.update(b"amaterasu.native-provider.approval.v1\0");
    // Process-local observations such as the active count never affect identity.
    digest.update(serde_json::to_vec(&(
        &review.owner,
        &review.artifact,
        &review.platform,
        &review.scope,
        &review.request,
        &review.available,
        &review.approved,
        review.revision,
        generation,
    ))?);
    Ok(digest.finalize().into())
}

pub(super) const PREFIX: &str = "Native Root · ";

pub(super) fn scope(role: &str) -> Result<String, Error> {
    #[cfg(target_os = "linux")]
    let identity = "Linux UID 0";
    #[cfg(windows)]
    let identity = format!(
        "elevated Windows account {}",
        vibeshine_sdk_sandbox::windows::account()?
    );
    Ok(format!("{PREFIX}{identity} · {role}"))
}

fn require_elevated() -> Result<(), Error> {
    #[cfg(target_os = "linux")]
    if !rustix::process::getuid().is_root() || !rustix::process::geteuid().is_root() {
        return Err(
            "native Root plugins require an already privileged local operator and host".into(),
        );
    }
    #[cfg(windows)]
    vibeshine_sdk_sandbox::windows::native_account()?;
    Ok(())
}

#[derive(serde::Serialize)]
pub struct RootApproval {
    pub review: Review,
    pub launch_pin: String,
}

/// Local full-trust approval only. Never expose on a worker or console route.
/// The operator supplies the result independently at host startup.
pub fn approve_root(db: &Database, decision: Decision) -> Result<RootApproval, Error> {
    require_elevated()?;
    if decision.action != Action::Approve || !decision.scope.starts_with(PREFIX) {
        return Err("expected a local approval of an explicit native Root deployment".into());
    }
    let (review, generation) = apply(db, decision, Origin::Native)?;
    let generation = generation.ok_or("Root approval missing generation")?;
    let launch_pin = HEXLOWER.encode(&pin(&review, &generation)?);
    Ok(RootApproval { review, launch_pin })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vibeshine_sdk::privileges::{Operation, Request};

    #[test]
    fn startup_pins_are_explicit_canonical_distinct_and_leave_serve_arguments_alone() {
        let flag = "--trust-root-plugin".to_string();
        let pin = "ad".repeat(32);
        assert!(RootTrust::parse_prefix(std::slice::from_ref(&flag)).is_err());
        for invalid in [pin.to_uppercase(), "0".repeat(63), "x".repeat(64)] {
            assert!(RootTrust::parse_prefix(&[flag.clone(), invalid]).is_err());
        }
        let mut args = vec![flag.clone(), pin.clone(), flag, pin];
        assert!(RootTrust::parse_prefix(&args).is_err());
        args[3] = "ce".repeat(32);
        args.extend(["--init-port".into(), "443".into(), "--lan".into()]);
        let (trust, rest) = RootTrust::parse_prefix(&args).unwrap();
        assert_eq!(rest, &args[4..]);
        assert_eq!(trust.0.len(), 2);
        let (empty, unchanged) = RootTrust::parse_prefix(rest).unwrap();
        assert!(empty.0.is_empty());
        assert_eq!(unchanged, rest);
    }

    #[test]
    fn pin_follows_the_exact_decision_and_ignores_runtime_observations() {
        let mut review = Review {
            private_defaults: false,
            files: Default::default(),
            previous_grants: None,
            owner: "example".into(),
            platform: "linux-x86_64".into(),
            artifact: "a".repeat(64),
            scope: format!("{PREFIX}Linux UID 0 · provider example v1"),
            request: Request {
                level: Level::Root,
                optional: vec![Operation {
                    interface: "example.service".into(),
                    major: 1,
                    operation: "read".into(),
                }],
                ..Default::default()
            },
            status: Status::Approved,
            available: vec![],
            combinations: vec![],
            confirmed_combinations: vec![],
            approved: vec![],
            revision: 2,
            isolation: None,
        };
        review.available.clone_from(&review.request.optional);
        let expected = pin(&review, "original").unwrap();
        review.isolation = super::super::activation::observed(&review, None);
        assert_eq!(pin(&review, "original").unwrap(), expected);
        assert_ne!(pin(&review, "next").unwrap(), expected);
        review.approved.clone_from(&review.available);
        assert_ne!(pin(&review, "original").unwrap(), expected);
        review.approved.clear();
        review.revision += 1;
        assert_ne!(pin(&review, "original").unwrap(), expected);
        review.status = Status::Revoked;
        assert!(pin(&review, "original").is_err());
    }
}
