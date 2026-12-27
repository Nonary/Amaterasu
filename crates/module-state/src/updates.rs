//! Signed plugin releases. Only the deployment configuration selects a publisher,
//! repository and local directory. Repository data never supplies paths or grants.
use crate::{
    Database, Error, VerifiedModule,
    module::{MAX_ARTIFACT, MAX_PUBLIC_KEY},
    read_regular_file,
};
use data_encoding::HEXLOWER;
use ed25519_dalek::{Signature, VerifyingKey, pkcs8::DecodePublicKey};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};
use vibeshine_sdk::drivers::DriverDependency;

pub const BUNDLE_ID: &str = "vibeshine-core";
pub const MAX_RELEASE: usize = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    version: String,
    repository: String,
    directory: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    pinned_key: PathBuf,
    updates: Source,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Release {
    version: String,
    sha256: String,
    worker_signature: Option<String>,
    proof: String,
}

impl Release {
    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn filename(&self) -> String {
        format!("{}.bin", self.sha256)
    }
}

/// Verified bytes are still staged. No change to the active version was made.
#[derive(Debug)]
pub struct PermissionRequired;

impl std::fmt::Display for PermissionRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The signed worker update lacks approval for its deployment")
    }
}

impl std::error::Error for PermissionRequired {}

#[derive(Clone, PartialEq)]
pub struct Package {
    id: String,
    settings_id: Option<String>,
    key: String,
    repository: String,
    directory: PathBuf,
    base: Version,
    original_worker: Option<(PathBuf, PathBuf)>,
    // A bundle has its own signing domain and can never be selected by a worker.
    drivers: Option<Vec<DriverDependency>>,
}

fn version(text: &str) -> Result<Version, Error> {
    let v = Version::parse(text)?;
    if text.len() > 64 || !v.build.is_empty() || !v.pre.is_empty() {
        return Err("expected a stable release version".into());
    }
    Ok(v)
}

