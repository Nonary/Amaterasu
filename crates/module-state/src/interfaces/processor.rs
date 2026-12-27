//! Opt-in qualification route for a persistent User GPU worker. No automatic
//! selection in capture or playback. Only lend fresh, dedicated scratch
//! buffers that will never be returned to a shared capture pool.
use super::WorkerAccount;
use crate::{
    Database, Error, VerifiedModule,
    module::backend,
    permissions::{Deployment, Review},
};
use std::{
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::PathBuf,
    time::{Duration, Instant},
};
use vibeshine_sdk::{
    frame_processor::{Client, Format, OPERATION},
    logging::{FailureAction, Logger, Warning},
    outcome::Completion,
    stream::dmabuf::DmaBufFrame,
};

/// A single host-owned assignment. Rotate the resource ID when changing its
/// source. The package cannot select a device, a source or a frame shape.
pub struct ProcessorConfig {
    pub render_node: PathBuf,
    pub resource: String,
    pub format: Format,
    pub account: Option<WorkerAccount>,
}

impl ProcessorConfig {
    fn deployment(
        &self,
        module: &VerifiedModule,
        account: WorkerAccount,
    ) -> Result<Deployment<'static>, Error> {
        if module.privilege_request().is_none() {
            return Err("Frame processors require a signed User declaration".into());
        }
        self.format.validate()?;
        crate::module::validate_id(&self.resource)?;
        let suffix = self
            .render_node
            .to_str()
            .and_then(|s| s.strip_prefix("/dev/dri/renderD"))
            .ok_or("A DRM render node is required")?;
        if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Invalid render node".into());
        }
        let role = format!(
            "frame processor v1 · {} · {} · {}x{} linear XRGB8888 sRGB · capacity 1",
            self.resource,
            self.render_node.display(),
            self.format.width,
            self.format.height
        );
        Ok(Deployment::new(role, account).requiring_user(OPERATION))
    }

    pub fn review(&self, module: &VerifiedModule, db: &Database) -> Result<Review, Error> {
        self.deployment(module, WorkerAccount::select(self.account)?)?
            .preview(module, db)?
            .ok_or_else(|| "Missing signed processor request".into())
    }

    pub fn open(&self, module: &VerifiedModule, db: &Database) -> Result<SignedProcessor, Error> {
        let logger = crate::diagnostic_logger(module.owner());
        let start = || -> Result<_, Error> {
            let account = WorkerAccount::select(self.account)?;
            let deployment = self.deployment(module, account)?;
            let launch = module
                .prepare_launch(Some(db), &logger)?
                .ok_or("Required driver unavailable")?;
            let activation = deployment.authorize(launch.module(), Some(db))?;
            let mut resources = backend::Resources {
                processor: Some(&self.render_node),
                activation,
                ..Default::default()
            };
            if module.private_defaults {
                resources.state = Some(std::sync::Arc::new(db.worker_store(module)));
                resources.settings = Some(std::sync::Arc::new(crate::PluginSettings::for_worker(
                    db, module,
                )?));
            }
            let (host, child) = UnixStream::pair()?;
            let input = OwnedFd::from(child.try_clone()?);
            let output = OwnedFd::from(child);
            let worker = backend::spawn(
                launch.module(),
                account,
                resources,
                input.into(),
                output.into(),
            )?;
            let client = Client::open(host, self.format, Instant::now() + Duration::from_secs(3))?;
            if !worker.active() {
                return Err("Processor permissions withdrawn".into());
            }
            worker.confirm();
            Ok(SignedProcessor {
                session: Some((client, worker)),
                logger: logger.clone(),
            })
        };
        start().inspect_err(|_| warn(&logger, "The approved processor or GPU could not start"))
    }
}

fn warn(logger: &Logger, reason: &str) {
    let _ = logger.record_warning(
        Warning::new(
            "Frame processor unavailable",
            reason,
            "The host will not publish an image from this processor.",
        )
        .for_operation("frame.process", FailureAction::FailOperation),
    );
}

