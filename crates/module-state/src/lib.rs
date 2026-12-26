//! Trusted host storage and admission of signed native state workers.
mod database;
#[cfg(any(target_os = "linux", windows))]
pub mod interfaces;
pub mod logging;
mod module;
pub mod permissions;
pub mod protected;
#[cfg(any(target_os = "linux", windows))]
pub mod session_config;
mod settings;
pub mod updates;
pub use database::{Database, DriverClaim};
#[cfg(any(target_os = "linux", windows))]
pub use module::{ConfiguredPackage, WorkerLaunch, WorkerOperationFailure};
pub use module::{
    MAX_MANIFEST_BYTES, VerifiedModule, package_worker, read_regular_file, signing_message,
};
pub use settings::PluginSettings;

use std::sync::OnceLock;
use vibeshine_sdk::logging::Logger;

type DiagnosticFactory = dyn Fn(&str) -> Logger + Send + Sync;
static DIAGNOSTIC_FACTORY: OnceLock<Box<DiagnosticFactory>> = OnceLock::new();

/// Install the host's process-wide sink before launching plugins.
pub fn set_diagnostic_factory(
    factory: impl Fn(&str) -> Logger + Send + Sync + 'static,
) -> Result<(), &'static str> {
    DIAGNOSTIC_FACTORY
        .set(Box::new(factory))
        .map_err(|_| "plugin diagnostic factory is already installed")
}

/// Bind a diagnostic logger to an identity selected by the host.
pub fn diagnostic_logger(owner: &str) -> Logger {
    match DIAGNOSTIC_FACTORY.get() {
        Some(factory) => factory(owner),
        None => Logger::stderr(owner),
    }
}

/// Decode a saved log threshold, accepting the conventional names and UI values.
pub fn parse_log_level(value: &serde_json::Value) -> Option<u8> {
    if let Some(level) = value.as_u64().and_then(|level| u8::try_from(level).ok()) {
        return (level <= 6).then_some(level);
    }
    let text = value.as_str()?;
    let level = match text.to_ascii_lowercase().as_str() {
        "trace" | "verbose" => 0,
        "debug" => 1,
        "info" => 2,
        "warn" | "warning" => 3,
        "error" => 4,
        "fatal" => 5,
        "off" | "none" => 6,
        _ => text.parse::<u8>().ok()?,
    };
    (level <= 6).then_some(level)
}

/// Apply the saved threshold when available, leaving the Info default on failure.
pub fn apply_saved_log_level(database: &Database, logs: &logging::LogStore) {
    let result = (|| -> Result<(), Error> {
        let (_, records) = database.initialize_builtin("vibeshine-core", |_, _| Ok(()))?;
        let Some(raw) = records.get("config/v1")? else {
            return Ok(());
        };
        let (revision, settings): (u64, serde_json::Value) = serde_json::from_slice(&raw)?;
        let level = settings
            .get("min_log_level")
            .and_then(parse_log_level)
            .unwrap_or(2);
        logs.set_minimum_level(revision, level);
        Ok(())
    })();
    let _ = result;
}

/// Directory used for logs associated with this database.
pub fn log_directory(database: &std::path::Path) -> std::path::PathBuf {
    let mut name = database.as_os_str().to_os_string();
    name.push(".logs");
    name.into()
}

pub type Error = Box<dyn std::error::Error + Send + Sync>;

#[cfg(test)]
mod logging_path_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn database_filenames_keep_distinct_log_directories() {
        assert_eq!(
            log_directory(Path::new("/tmp/a.logs")),
            Path::new("/tmp/a.logs.logs")
        );
        assert_ne!(
            log_directory(Path::new("/tmp/a.sqlite")),
            log_directory(Path::new("/tmp/a.db"))
        );
    }
}
