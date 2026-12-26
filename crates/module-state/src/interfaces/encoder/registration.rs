//! Diagnostic approval never authorizes delivery of a player's frames.
use super::{NetworkHost, SignedEncoderProvider, WorkerAccount, WorkerMedia};
use crate::{
    ConfiguredPackage, Error, PluginSettings, diagnostic_logger,
    module::validate_id,
    permissions::{Deployment, Review},
    read_regular_file,
};
use std::path::Path;
use vibeshine_sdk::{
    logging::{FailureAction, Warning},
    privileges::{Level, WORKER_INTERFACE, WORKER_MAJOR},
};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    package: ConfiguredPackage,
    worker_account: Option<WorkerAccount>,
    #[serde(default)]
    media: WorkerMedia,
}

fn failed(reason: &str) {
    let _ = diagnostic_logger("vibeshine-core.encoder").record_warning(
        Warning::new(
            "Could not register the configured signed encoder",
            reason,
            "This provider is unavailable. The host can assess other compatible encoder routes.",
        )
        .for_operation("encoder.register", FailureAction::Degrade),
    );
}

fn read(path: &Path) -> Result<Registration, Error> {
    let contents = read_regular_file(path, 256 * 1024)
        .inspect_err(|_| failed("The approved encoder configuration could not be read"))?;
    let config: Registration = serde_json::from_slice(&contents)
        .inspect_err(|_| failed("The approved encoder configuration is invalid"))?;
    validate_id(&config.package.id)
        .inspect_err(|_| failed("The configured encoder ID is invalid"))?;
    if matches!(
        config.package.id.as_str(),
        "vibeshine.encode" | "vibeshine.nvenc" | "vibeshine.amf" | "vibeshine.pyrowave"
    ) {
        let reason = "The encoder package uses an ID reserved for a built-in provider";
        failed(reason);
        return Err(reason.into());
    }
    Ok(config)
}

impl SignedEncoderProvider {
    /// Read the same operator pin for package update discovery, without launching.
    pub fn configured_package(config_file: &Path) -> Result<ConfiguredPackage, Error> {
        Ok(read(config_file)?.package)
    }

    /// Resolve and verify the current package once. All probes and the resulting
    /// session use these exact bytes, even if a newer package is installed.
    pub fn from_config(
        settings: PluginSettings,
        host: Option<NetworkHost>,
        config_file: &Path,
    ) -> Result<(String, Self), Error> {
        let config = read(config_file)?;
        let directory = config_file.parent().unwrap_or_else(|| Path::new("."));
        let module = config
            .package
            .verify(directory)
            .inspect_err(|_| {
                failed("The host could not verify the configured publisher and executable")
            })?
            .with_configured_drivers(config.package.drivers)
            .inspect_err(|_| failed("The signed package has conflicting driver declarations"))?;
        let provider = match host {
            Some(host) => Self::with_network(module, config.worker_account, config.media, host),
            None => Self::new(module, config.worker_account, config.media),
        }
        .inspect_err(|_| failed("The host could not prepare the approved worker account"))?;
        Ok((config.package.id, provider.with_settings(settings)))
    }

    /// Bind this provider to the reviewed live-stream role. Legacy and diagnostic
    /// packages cannot opt themselves in by publishing an encoder descriptor.
    pub fn for_playback(mut self) -> Result<Self, Error> {
        if self.interfaces.settings.is_none()
            || !self.module.privilege_request().is_some_and(|request| {
                request.level == Level::User
                    && request.required.iter().any(|op| {
                        op.interface == WORKER_INTERFACE
                            && op.major == WORKER_MAJOR
                            && op.operation == "encoder"
                    })
            })
        {
            let reason = "Playback requires a permission database and a signed User v2 package requiring vibeshine.worker v1 encoder";
            failed(reason);
            return Err(reason.into());
        }
        self.playback = true;
        Ok(self)
    }

    pub(super) fn deployment(&self) -> Deployment<'_> {
        let role = if self.playback {
            "playback video encoder"
        } else {
            "video encoder"
        };
        let deployment = Deployment::new(role, self.interfaces.account)
            .media(&self.media)
            .channel("settings", self.interfaces.settings.is_some());
        if self.playback {
            deployment.requiring_user("encoder")
        } else {
            deployment.requiring("encoder")
        }
    }

    /// Enqueue or retrieve this exact signed v2 request. Never start a worker.
    /// Each actual launch independently checks the operator decision again.
    pub fn review(&self) -> Result<Review, Error> {
        let settings = self
            .interfaces
            .settings
            .as_ref()
            .ok_or("missing encoder permission database")?;
        self.deployment()
            .preview(&self.module, settings.database())?
            .ok_or_else(|| "a signed v2 declaration is required to review an encoder".into())
    }
}

#[cfg(test)]
#[test]
fn managed_playback_requires_a_new_user_grant_and_rejects_downgrades() -> Result<(), Error> {
    use crate::{
        Database, VerifiedModule, package_worker,
        permissions::{Action, Decision, Status, approve_update, decide, list},
        signing_message,
    };
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use serde_json::json;

    struct Temp(std::path::PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce)?;
    let path = Temp(std::env::temp_dir().join(data_encoding::HEXLOWER.encode(&nonce)));
    let db = Database::open(&path.0)?;
    let key = SigningKey::from_bytes(&[17; 32]);
    let public = key.verifying_key().to_public_key_pem(Default::default())?;
    let module = |version: u8, level: &str| -> Result<VerifiedModule, Error> {
        let id = "test.managed-encoder";
        let image = if level == "legacy" {
            vec![version]
        } else {
            package_worker(
                vec![version],
                &serde_json::to_vec(&json!({
                    "version": 2, "drivers": [],
                    "privileges": {"level":level, "required":[
                        {"interface":"vibeshine.worker","major":1,"operation":"encoder"}
                    ]}
                }))?,
            )?
        };
        let signature = key.sign(&signing_message(id, &image)?).to_bytes();
        Ok(VerifiedModule::verify(id, &public, image, &signature)?.track_updates())
    };
    let original = SignedEncoderProvider::new(
        module(1, "user")?,
        WorkerAccount::for_test(),
        WorkerMedia::default(),
    )?
    .with_settings(PluginSettings::new(db.clone()))
    .for_playback()?;
    let pending = original.review()?;
    assert_eq!(pending.status, Status::Pending);
    assert!(approve_update(&db, &module(2, "legacy")?).is_err());
    let approve = |r: Review| {
        decide(
            &db,
            Decision {
                owner: r.owner,
                artifact: r.artifact,
                scope: r.scope,
                revision: r.revision,
                action: Action::Approve,
                optional: vec![],
            },
        )
    };
    approve(pending)?;
    let admin = module(3, "admin")?;
    assert!(approve_update(&db, &admin).is_err());
    let updated = module(4, "user")?;
    assert!(approve_update(&db, &updated).is_err());
    let review = |m: &VerifiedModule| -> Result<Review, Error> {
        list(&db)?
            .into_iter()
            .find(|r| r.artifact == m.artifact_digest())
            .ok_or_else(|| "missing update review".into())
    };
    assert_eq!(review(&admin)?.status, Status::Unsupported);
    assert_eq!(review(&updated)?.status, Status::Pending);
    approve(review(&updated)?)?;
    approve_update(&db, &updated)
}
