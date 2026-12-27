//! Amaterasu's operator commands and workers share the SDK host manager.
extern crate streaming_abi as _;

pub use streaming_host_plugins::*;

use std::{io, path::Path};
use streaming_sdk::{Endpoint, logs::LogStore};

/// Existing provider traits take an SDK Logger. Attribute events here and
/// deliver through the bound C sink without emitting a second trace.
pub fn diagnostic_logger(owner: &str) -> sdk::logging::Logger {
    match streaming_sdk::logs::forwarded_diagnostic_logger(owner) {
        Ok(sink) => sdk::logging::Logger::with_diagnostics(move |event| {
            sink.record(event).map_err(io::Error::other)
        })
        .with_owner(owner),
        Err(error) => {
            sdk::logging::Logger::with_diagnostics(move |_| Err(io::Error::other(error.clone())))
        }
    }
}

/// Restore the shared log policy from the host-owned configuration record.
/// Missing or unreadable preferences leave the store's current threshold unchanged.
pub fn apply_saved_log_level(database: &Path, logs: &LogStore) {
    let _ = try_apply_saved_log_level(database, logs);
}

fn try_apply_saved_log_level(database: &Path, logs: &LogStore) -> Result<(), Error> {
    use serde_json::{Value, json};
    let path = std::path::absolute(database)?;
    let config = json!({
        "channel": "builtin",
        "id": "vibeshine-core",
        "database": path.to_str().ok_or("database path is not UTF-8")?,
    });
    let mut state = Endpoint::open("state", config.to_string().as_bytes())?;
    let record: Value = state.call_json("json.get", &json!({"key":"config/v1"}))?;
    if let Some([revision, settings]) = record["value"].as_array().map(Vec::as_slice)
        && let Some(revision) = revision.as_u64()
    {
        let level = streaming_sdk::logs::parse_log_level(&settings["min_log_level"]).unwrap_or(2);
        logs.set_minimum_level(revision, level)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    #[test]
    fn provider_logger_retains_the_c_sink_and_forwards_one_audit_receipt() {
        let mut trace = Endpoint::open("diagnostics", br#"{"recorder_capacity":64}"#).unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let seen = events.clone();
        let guard = streaming_sdk::logs::set_diagnostic_factory(move |owner, event| {
            seen.lock().unwrap().push((owner.to_owned(), event.clone()));
            Ok(())
        })
        .unwrap();
        let logger = diagnostic_logger("capture");
        assert_eq!(logger.owner(), Some("capture"));
        let warning =
            sdk::logging::Warning::new("No display", "Offline", "Using a virtual display")
                .with_audit_id(37);
        logger.record_warning(warning.clone()).unwrap();
        assert_eq!(
            *events.lock().unwrap(),
            [("capture".to_string(), json!(warning))]
        );
        let trace: Value = serde_json::from_slice(&trace.call("trace.read", b"").unwrap()).unwrap();
        assert_eq!(trace["dropped"], 0);
        let entries: Vec<_> = trace["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["plugin"] == "capture" && event["kind"] == "warning")
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["audit_id"], 37);
        assert!(
            diagnostic_logger("invalid\nowner")
                .warn("rejected")
                .is_err()
        );
        guard.close().unwrap();
        assert!(logger.info("Retired").is_err());
    }

    #[test]
    fn saved_log_threshold_uses_committed_revision_and_info_fallback() {
        struct Directory(std::path::PathBuf);
        impl Drop for Directory {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "log-policy-{}",
            data_encoding::HEXLOWER.encode(&nonce)
        ));
        std::fs::create_dir(&path).unwrap();
        let dir = Directory(path);
        let database = dir.0.join("host.db");
        let logs = LogStore::for_database(&database).unwrap();
        let log = logs.logger("host").unwrap();
        let mut state = Endpoint::open(
            "state",
            json!({
                "channel":"builtin","database":database,"id":"vibeshine-core"
            })
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        apply_saved_log_level(&database, &logs);
        log.info("default").unwrap();
        logs.flush().unwrap();
        for (revision, level, message) in [
            (3, json!("warning"), "filtered"),
            (2, json!("info"), "stale"),
            (4, Value::Null, "fallback"),
        ] {
            state
                .call_json::<()>(
                    "json.put",
                    &json!({
                        "key":"config/v1","value":[revision,{"min_log_level":level}]
                    }),
                )
                .unwrap();
            apply_saved_log_level(&database, &logs);
            log.info(message).unwrap();
            logs.flush().unwrap();
            if revision == 3 {
                state
                    .call_json::<()>("put", &json!({"key":"config/v1","value":[255]}))
                    .unwrap();
                apply_saved_log_level(&database, &logs);
                log.info("unreadable").unwrap();
                logs.flush().unwrap();
            }
        }
        let records = logs.snapshot().unwrap();
        let messages: Vec<_> = records.iter().map(|r| r.message.as_str()).collect();
        assert_eq!(messages, ["default", "fallback"]);
    }
}
