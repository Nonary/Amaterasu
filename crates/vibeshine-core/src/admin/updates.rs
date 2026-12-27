//! The console and the host timer share the SDK queue and the host's
//! audited HTTPS transport.
use super::{Pairing, wire::Fault};
use crate::{Error, https};
use serde::Deserialize;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use vibeshine::NetworkHost;
use vibeshine_module_state::{
    diagnostic_logger,
    queue::{self, Action, Inventory, Mode, Notices, Status},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    revision: u64,
    mode: Mode,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Command {
    action: Action,
    id: Option<String>,
}

/// A process-wide queue shared across management listener rebinds.
#[derive(Clone)]
pub struct PackageUpdates(queue::PackageUpdates);

impl PackageUpdates {
    pub fn new(
        pairing: &Pairing,
        host: NetworkHost,
        bundle: Option<&Path>,
        sessions: &[PathBuf],
        capture: Option<&Path>,
    ) -> Result<Self, Error> {
        let inventory = Inventory::distribution(bundle, env!("CARGO_PKG_VERSION"));
        #[cfg(any(target_os = "linux", windows))]
        let inventory = {
            let mut inventory = inventory;
            for path in sessions {
                inventory.add_session(path);
            }
            #[cfg(target_os = "linux")]
            if let Some(path) = capture {
                inventory.add_observers(path);
            }
            #[cfg(target_os = "linux")]
            if let Some(path) = pairing.encoder().playback_source() {
                inventory.add_encoder(path);
            }
            inventory
        };
        #[cfg(not(target_os = "linux"))]
        let _ = capture;
        #[cfg(not(any(target_os = "linux", windows)))]
        let _ = sessions;
        let queue = queue::PackageUpdates::with_https(
            pairing.host.records.clone(),
            inventory,
            move |request| {
                https::get(
                    &host,
                    https::Request {
                        owner: "package-updates",
                        purpose: "Fetch signed plugin releases",
                        origin: request.origin,
                        path: request.path,
                        accept: "application/octet-stream, application/json",
                        limit: request.limit,
                        timeout: Duration::from_secs(120),
                        progress: request.progress,
                    },
                    Ok,
                )
                .map_err(|error| {
                    // The broker reports only fixed diagnostics and host audit IDs.
                    let _ = diagnostic_logger("package-updates").log_warning(
                        "Package repository request failed",
                        &error.to_string(),
                        "The host did not retrieve the release file.",
                    );
                    error.into()
                })
            },
        )?;
        Ok(Self(queue.with_permissions(
            pairing.plugin_settings().database().clone(),
        )))
    }

    pub(super) fn notices(&self) -> Notices {
        self.0.notices()
    }

    pub(super) fn status(&self) -> Result<Value, Fault> {
        response(self.0.status()?)
    }

    pub(super) fn save(&self, body: Value) -> Result<Value, Fault> {
        let policy: Policy = serde_json::from_value(body).map_err(|_| Fault::Invalid)?;
        response(self.0.save(policy.revision, policy.mode)?)
    }

    pub(super) fn request(&self, body: Value) -> Result<Value, Fault> {
        let command: Command = serde_json::from_value(body).map_err(|_| Fault::Invalid)?;
        response(self.0.request(command.action, command.id.as_deref())?)
    }

    /// Called from the distribution's existing one-minute service tick.
    pub fn tick(&self) {
        self.0.tick();
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn tick_at(&self, time: u64) {
        self.0.tick_at(time);
    }
}

fn response(status: Status) -> Result<Value, Fault> {
    serde_json::to_value(status).map_err(|_| Fault::Unavailable)
}
