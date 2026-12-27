use crate::{Database, Error};
use data_encoding::HEXLOWER;
use ed25519_dalek::{Signature, VerifyingKey, pkcs8::DecodePublicKey};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use vibeshine_sdk::drivers::DriverDependency;
#[cfg(any(target_os = "linux", windows))]
use vibeshine_sdk::logging::{Logger, Warning};

mod manifest;
pub use manifest::{MAX_MANIFEST_BYTES, package_worker};
#[cfg(any(target_os = "linux", windows))]
mod configured;
#[cfg(any(target_os = "linux", windows))]
pub use configured::ConfiguredPackage;

/// A signed one-shot worker completed with a reported failure.
#[cfg(any(target_os = "linux", windows))]
#[derive(Debug)]
pub struct WorkerOperationFailure {
    /// A validated explanation of the failed operation, when supplied.
    pub explanation: Option<Warning>,
}

#[cfg(any(target_os = "linux", windows))]
impl std::fmt::Display for WorkerOperationFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The isolated worker reported a failed operation")?;
        if let Some(explanation) = &self.explanation {
            write!(f, ": {}", explanation.reason)?;
            if let Some(audit_id) = explanation.audit_id {
                write!(f, " (reported audit ID {audit_id})")?;
            }
        }
        Ok(())
    }
}

#[cfg(any(target_os = "linux", windows))]
impl std::error::Error for WorkerOperationFailure {}

pub(crate) const MAX_ARTIFACT: usize = 128 * 1024 * 1024;
pub(crate) const MAX_PUBLIC_KEY: usize = 4 * 1024;

/// Read a trusted configuration or package file with a type and size limit.
/// Linux opens in nonblocking mode so a FIFO without a writer cannot stall startup.
pub fn read_regular_file(path: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
    #[cfg(target_os = "linux")]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        File::from(open(
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
            Mode::empty(),
        )?)
    };
    #[cfg(not(target_os = "linux"))]
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular file",
        ));
    }
    let too_large = || io::Error::new(io::ErrorKind::InvalidData, "file exceeds its size limit");
    let limit = max_bytes as u64;
    if metadata.len() > limit {
        return Err(too_large());
    }
    let mut data = Vec::new();
    // Also enforce the limit while reading in case a file grows after fstat.
    file.take(limit.saturating_add(1)).read_to_end(&mut data)?;
    if data.len() > max_bytes {
        return Err(too_large());
    }
    Ok(data)
}

pub(crate) fn validate_id(id: &str) -> Result<(), Error> {
    if id.is_empty()
        || id.len() > 128
        || !id.as_bytes()[0].is_ascii_lowercase()
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".-_".contains(&b))
    {
        return Err("invalid module ID".into());
    }
    Ok(())
}

/// Exact bytes signed by the publisher with its offline Ed25519 key.
pub fn signing_message(id: &str, artifact: &[u8]) -> Result<Vec<u8>, Error> {
    Ok(signing_input(id, artifact)?.0)
}

fn signing_input(id: &str, artifact: &[u8]) -> Result<(Vec<u8>, String), Error> {
    validate_id(id)?;
    if artifact.is_empty() || artifact.len() > MAX_ARTIFACT {
        return Err("invalid module size".into());
    }
    let digest = Sha256::digest(artifact);
    let mut message = b"vibeshine.native-state-worker.v1\n".to_vec();
    message.extend_from_slice(id.as_bytes());
    message.push(b'\n');
    message.extend_from_slice(&digest);
    Ok((message, HEXLOWER.encode(&digest)))
}

pub(crate) fn publisher_owner(id: &str, key: &VerifyingKey) -> String {
    let fingerprint = HEXLOWER.encode(&Sha256::digest(key.as_bytes()));
    format!("publisher:{fingerprint}:{id}")
}

/// Authentication and operator authorization are independent. Keep the
/// digest of the complete signed image before removing its manifest.
struct SignedImage {
    digest: String,
    owner: String,
    artifact: Vec<u8>,
    manifest: Option<manifest::Manifest>,
}

impl SignedImage {
    fn verify(
        id: &str,
        approved_public_key_pem: &str,
        mut artifact: Vec<u8>,
        signature: &[u8],
    ) -> Result<Self, Error> {
        let (message, digest) = signing_input(id, &artifact)?;
        let key = VerifyingKey::from_public_key_pem(approved_public_key_pem)?;
        key.verify_strict(&message, &Signature::from_slice(signature)?)?;
        let manifest = manifest::read(&mut artifact)?;
        Ok(Self {
            digest,
            owner: publisher_owner(id, &key),
            artifact,
            manifest,
        })
    }

