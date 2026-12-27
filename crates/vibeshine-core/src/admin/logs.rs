use super::{
    Console,
    wire::{Fault, Response},
};
use crate::logging::StoredLog;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::UNIX_EPOCH,
};
use vibeshine_network_reporting::Classification;

fn level_rank(level: &str) -> Option<u8> {
    match level.to_ascii_lowercase().as_str() {
        "trace" | "verbose" => Some(0),
        "debug" => Some(1),
        "info" => Some(2),
        "warn" | "warning" => Some(3),
        "error" => Some(4),
        "fatal" => Some(5),
        _ => None,
    }
}

fn audit_level(classification: Classification) -> &'static str {
    match classification {
        Classification::Informational => "verbose",
        Classification::Warning => "warn",
        Classification::Critical | Classification::SecurityPolicy => "error",
    }
}

fn audit_record(event: &vibeshine::AuditEvent) -> StoredLog {
    StoredLog {
        timestamp_ms: event
            .timestamp
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(u64::MAX as u128) as u64,
        level: audit_level(event.classification).into(),
        plugin: "network-audit".into(),
        message: event.condition.reason.summary().into(),
        reason: (event.classification != Classification::Informational)
            .then(|| event.condition.reason.as_str().to_owned()),
        outcome: Some(format!("{:?}", event.decision)),
        audit_id: Some(event.id.get()),
        operation: None,
        action: None,
    }
}

impl Console {
    pub(super) fn logs(
        &self,
        args: &BTreeMap<String, String>,
        export: bool,
    ) -> Result<Response, Fault> {
        let store = self.runtime.logs.as_ref().ok_or(Fault::Unavailable)?;
        let minimum = args
            .get("level")
            .filter(|s| !s.is_empty())
            .map(|s| level_rank(s).ok_or(Fault::Invalid))
            .transpose()?;
        let from = args
            .get("from")
            .filter(|s| !s.is_empty())
            .map(|s| s.parse::<u64>().map_err(|_| Fault::Invalid))
            .transpose()?;
        let to = args
            .get("to")
            .filter(|s| !s.is_empty())
            .map(|s| s.parse::<u64>().map_err(|_| Fault::Invalid))
            .transpose()?;
        if from.zip(to).is_some_and(|(a, b)| a > b) {
            return Err(Fault::Invalid);
        }
        let plugin = args.get("plugin").filter(|s| !s.is_empty());
        let search = args
            .get("search")
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase());
        let tail = if export {
            None
        } else {
            Some(
                args.get("tail")
                    .map(|s| s.parse::<usize>().map_err(|_| Fault::Invalid))
                    .transpose()?
                    .unwrap_or(2000)
                    .clamp(1, 2000),
            )
        };
        let audit_events = match &self.runtime.audit {
            Some(audit) => audit.snapshot().map_err(|_| Fault::Unavailable)?,
            None => Vec::new(),
        };
        let matches = |record: &StoredLog| {
            minimum.is_none_or(|min| level_rank(&record.level).is_some_and(|level| level >= min))
                && plugin.is_none_or(|name| record.plugin == *name)
                && from.is_none_or(|value| record.timestamp_ms >= value)
                && to.is_none_or(|value| record.timestamp_ms <= value)
                && search.as_ref().is_none_or(|term| {
                    record.message.to_lowercase().contains(term)
                        || record.plugin.to_lowercase().contains(term)
                        || record.audit_id.is_some_and(|id| id.to_string() == *term)
                        || record
                            .reason
                            .as_ref()
                            .is_some_and(|s| s.to_lowercase().contains(term))
                        || record
                            .outcome
                            .as_ref()
                            .is_some_and(|s| s.to_lowercase().contains(term))
                })
        };
        let audits: Vec<_> = audit_events
            .iter()
            .filter(|event| {
                minimum.unwrap_or(2) <= level_rank(audit_level(event.classification)).unwrap()
            })
            .map(audit_record)
            .collect();
        if export {
            use std::io::Write;
            let mut snapshot = Vec::new();
            store
                .visit(|record| {
                    if matches(&record) {
                        serde_json::to_writer(&mut snapshot, &record)?;
                        snapshot.write_all(b"\n")?;
                    }
                    Ok(())
                })
                .map_err(|_| Fault::Unavailable)?;
            for record in audits.iter().filter(|record| matches(record)) {
                serde_json::to_writer(&mut snapshot, record).map_err(|_| Fault::Unavailable)?;
                snapshot.write_all(b"\n").map_err(|_| Fault::Unavailable)?;
            }
            return Ok(Response::stream(
                "application/x-ndjson; charset=utf-8",
                move |out| out.write_all(&snapshot),
            ));
        }
        let mut plugins = BTreeSet::new();
        let mut records = Vec::new();
        let mut matched = 0usize;
        let limit = tail.expect("tail set for log queries");
        store
            .visit_reverse(|record| {
                plugins.insert(record.plugin.clone());
                if matches(&record) {
                    records.push(record);
                    matched += 1;
                }
                Ok(matched <= limit)
            })
            .map_err(|_| Fault::Unavailable)?;
        for record in audits {
            plugins.insert(record.plugin.clone());
            if matches(&record) {
                records.push(record);
            }
        }
        // The audit ring and persisted records are separate chronological streams.
        // Sort before applying the final tail limit so an older audit cannot evict a newer diagnostic.
        let mut ordered = records;
        ordered.sort_by_key(|record| record.timestamp_ms);
        let truncated = ordered.len() > limit;
        if truncated {
            ordered.drain(..ordered.len() - limit);
        }
        let records = ordered;
        let status = store.status().map_err(|_| Fault::Unavailable)?;
        Ok(Response::json(json!({
            "records": records,
            "plugins": plugins,
            "truncated": truncated,
            "healthy": status.is_writer.then_some(status.healthy),
            "dropped": status.dropped,
            "drop_scope": if status.is_writer { "writer" } else { "local" },
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{num::NonZeroUsize, sync::Arc};
    use vibeshine::{MemoryAuditRecorder, NetworkHost, Origin, StderrEmergencyLog};
    use vibeshine_network_reporting::{Condition, ReasonCode};

    #[test]
    fn audit_messages_keep_receipts_and_reserve_reasons_for_problems() {
        let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(2).unwrap()));
        let host = NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog));
        let target = host.manage_session(|_| panic!("advisory reports cannot end a session"));
        let reporter = target.reporter(Origin::component("fixture"));
        for reason in [
            ReasonCode::SessionEndedNormally,
            ReasonCode::PluginCleanupFailed,
        ] {
            reporter.report(Condition::new(reason).with_error("private fixture data"));
        }
        let events = audit.snapshot().unwrap();
        let records: Vec<_> = events.iter().map(audit_record).collect();
        assert_eq!(records.len(), 2);
        for (record, event) in records.iter().zip(events) {
            assert_eq!(record.audit_id, Some(event.id.get()));
            assert_eq!(record.outcome.as_deref(), Some("Continue"));
            assert!(
                !serde_json::to_string(record)
                    .unwrap()
                    .contains("private fixture data")
            );
        }
        assert_eq!(records[0].message, "Session ended normally");
        assert_eq!(records[0].level, "verbose");
        assert!(
            serde_json::to_value(&records[0])
                .unwrap()
                .get("reason")
                .is_none()
        );
        assert_eq!(
            records[1].message,
            "Plugin cleanup did not finish successfully"
        );
        assert_eq!(records[1].level, "warn");
        assert_eq!(records[1].reason.as_deref(), Some("PLUGIN_CLEANUP_FAILED"));
    }
}
