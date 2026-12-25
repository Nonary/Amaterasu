//! Amaterasu's operator commands and workers share the SDK host manager.
pub use streaming_host_plugins::*;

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