    fn read(
        id: &str,
        approved_public_key: &Path,
        artifact: &Path,
        signature: &Path,
    ) -> Result<Self, Error> {
        validate_id(id)?;
        let key = String::from_utf8(read_regular_file(approved_public_key, MAX_PUBLIC_KEY)?)?;
        let signature = read_regular_file(signature, Signature::BYTE_SIZE)?;
        if signature.len() != Signature::BYTE_SIZE {
            return Err("expected a raw Ed25519 signature".into());
        }
        Self::verify(
            id,
            &key,
            VerifiedModule::read_artifact(artifact)?,
            &signature,
        )
    }

    fn into_module(self) -> VerifiedModule {
        let private_defaults = self.manifest.as_ref().is_some_and(|m| m.version == 3);
        let (drivers, _reuse, request) = self
            .manifest
            .map(|m| (m.drivers, m.reuse, m.privileges))
            .unwrap_or_default();
        VerifiedModule {
            owner: self.owner,
            artifact: self.artifact,
            digest: self.digest,
            private_defaults,
            request,
            #[cfg(any(target_os = "linux", windows))]
            updates: UpdateMode::Fixed,
            #[cfg(any(target_os = "linux", windows))]
            graph: None,
            #[cfg(any(target_os = "linux", windows))]
            session_scope: None,
            #[cfg(any(target_os = "linux", windows))]
            files: Default::default(),
            #[cfg(any(target_os = "linux", windows))]
            native_trust: None,
            #[cfg(any(target_os = "linux", windows))]
            admin_operations: Vec::new(),
            #[cfg(any(target_os = "linux", windows))]
            combinations: Vec::new(),
            drivers,
            #[cfg(any(target_os = "linux", windows))]
            reuse: _reuse,
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
#[derive(PartialEq, Eq)]
pub(crate) enum UpdateMode {
    Fixed,
    ConfiguredOriginal,
    /// A signed release or a fallback after a failed selection check.
    RequireExact,
}

/// Authenticated image. Every launch independently checks the deployment's
/// current permission decision before issuing any worker capabilities.
pub struct VerifiedModule {
    digest: String,
    pub(crate) private_defaults: bool,
    request: Option<vibeshine_sdk::privileges::Request>,
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) updates: UpdateMode,
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) graph: Option<crate::session_config::GraphScope>,
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) session_scope: Option<crate::interfaces::SessionScope>,
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) files: vibeshine_sdk_sandbox::files::FileSet,
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) native_trust: Option<crate::permissions::RootTrust>,
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) admin_operations: Vec<vibeshine_sdk::privileges::Operation>,
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) combinations: Vec<vibeshine_sdk_security::Combination>,
    owner: String,
    artifact: Vec<u8>,
    drivers: Vec<DriverDependency>,
    #[cfg(any(target_os = "linux", windows))]
    reuse: manifest::WorkerReuse,
}
impl VerifiedModule {
    /// The ID and public key come from trusted host configuration. Verification
    /// binds the worker ABI, executable, and any appended driver declarations.
    pub fn verify(
        id: &str,
        approved_public_key_pem: &str,
        artifact: Vec<u8>,
        signature: &[u8],
    ) -> Result<Self, Error> {
        Ok(SignedImage::verify(id, approved_public_key_pem, artifact, signature)?.into_module())
    }

    /// Load and verify the operator's pinned key, raw Ed25519 signature and image.
    pub fn verify_files(
        id: &str,
        approved_public_key: &Path,
        artifact: &Path,
        signature: &Path,
    ) -> Result<Self, Error> {
        Ok(SignedImage::read(id, approved_public_key, artifact, signature)?.into_module())
    }

    /// Inspect the verified package without creating a worker, opening state
    /// or authorizing any declared operation. Plain images have no manifest.
    pub fn inspect_files(
        id: &str,
        approved_public_key: &Path,
        artifact: &Path,
        signature: &Path,
    ) -> Result<serde_json::Value, Error> {
        let image = SignedImage::read(id, approved_public_key, artifact, signature)?;
        let requires_approval = image.manifest.as_ref().is_some_and(|manifest| {
            manifest.privileges.as_ref().is_some_and(|request| {
                !crate::permissions::private_launch(request, manifest.version == 3)
            })
        });
        Ok(serde_json::json!({
            "owner": image.owner,
            "artifact":image.digest,
            "requires_approval":requires_approval,
            "manifest": image.manifest,
        }))
    }