impl Package {
    pub fn bundle(config: &Path) -> Result<Self, Error> {
        let bundle: Bundle = serde_json::from_slice(&read_regular_file(config, 16384)?)?;
        Self::open(
            BUNDLE_ID,
            config.parent().unwrap_or(Path::new(".")),
            &bundle.pinned_key,
            &bundle.updates,
            None,
        )
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(crate) fn worker(
        id: &str,
        root: &Path,
        pin: &Path,
        source: &Source,
        drivers: Vec<DriverDependency>,
        original: (&Path, &Path),
    ) -> Result<Self, Error> {
        crate::module::validate_id(id)?;
        if id == BUNDLE_ID {
            return Err("reserved bundle ID".into());
        }
        let mut package = Self::open(id, root, pin, source, Some(drivers))?;
        package.original_worker = Some((root.join(original.0), root.join(original.1)));
        Ok(package)
    }

    fn open(
        id: &str,
        root: &Path,
        pin: &Path,
        source: &Source,
        drivers: Option<Vec<DriverDependency>>,
    ) -> Result<Self, Error> {
        let key = String::from_utf8(read_regular_file(&root.join(pin), MAX_PUBLIC_KEY)?)?;
        let pin = VerifyingKey::from_public_key_pem(&key)?;
        let fingerprint = HEXLOWER.encode(&Sha256::digest(pin.as_bytes()));
        if source.directory.as_os_str().is_empty() || source.repository.is_empty() {
            return Err("missing package repository or storage directory".into());
        }
        Ok(Self {
            id: id.to_string(),
            settings_id: drivers
                .as_ref()
                .map(|_| crate::settings::worker_settings_id(&fingerprint, id)),
            key,
            directory: root
                .join(&source.directory)
                .join(format!("{id}-{fingerprint}")),
            base: version(&source.version)?,
            original_worker: None,
            repository: source.repository.clone(),
            drivers,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    /// Only a matching publisher and module can provide this worker's settings.
    pub fn settings_id(&self) -> Option<&str> {
        self.settings_id.as_deref()
    }
    pub fn repository(&self) -> &str {
        &self.repository
    }
    pub fn target(&self) -> String {
        format!(
            "{}/{}-{}",
            self.id,
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    }
    pub fn limit(&self) -> usize {
        if self.drivers.is_some() {
            MAX_ARTIFACT
        } else {
            256 * 1024 * 1024
        }
    }

    pub fn verify_release(&self, bytes: &[u8]) -> Result<Release, Error> {
        let release: Release = serde_json::from_slice(bytes)?;
        self.authenticate(&release)?;
        Ok(release)
    }

    fn authenticate(&self, release: &Release) -> Result<Version, Error> {
        let v = version(&release.version)?;
        if HEXLOWER.decode(release.sha256.as_bytes())?.len() != 32
            || self.drivers.is_some() != release.worker_signature.is_some()
        {
            return Err("invalid release type or digest".into());
        }
        let signature = release.worker_signature.as_deref().unwrap_or("");
        if self.drivers.is_some()
            && HEXLOWER.decode(signature.as_bytes())?.len() != Signature::BYTE_SIZE
        {
            return Err("invalid worker signature".into());
        }
        let message = format!(
            "vibeshine.package.v1\n{}\n{v}\n{}\n{signature}\n",
            self.target(),
            release.sha256
        );
        let proof = Signature::from_slice(&HEXLOWER.decode(release.proof.as_bytes())?)?;
        VerifyingKey::from_public_key_pem(&self.key)?.verify_strict(message.as_bytes(), &proof)?;
        Ok(v)
    }

    fn read(&self, slot: &str) -> Result<Option<Release>, Error> {
        match read_regular_file(&self.directory.join(slot), MAX_RELEASE) {
            Ok(data) if slot == "previous.json" && data == b"null" => Ok(None),
            Ok(data) => Ok(Some(self.verify_release(&data)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn image(&self, release: &Release) -> PathBuf {
        self.directory.join(format!(
            "{}{}",
            release.sha256,
            std::env::consts::EXE_SUFFIX
        ))
    }

    fn check_digest(&self, release: &Release, image: &[u8]) -> Result<(), Error> {
        if image.is_empty()
            || image.len() > self.limit()
            || HEXLOWER.encode(&Sha256::digest(image)) != release.sha256
        {
            return Err("package digest mismatch".into());
        }
        Ok(())
    }

    fn verify_image(
        &self,
        release: &Release,
        image: Vec<u8>,
    ) -> Result<Option<VerifiedModule>, Error> {
        self.check_digest(release, &image)?;
        match &self.drivers {
            Some(drivers) => {
                let signature = HEXLOWER.decode(
                    release
                        .worker_signature
                        .as_ref()
                        .ok_or("missing signature")?
                        .as_bytes(),
                )?;
                Ok(Some(
                    VerifiedModule::verify(&self.id, &self.key, image, &signature)?
                        .with_configured_drivers(drivers.clone())?,
                ))
            }
            None => Ok(None),
        }
    }

    fn selected(&self) -> Result<Option<Release>, Error> {
        match self.read("installed.json")? {
            Some(release) if version(&release.version)? > self.base => Ok(Some(release)),
            _ => Ok(None),
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(crate) fn installed_worker(&self) -> Result<Option<VerifiedModule>, Error> {
        let Some(release) = self.selected()? else {
            return Ok(None);
        };
        self.verify_image(
            &release,
            read_regular_file(&self.image(&release), self.limit())?,
        )
    }

    /// Only the explicitly pinned distribution bundle can start outside a sandbox.
    pub fn installed_bundle(&self) -> Result<Option<PathBuf>, Error> {
        if self.drivers.is_some() {
            return Err("expected a host bundle".into());
        }
        let Some(release) = self.selected()? else {
            return Ok(None);
        };
        let path = self.image(&release);
        self.verify_image(&release, read_regular_file(&path, self.limit())?)?;
        Ok(Some(path.canonicalize()?))
    }

    pub fn verified_version(&self) -> Result<String, Error> {
        let Some(release) = self.selected()? else {
            return Ok(self.base.to_string());
        };
        self.verify_image(
            &release,
            read_regular_file(&self.image(&release), self.limit())?,
        )?;
        Ok(release.version)
    }

    pub fn newer(&self, release: &Release) -> Result<bool, Error> {
        let installed = match self.selected()? {
            Some(current) => version(&current.version)?,
            None => self.base.clone(),
        };
        Ok(self.authenticate(release)? > installed)
    }

    pub fn downloaded(&self) -> Result<Option<Release>, Error> {
        let Some(release) = self.read("downloaded.json")? else {
            return Ok(None);
        };
        if !self.newer(&release)? {
            return Ok(None);
        }
        self.verify_image(
            &release,
            read_regular_file(&self.image(&release), self.limit())?,
        )?;
        Ok(Some(release))
    }

    fn lock(&self) -> Result<File, Error> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&self.directory)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.directory.join("update.lock"))?;
        lock.try_lock()?;
        Ok(lock)
    }

    /// A crash before the final rename leaves the previous selection intact.
    /// Re-read the file before publishing the pointer, even for a cached download.
    pub fn stage(&self, release: &Release, image: Vec<u8>) -> Result<(), Error> {
        let _lock = self.lock()?;
        if !self.newer(release)? {
            return Err("release is not newer".into());
        }
        self.check_digest(release, &image)?;
        let path = self.image(release);
        if !read_regular_file(&path, self.limit()).is_ok_and(|bytes| bytes == image) {
            atomic_write(&path, &image, self.drivers.is_none())?;
        }
        drop(image);
        self.verify_image(release, read_regular_file(&path, self.limit())?)?;
        let old = self.read("downloaded.json").ok().flatten();
        atomic_write(
            &self.directory.join("downloaded.json"),
            &serde_json::to_vec(release)?,
            false,
        )?;
        self.retire(old, release);
        Ok(())
    }

    // A reviewed selection keeps its previous signed pointer (or null for
    // the configured original). Never silently fall back to a legacy artifact.
    pub(crate) fn has_reviewed_selection(&self) -> Result<bool, Error> {
        Ok(self.directory.join("previous.json").try_exists()?)
    }

    /// Register a verified staged request for operator review, without selecting it.
    pub fn review_download(&self, release: &Release, db: &Database) -> Result<(), Error> {
        if self.drivers.is_some() {
            let _lock = self.lock()?;
            self.check_selection(release, Some(db), false)?;
        }
        Ok(())
    }

    fn configured_original(&self) -> Result<Option<VerifiedModule>, Error> {
        let Some((image, signature)) = &self.original_worker else {
            return Ok(None);
        };
        if !image.try_exists()? {
            return Ok(None);
        }
        Ok(Some(VerifiedModule::verify(
            &self.id,
            &self.key,
            VerifiedModule::read_artifact(image)?,
            &read_regular_file(signature, Signature::BYTE_SIZE)?,
        )?))
    }

    // The pointer, digest and signature are all rechecked under the deployment
    // lock. Never authorize a release based on an earlier download or review.
    fn check_selection(
        &self,
        release: &Release,
        db: Option<&Database>,
        install: bool,
    ) -> Result<bool, Error> {
        if self.read("downloaded.json")?.as_ref() != Some(release) || !self.newer(release)? {
            return Err("download changed before install".into());
        }
        let Some(module) = self.verify_image(
            release,
            read_regular_file(&self.image(release), self.limit())?,
        )?
        else {
            return Ok(false); // separately authenticated host bundle
        };
        let reviewed = module.privilege_request().is_some();
        let selected = self.selected()?;
        // Only an authenticated predecessor can supply consent. A staged
        // release, a different installation or a historical grant cannot.
        let original = if !reviewed {
            // A legacy candidate may not skip the downgrade check.
            self.configured_original()?
        } else if selected.is_none() {
            self.configured_original().unwrap_or_else(|_| {
                let _ = crate::diagnostic_logger("package-updates").log_warning(
                    "Could not verify the original worker",
                    "The configured package or its signature is invalid or unreadable",
                    "The staged update needs its own approval before installation.",
                );
                None
            })
        } else {
            None
        };
        if !reviewed {
            if self.has_reviewed_selection()? {
                return Err(PermissionRequired.into());
            }
            // A configured v2 may not yet have launched or produced a DB record.
            // Update-only deployments need not have a local original.
            if original
                .as_ref()
                .is_some_and(|m| m.privilege_request().is_some())
            {
                return Err(PermissionRequired.into());
            }
        }
        match db {
            Some(db) => {
                let previous = selected
                    .as_ref()
                    .map(|r| r.sha256.as_str())
                    .or_else(|| original.as_ref().map(VerifiedModule::artifact_digest));
                crate::permissions::check_selection(db, &module, previous, install)
                    .map_err(|_| PermissionRequired)?
            }
            None if reviewed => return Err(PermissionRequired.into()),
            None => (),
        }
        Ok(reviewed)
    }

    /// Compatibility API for distribution bundles and legacy workers only.
    pub fn install(&self, release: &Release) -> Result<(), Error> {
        self.install_checked(release, None)
    }

    /// Automatic and manual installs share this gate. The selected artifact
    /// still needs a verified activation for each concrete resource scope.
    pub fn install_with_policy(&self, release: &Release, db: &Database) -> Result<(), Error> {
        self.install_checked(release, Some(db))
    }

    fn install_checked(&self, release: &Release, db: Option<&Database>) -> Result<(), Error> {
        let _lock = self.lock()?;
        let old = self.read("installed.json")?;
        let reviewed = self.check_selection(release, db, true)?;
        let retiring = if reviewed {
            let previous = self.read("previous.json")?;
            atomic_write(
                &self.directory.join("previous.json"),
                &serde_json::to_vec(&old)?,
                false,
            )?;
            previous
        } else {
            old
        };
        fs::rename(
            self.directory.join("downloaded.json"),
            self.directory.join("installed.json"),
        )?;
        self.retire(retiring, release);
        Ok(())
    }

    fn retire(&self, old: Option<Release>, current: &Release) {
        if let Some(old) = old
            && old.sha256 != current.sha256
            && let Ok(installed) = self.read("installed.json")
            && installed.is_none_or(|v| v.sha256 != old.sha256)
            && self
                .read("previous.json")
                .is_ok_and(|previous| previous.is_none_or(|v| v.sha256 != old.sha256))
            && let Err(e) = fs::remove_file(self.image(&old))
            && e.kind() != io::ErrorKind::NotFound
        {
            let _ = crate::diagnostic_logger("package-updates").log_warning(
                "Could not remove an old package",
                "The operating system did not release the file",
                "The selected release is unchanged. The old file remains on disk.",
            );
        }
    }
}

fn atomic_write(path: &Path, bytes: &[u8], executable: bool) -> io::Result<()> {
    // The caller holds the directory lock. Never open an existing temporary file.
    let temp = path.with_extension("part");
    match fs::remove_file(&temp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => (),
    }
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(if executable { 0o700 } else { 0o600 });
    }
    #[cfg(not(unix))]
    let _ = executable;
    let mut file = options.open(&temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(temp, path)
}
