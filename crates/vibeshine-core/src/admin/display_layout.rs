//! Persist desired display placement independently from a provider's active topology.
use super::{
    Console,
    wire::{Fault, Request},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use vibeshine_sdk::state::config::ConfigRecord;

impl Console {
    pub(super) fn display_layout(&self, req: &Request) -> Result<Value, Fault> {
        let record = ConfigRecord::<BTreeMap<String, Value>>::new(
            self.pairing.host.records.clone(),
            "display/placements-v1",
        )?;
        let clients = self.clients()?;
        let known: BTreeSet<_> = clients.iter().filter_map(|c| c["uuid"].as_str()).collect();
        #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
        let usage = if let Some(service) = self.pairing.desktop_service() {
            Some(service.display_usage(&self.pairing.config.snapshot()?.value))
        } else {
            None
        };
        let mut snapshot = record.snapshot()?;
        if req.method == "PUT" {
            let b = req.json()?;
            if b["version"] != 1 {
                return Err(Fault::Invalid);
            }
            let placements: BTreeMap<String, Value> =
                serde_json::from_value(b["placements"].clone()).map_err(|_| Fault::Invalid)?;
            validate(&placements, &known)?;
            let revision = b["revision"].as_u64().unwrap_or(snapshot.revision);
            snapshot = record.update(Some(revision), |_| Ok(placements))?;
        }
        snapshot.value.retain(|id, _| known.contains(id.as_str()));
        let response = json!({
            "layout":{"version":1,"revision":snapshot.revision,"placements":snapshot.value},
            "clients":clients,"nodes":[],"runtime":{},"warnings":[]
        });
        #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
        if let Some(usage) = usage {
            let mut response = response;
            response["capacity"] = json!({"max":usage.max,"used":usage.used});
            for (id, screens) in usage.clients {
                if known.contains(id.as_str()) {
                    response["runtime"][id] = json!({
                        "lifecycle": screens.lifecycle(),
                        "ready": screens.lifecycle() == "ready",
                        "retryable": false,
                        "starting": screens.starting,
                        "streaming": screens.streaming,
                        "retained": screens.retained,
                        "stopping": screens.stopping
                    });
                }
            }
            return Ok(response);
        }
        Ok(response)
    }
}

fn validate(placements: &BTreeMap<String, Value>, clients: &BTreeSet<&str>) -> Result<(), Fault> {
    let mut primary = 0;
    for (id, p) in placements {
        if !clients.contains(id.as_str()) || !p.is_object() || !p["primary"].is_boolean() {
            return Err(Fault::Invalid);
        }
        if p["preserve"] == true {
            continue;
        }
        primary += usize::from(p["primary"] == true);
        if primary > 1 {
            return Err(Fault::Invalid);
        }
        if p["automatic_fallback"] == true {
            continue;
        }
        let anchor = p["anchor_id"].as_str().ok_or(Fault::Invalid)?;
        if anchor.is_empty()
            || anchor.len() > 256
            || anchor == id
            || !matches!(p["anchor_kind"].as_str(), Some("client" | "physical"))
            || (p["anchor_kind"] == "client" && !clients.contains(anchor))
            || !matches!(
                p["edge"].as_str(),
                Some("left" | "right" | "above" | "below")
            )
            || !matches!(p["alignment"].as_str(), Some("start" | "center" | "end"))
            || !p["gap_px"].as_u64().is_some_and(|v| v <= 100000)
        {
            return Err(Fault::Invalid);
        }
        let mut seen = BTreeSet::new();
        let mut next = Some(id.as_str());
        while let Some(key) = next {
            if !seen.insert(key) {
                return Err(Fault::Invalid);
            }
            next = placements
                .get(key)
                .filter(|q| {
                    q["preserve"] != true
                        && q["automatic_fallback"] != true
                        && q["anchor_kind"] == "client"
                })
                .and_then(|q| q["anchor_id"].as_str());
        }
    }
    Ok(())
}