    pub fn read_artifact(path: &Path) -> Result<Vec<u8>, Error> {
        Ok(read_regular_file(path, MAX_ARTIFACT)?)
    }
    pub(crate) fn native_registration(&self) -> bool {
        #[cfg(any(target_os = "linux", windows))]
        {
            self.native_trust.is_some()
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            false
        }
    }
    pub fn artifact_digest(&self) -> &str {
        &self.digest
    }
    pub fn privilege_request(&self) -> Option<&vibeshine_sdk::privileges::Request> {
        self.request.as_ref()
    }
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) fn track_updates(mut self, mode: UpdateMode) -> Self {
        self.updates = mode;
        self
    }
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) fn tracks_updates(&self) -> bool {
        self.updates != UpdateMode::Fixed
    }
    pub(crate) fn owner(&self) -> &str {
        &self.owner
    }

    /// Merge trusted deployment requirements into the signed package's declarations.
    pub fn with_configured_drivers(
        mut self,
        drivers: Vec<DriverDependency>,
    ) -> Result<Self, Error> {
        self.drivers = manifest::merge(self.drivers, drivers)?;
        Ok(self)
    }

    /// Persist this deployment's declarations and check readiness for one launch.
    /// A missing required driver leaves the plugin unavailable for this attempt.
    #[cfg(any(target_os = "linux", windows))]
    pub fn prepare_launch(
        &self,
        db: Option<&Database>,
        logger: &Logger,
    ) -> Result<Option<WorkerLaunch<'_>>, Error> {
        if let Some(db) = db {
            self.record_drivers(db, logger)?;
        }
        Ok(
            vibeshine::drivers::dependencies_available(&self.drivers, logger).then_some(
                WorkerLaunch {
                    module: self,
                    checked: true,
                    recorded_in: db.cloned(),
                },
            ),
        )
    }

    #[cfg(any(target_os = "linux", windows))]
    fn record_drivers(&self, db: &Database, logger: &Logger) -> Result<(), Error> {
        db.record_driver_dependencies(self, &self.drivers)
            .inspect_err(|_| {
                let _ = logger.log_warning(
                    "Could not record the plugin driver declaration",
                    "The host could not save the verified requirements to the driver catalog",
                    "The host will skip the plugin.",
                );
            })
    }

    /// Record the same standalone deployment the launcher would use, without
    /// starting the executable, accessing its state or activating a worker.
    #[cfg(any(target_os = "linux", windows))]
    pub fn review_standalone(
        &self,
        db: &Database,
        protected: bool,
    ) -> Result<Option<crate::permissions::Review>, Error> {
        #[cfg(windows)]
        if protected {
            return Err("protected worker storage is unavailable in AppContainer".into());
        }
        crate::permissions::Deployment::standalone(
            crate::interfaces::WorkerAccount::select(None)?,
            protected,
        )
        .preview(self, db)
    }

    /// Launch with an additional operator-provisioned protected-state grant.
    #[cfg(target_os = "linux")]
    pub fn run_with_protected_state(&self, db: &Database) -> Result<(), Error> {
        WorkerLaunch::from(self).resolve(Some(db))?;
        let account = crate::interfaces::WorkerAccount::select(None)?;
        let activation =
            crate::permissions::Deployment::standalone(account, true).authorize(self, Some(db))?;
        let grant = crate::protected::linux::worker_store(self)?;
        backend::run(
            self,
            db,
            Some(grant.as_ref()),
            None,
            account,
            backend::Resources::default(),
            activation,
        )
    }

    /// Runs the native worker until it exits, serving only its private state channel.
    pub fn run(&self, db: &Database) -> Result<(), Error> {
        #[cfg(any(target_os = "linux", windows))]
        {
            WorkerLaunch::from(self).resolve(Some(db))?;
            let account = crate::interfaces::WorkerAccount::select(None)?;
            let activation = crate::permissions::Deployment::standalone(account, false)
                .authorize(self, Some(db))?;
            backend::run(
                self,
                db,
                None,
                None,
                account,
                backend::Resources::default(),
                activation,
            )
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (db, &self.artifact);
            Err("no isolated native worker backend on this platform".into())
        }
    }
}

/// An authenticated package selected for one worker launch. Trusted loaders may
/// pass a checked value after preflighting each member of a provider chain.
#[cfg(any(target_os = "linux", windows))]
pub struct WorkerLaunch<'a> {
    module: &'a VerifiedModule,
    checked: bool,
    recorded_in: Option<Database>,
}