pub struct SignedProcessor {
    session: Option<(Client, backend::WorkerProcess)>,
    logger: Logger,
}

impl SignedProcessor {
    /// One bounded exchange. Consume both allocations on any failure. The
    /// result's presentation identity comes from the host, never the worker.
    pub fn process(
        &mut self,
        input: DmaBufFrame,
        output: DmaBufFrame,
        until: Instant,
    ) -> Result<Completion<Option<DmaBufFrame>>, Error> {
        let run = || -> Result<_, Error> {
            // Keep tuple drop order on all error paths. Close the channel
            // before waiting for the worker to finish cleanup on EOF.
            let mut session = self.session.take().ok_or("Processor retired")?;
            let (client, worker) = &mut session;
            if !worker.active() {
                return Err("Processor permission withdrawn".into());
            }
            let deadline = until.min(Instant::now() + Duration::from_secs(2));
            let result =
                client.process(input, output, deadline, || worker.active(), &self.logger)?;
            if !worker.active() || Instant::now() >= deadline {
                return Err("Processor approval or deadline expired".into());
            }
            if result.result.is_some() {
                self.session = Some(session);
            }
            Ok(result)
        };
        run().inspect_err(|_| {
            warn(
                &self.logger,
                "The frame exchange or permission check failed",
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        package_worker,
        permissions::{self, Action, Decision, Status},
        signing_message,
    };
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};

    fn module(level: &str, op: &str) -> VerifiedModule {
        let manifest = serde_json::json!({"version":2,"drivers":[],"privileges":{"level":level,
            "required":[{"interface":"vibeshine.worker","major":1,"operation":op}]}});
        let bytes = package_worker(
            b"unexecutable".to_vec(),
            &serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let key = SigningKey::from_bytes(&[39; 32]);
        let id = "fixture.processor";
        let sig = key.sign(&signing_message(id, &bytes).unwrap());
        VerifiedModule::verify(
            id,
            &key.verifying_key()
                .to_public_key_pem(Default::default())
                .unwrap(),
            bytes,
            &sig.to_bytes(),
        )
        .unwrap()
    }

    #[test]
    fn approval_is_specific_to_user_role_device_shape_and_source() -> Result<(), Error> {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce)?;
        let dir = std::env::temp_dir().join(data_encoding::HEXLOWER.encode(&nonce));
        std::fs::create_dir(&dir)?;
        let db = Database::open(&dir.join("permissions.db"))?;
        let mut config = ProcessorConfig {
            account: WorkerAccount::for_test(),
            resource: "seat.video".into(),
            render_node: "/dev/dri/renderD129".into(),
            format: Format {
                width: 1920,
                height: 1080,
            },
        };
        for wrong in [module("admin", "encoder"), module("user", "encoder")] {
            let review = config.review(&wrong, &db)?;
            assert_eq!(review.status, Status::Unsupported);
            assert!(config.open(&wrong, &db).is_err());
        }
        let worker = module("user", "process");
        let r = config.review(&worker, &db)?;
        assert_eq!(r.status, Status::Pending);
        assert!(config.open(&worker, &db).is_err());
        permissions::decide(
            &db,
            Decision {
                owner: r.owner,
                scope: r.scope,
                artifact: r.artifact,
                revision: r.revision,
                action: Action::Approve,
                confirm_combinations: vec![],
                optional: vec![],
            },
        )?;
        assert_eq!(config.review(&worker, &db)?.status, Status::Approved);
        config.format.width = 1280;
        assert_eq!(config.review(&worker, &db)?.status, Status::Pending);
        config.format.width = 1920;
        config.render_node = "/dev/dri/renderD130".into();
        assert_eq!(config.review(&worker, &db)?.status, Status::Pending);
        config.render_node = "/dev/dri/renderD129".into();
        config.resource = "another.source".into();
        assert_eq!(config.review(&worker, &db)?.status, Status::Pending);
        config.render_node = "/dev/dri/card1".into();
        assert!(config.review(&worker, &db).is_err());
        drop(db);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
}
