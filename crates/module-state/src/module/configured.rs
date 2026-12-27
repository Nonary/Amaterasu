use super::{UpdateMode, VerifiedModule};
use crate::Error;
use std::path::{Path, PathBuf};
use vibeshine_sdk::drivers::DriverDependency;

/// An operator-approved executable and its pinned publisher material.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfiguredPackage {
    pub id: String,
    pinned_key: PathBuf,
    signature: PathBuf,
    executable: PathBuf,
    #[serde(default)]
    pub drivers: Vec<DriverDependency>,
    pub updates: Option<crate::updates::Source>,
}

impl ConfiguredPackage {
    pub fn update_package(
        &self,
        directory: &Path,
    ) -> Result<Option<crate::updates::Package>, Error> {
        self.updates
            .as_ref()
            .map(|source| {
                crate::updates::Package::worker(
                    &self.id,
                    directory,
                    &self.pinned_key,
                    source,
                    self.drivers.clone(),
                    (&self.executable, &self.signature),
                )
            })
            .transpose()
    }

    pub fn verify(&self, directory: &Path) -> Result<VerifiedModule, Error> {
        let mut guarded = false;
        let selected = self.update_package(directory).and_then(|package| {
            let Some(package) = package else {
                return Ok(None);
            };
            guarded = package.has_reviewed_selection().unwrap_or(true);
            package.installed_worker()
        });
        match selected {
            Ok(Some(module)) => return Ok(module.track_updates(UpdateMode::RequireExact)),
            Ok(None) => (),
            Err(_) => {
                let _ = crate::diagnostic_logger("package-updates").log_warning(
                    "Could not load a managed worker",
                    "The update configuration or installed release failed verification",
                    "The host will check the original worker against the deployment policy.",
                );
            }
        }
        let module = VerifiedModule::verify_files(
            &self.id,
            &directory.join(&self.pinned_key),
            &directory.join(&self.executable),
            &directory.join(&self.signature),
        )?;
        if guarded && module.privilege_request().is_none() {
            let _ = crate::diagnostic_logger("package-updates").log_warning(
                "A worker fallback requires permission review",
                "The original worker has no privilege declaration for this managed selection",
                "The worker is unavailable. Other approved workers can continue.",
            );
            return Err(crate::updates::PermissionRequired.into());
        }
        Ok(if self.updates.is_some() {
            module.track_updates(if guarded || selected.is_err() {
                UpdateMode::RequireExact
            } else {
                UpdateMode::ConfiguredOriginal
            })
        } else {
            module
        })
    }
}