#[cfg(any(target_os = "linux", windows))]
impl<'a> From<&'a VerifiedModule> for WorkerLaunch<'a> {
    fn from(module: &'a VerifiedModule) -> Self {
        Self {
            module,
            checked: false,
            recorded_in: None,
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
impl<'a> WorkerLaunch<'a> {
    pub(crate) fn module(&self) -> &'a VerifiedModule {
        self.module
    }

    pub(crate) fn resolve(self, db: Option<&Database>) -> Result<&'a VerifiedModule, Error> {
        let logger = crate::diagnostic_logger(self.module.owner());
        self.resolve_with_logger(db, &logger)
    }

    pub(crate) fn resolve_with_logger(
        self,
        db: Option<&Database>,
        logger: &Logger,
    ) -> Result<&'a VerifiedModule, Error> {
        if self.checked {
            // A caller can preflight before selecting the session's database.
            if let Some(db) = db
                && !self
                    .recorded_in
                    .as_ref()
                    .is_some_and(|old| old.shares_connection(db))
            {
                self.module.record_drivers(db, logger)?;
            }
        } else if self.module.prepare_launch(db, logger)?.is_none() {
            return Err("worker has an unavailable required driver".into());
        }
        Ok(self.module)
    }
}

#[cfg(any(target_os = "linux", windows))]
pub(crate) mod backend;

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use vibeshine_sdk::drivers::Requirement;
    #[test]
    fn signature_binds_bytes_id_and_approved_publisher() {
        let a = SigningKey::from_bytes(&[21; 32]);
        let b = SigningKey::from_bytes(&[42; 32]);
        let sig = a
            .sign(&signing_message("display", b"module").unwrap())
            .to_bytes();
        let verify = |id, pem: &SigningKey, data: &[u8]| {
            VerifiedModule::verify(
                id,
                &pem.verifying_key()
                    .to_public_key_pem(Default::default())
                    .unwrap(),
                data.into(),
                &sig,
            )
        };
        assert!(verify("display", &a, b"module").is_ok());
        assert!(verify("audio", &a, b"module").is_err());
        assert!(verify("display", &a, b"different").is_err());
        assert!(verify("display", &b, b"module").is_err());
        assert!(verify("display\n", &a, b"module").is_err());
    }

    #[test]
    fn signed_requests_are_bound_to_the_full_authenticated_image() -> Result<(), Error> {
        let key = SigningKey::from_bytes(&[42; 32]);
        let pem = key.verifying_key().to_public_key_pem(Default::default())?;
        for level in ["user", "admin", "root"] {
            let declaration =
                serde_json::json!({"version":2, "drivers":[], "privileges":{"level":level}});
            let image = package_worker(b"worker".to_vec(), &serde_json::to_vec(&declaration)?)?;
            let sig = key.sign(&signing_message("display", &image)?).to_bytes();
            let signed = SignedImage::verify("display", &pem, image.clone(), &sig)?;
            assert_eq!(signed.digest, HEXLOWER.encode(&Sha256::digest(&image)));
            assert_eq!(
                serde_json::to_value(signed.manifest)?["privileges"]["level"],
                level
            );
            assert!(
                VerifiedModule::verify("display", &pem, image.clone(), &sig)?
                    .privilege_request()
                    .is_some()
            );
            assert!(SignedImage::verify("other", &pem, image, &sig).is_err());
        }
        Ok(())
    }

    #[test]
    fn signed_manifest_binds_requirements_and_launch_uses_the_original_image() -> Result<(), Error>
    {
        let key = SigningKey::from_bytes(&[33; 32]);
        let public_key = key.verifying_key().to_public_key_pem(Default::default())?;
        let executable = b"original worker image";
        let package = package_worker(
            executable.to_vec(),
            br#"{"version":1,"drivers":[{"id":"linux.module.example","requirement":"required","install_package":"example-dkms"}]}"#,
        )?;
        let signature = key.sign(&signing_message("display", &package)?).to_bytes();
        let verify =
            |artifact| VerifiedModule::verify("display", &public_key, artifact, &signature);

        let mut tampered = package.clone();
        tampered[executable.len()] ^= 1;
        assert!(verify(tampered).is_err());
        assert!(verify(executable.to_vec()).is_err());

        let module = verify(package.clone())?;
        assert_eq!(module.artifact, executable);
        let mut configured = DriverDependency::new("linux.module.example", Requirement::Optional);
        let merged = module.with_configured_drivers(vec![configured.clone()])?;
        let drivers = &merged.drivers;
        assert_eq!(drivers[0].requirement, Requirement::Required);
        assert_eq!(drivers[0].install_package.as_deref(), Some("example-dkms"));
        configured.install_package = Some("other-dkms".into());
        assert!(
            verify(package)?
                .with_configured_drivers(vec![configured])
                .is_err()
        );
        Ok(())
    }
}
