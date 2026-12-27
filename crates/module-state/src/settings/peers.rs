//! A single live provider's registration. The caller cannot supply a store,
//! publisher, module ID or another field in the edit payload.
use super::*;
use vibeshine_sdk::interfaces::InterfaceError;
use vibeshine_sdk::settings::peer::{Change, Reply};

pub(crate) struct PeerSettings {
    registration: Registration,
    worker: Option<Arc<WorkerSettings>>,
}

impl PluginSettings {
    pub(crate) fn peer_builtin(&self, id: &str) -> Option<PeerSettings> {
        let registration = self.builtins.lock().ok()?.get(id)?.clone();
        // Materialize the host's declaration during trusted registration.
        registration.current().ok()?;
        Some(PeerSettings {
            registration,
            worker: None,
        })
    }
}

impl PeerSettings {
    pub(crate) fn worker(worker: Arc<WorkerSettings>) -> Self {
        Self {
            registration: worker.registration.clone(),
            worker: Some(worker),
        }
    }

    fn matches(&self, stored: &Stored) -> bool {
        let Some(schema) = &stored.schema else {
            return false;
        };
        match &self.worker {
            Some(worker) => worker.schema.lock().is_ok_and(|pinned| {
                matches!(pinned.as_ref(), Some((declared, Some(policy)))
                    if declared == schema && *policy == stored.peer_edits)
            }),
            None => self
                .registration
                .builtin
                .as_deref()
                .is_some_and(|(declared, policy)| {
                    declared == schema && *policy == stored.peer_edits
                }),
        }
    }

    pub(crate) fn visible(&self, mut permits: impl FnMut(&str, PeerEdits) -> bool) -> Vec<String> {
        let Ok(current) = self.registration.record.snapshot() else {
            return vec![];
        };
        let Some(schema) = &current.value.schema else {
            return vec![];
        };
        if !self.matches(&current.value) {
            return vec![];
        }
        schema
            .fields
            .iter()
            .filter(|field| permits(&field.key, current.value.peer_edits))
            .map(|f| format!("{}{}", vibeshine_sdk::settings::peer::PREFIX, f.key))
            .collect()
    }

    pub(crate) fn edit(
        &self,
        key: &str,
        change: Change<serde_json::Value>,
        permits: impl Fn(PeerEdits) -> bool,
    ) -> Result<Reply, InterfaceError> {
        let allowed = |record: &Stored| {
            self.matches(record)
                && record
                    .schema
                    .as_ref()
                    .is_some_and(|s| s.fields.iter().any(|f| f.key == key))
                && permits(record.peer_edits)
        };
        let current = self
            .registration
            .record
            .snapshot()
            .map_err(|_| InterfaceError::Unavailable)?;
        if current.revision > MAX_SAFE_INTEGER as u64 || !allowed(&current.value) {
            return Err(InterfaceError::Denied);
        }
        let Change::Set { revision, value } = change else {
            return Ok(Reply::Revision(current.revision));
        };
        let edits = [(key.to_owned(), value)].into();
        match self
            .registration
            .save_checked(current, revision, edits, allowed)
        {
            Ok(entry) => Ok(Reply::Revision(entry.snapshot.revision)),
            Err(Error::Conflict) => Ok(Reply::Conflict),
            Err(Error::InvalidValue) => Err(InterfaceError::InvalidPayload),
            Err(Error::LimitExceeded) => Err(InterfaceError::LimitExceeded),
            Err(_) => Err(InterfaceError::Unavailable),
        }
    }
}
