//! Host-owned catalog and registration of settings for built-in and signed plugins.
use crate::{Database, VerifiedModule, database::SETTINGS_KEY, module::validate_id};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, btree_map::Entry as MapEntry},
    sync::{Arc, Mutex},
};
use vibeshine_sdk::{
    settings::{Error, MAX_SAFE_INTEGER, PeerEdits, Reader, Schema, Snapshot, Values},
    state::{
        StateError,
        config::{ConfigRecord, ConfigSnapshot},
    },
};

const MAX_BUILTIN_SETTINGS: usize = 64;
const PUBLISHER_PREFIX: &str = "publisher-";

pub(crate) fn worker_settings_id(publisher: &str, id: &str) -> String {
    format!("{PUBLISHER_PREFIX}{publisher}.{id}")
}

#[derive(Clone)]
pub struct PluginSettings {
    db: Database,
    builtins: Arc<Mutex<BTreeMap<String, Registration>>>,
}

#[derive(Default, Clone, PartialEq, Serialize, Deserialize)]
struct Stored {
    schema: Option<Schema>,
    #[serde(default, skip_serializing_if = "PeerEdits::is_default")]
    peer_edits: PeerEdits,
    values: Values,
}

#[derive(Clone)]
struct Registration {
    id: String,
    builtin: Option<Arc<(Schema, PeerEdits)>>,
    record: Arc<ConfigRecord<Stored>>,
}

#[derive(Serialize)]
pub struct CatalogEntry {
    id: String,
    #[serde(flatten)]
    schema: Schema,
    #[serde(flatten)]
    snapshot: Snapshot,
    #[serde(rename = "invalidFields", skip_serializing_if = "Vec::is_empty")]
    invalid_fields: Vec<String>,
}

impl PluginSettings {
    pub fn new(db: Database) -> Self {
        Self {
            db,
            builtins: Arc::default(),
        }
    }

    /// Shared database for trusted host services associated with this registry.
    pub fn database(&self) -> &Database {
        &self.db
    }

    /// Enable a declaration from a trusted built-in plugin. The plugin receives
    /// a reader for its own scope. A storage failure is reported on read or save.
    pub fn register_builtin(&self, id: &str, schema: Schema) -> Result<Reader, Error> {
        self.register_builtin_with_peer_edits(id, schema, PeerEdits::default())
    }

    pub fn register_builtin_with_peer_edits(
        &self,
        id: &str,
        schema: Schema,
        peer_edits: PeerEdits,
    ) -> Result<Reader, Error> {
        if validate_id(id).is_err() || id.starts_with(PUBLISHER_PREFIX) {
            return Err(Error::InvalidSchema);
        }
        schema.validate()?;
        let mut registry = self.builtins.lock().map_err(|_| Error::Unavailable)?;
        if registry.len() >= MAX_BUILTIN_SETTINGS {
            return Err(Error::LimitExceeded);
        }
        let slot = match registry.entry(id.into()) {
            MapEntry::Occupied(_) => return Err(Error::AlreadyRegistered),
            MapEntry::Vacant(slot) => slot,
        };
        let registration = Registration::new(
            &self.db,
            id.into(),
            format!("settings:builtin:{id}"),
            Some(Arc::new((schema, peer_edits))),
        )?;
        slot.insert(registration.clone());
        Ok(Reader::new(move || registration.snapshot()))
    }

    /// Publish a schema for an already verified package from a trusted loader.
    pub fn register_verified(
        &self,
        module: &VerifiedModule,
        schema: Schema,
    ) -> Result<Reader, Error> {
        self.register_verified_with_peer_edits(module, schema, PeerEdits::default())
    }

    pub fn register_verified_with_peer_edits(
        &self,
        module: &VerifiedModule,
        schema: Schema,
        edits: PeerEdits,
    ) -> Result<Reader, Error> {
        let registration = Self::for_worker(&self.db, module)?;
        registration.publish_with_peer_edits(schema, edits)?;
        Ok(Reader::new(move || registration.snapshot()))
    }

    pub(crate) fn for_worker(
        db: &Database,
        module: &VerifiedModule,
    ) -> Result<WorkerSettings, Error> {
        // No worker input selects this namespace or the administrative ID.
        let owner = format!("settings:{}", module.owner());
        let (publisher, id) = split_owner(&owner).ok_or(Error::InvalidSchema)?;
        Ok(WorkerSettings {
            registration: Registration::new(db, worker_settings_id(publisher, id), owner, None)?,
            schema: Mutex::default(),
        })
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(crate) fn grant(&self, module: &VerifiedModule) -> Result<Arc<WorkerSettings>, Error> {
        Ok(Arc::new(Self::for_worker(&self.db, module)?))
    }

    /// Read active built-ins and settings registered by admitted signed plugins.
    pub fn catalog(&self) -> Result<Vec<CatalogEntry>, Error> {
        let builtin = self
            .builtins
            .lock()
            .map_err(|_| Error::Unavailable)?
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let owners = self.db.configured_settings_owners().map_err(state_error)?;
        let external = owners.into_iter().filter_map(|owner| {
            let (publisher, id) = split_owner(&owner)?;
            Registration::new(&self.db, worker_settings_id(publisher, id), owner, None).ok()
        });
        let logger = crate::diagnostic_logger("plugin-settings");
        let mut entries = builtin
            .into_iter()
            .chain(external)
            .filter_map(|entry| {
                match entry.catalog_entry() {
                    Ok(view) => Some(view),
                    Err(Error::UnknownPlugin) => None, // Removed concurrently.
                    Err(error) => {
                        let _ = logger.log_warning(
                            &format!("Could not open settings for {}", entry.id),
                            &error.to_string(),
                            "These plugin settings are unavailable in the console.",
                        );
                        None
                    }
                }
            })
            .collect::<Vec<_>>();
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(entries)
    }

    /// Apply a revisioned subset of fields to exactly one registered plugin.
    pub fn save(&self, id: &str, revision: u64, edits: Values) -> Result<CatalogEntry, Error> {
        if revision > MAX_SAFE_INTEGER as u64 {
            return Err(Error::InvalidValue);
        }
        let registration = if let Some(external) = id.strip_prefix(PUBLISHER_PREFIX) {
            let (publisher, module) = external
                .split_once('.')
                .filter(|(publisher, id)| valid_publisher(publisher) && validate_id(id).is_ok())
                .ok_or(Error::UnknownPlugin)?;
            Registration::new(
                &self.db,
                id.into(),
                format!("settings:publisher:{publisher}:{module}"),
                None,
            )?
        } else {
            self.builtins
                .lock()
                .map_err(|_| Error::Unavailable)?
                .get(id)
                .cloned()
                .ok_or(Error::UnknownPlugin)?
        };
        registration.save(revision, edits)
    }
}

fn valid_publisher(publisher: &str) -> bool {
    publisher.len() == 64
        && publisher
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn split_owner(owner: &str) -> Option<(&str, &str)> {
    owner
        .strip_prefix("settings:publisher:")?
        .split_once(':')
        .filter(|(publisher, id)| valid_publisher(publisher) && validate_id(id).is_ok())
}

fn state_error(error: StateError) -> Error {
    match error {
        StateError::Conflict => Error::Conflict,
        StateError::LimitExceeded => Error::LimitExceeded,
        _ => Error::Unavailable,
    }
}

impl Registration {
    fn new(
        db: &Database,
        id: String,
        owner: String,
        builtin: Option<Arc<(Schema, PeerEdits)>>,
    ) -> Result<Self, Error> {
        let record =
            ConfigRecord::new(Arc::new(db.scoped(owner)), SETTINGS_KEY).map_err(state_error)?;
        Ok(Self {
            id,
            builtin,
            record: Arc::new(record),
        })
    }

    fn declare(
        &self,
        schema: &Schema,
        peer_edits: PeerEdits,
    ) -> Result<ConfigSnapshot<Stored>, Error> {
        // Independent workers can register at the same time, including from
        // separate host processes. Retry against the latest operator edits.
        for _ in 0..8 {
            let current = self.record.snapshot().map_err(state_error)?;
            if current.value.schema.as_ref() == Some(schema)
                && current.value.peer_edits == peer_edits
            {
                return Ok(current);
            }
            if current.revision >= MAX_SAFE_INTEGER as u64 {
                return Err(Error::Unavailable);
            }
            match self.record.update(Some(current.revision), |old| {
                Ok(Stored {
                    schema: Some(schema.clone()),
                    peer_edits,
                    values: old.values.clone(),
                })
            }) {
                Err(StateError::Conflict) => continue,
                result => return result.map_err(state_error),
            }
        }
        Err(Error::Conflict)
    }

    fn current(&self) -> Result<ConfigSnapshot<Stored>, Error> {
        let current = if let Some(schema) = &self.builtin {
            self.declare(&schema.0, schema.1)?
        } else {
            self.record.snapshot().map_err(state_error)?
        };
        if current.revision > MAX_SAFE_INTEGER as u64 {
            return Err(Error::Unavailable);
        }
        let schema = current.value.schema.as_ref().ok_or(Error::UnknownPlugin)?;
        // A declaration loaded from persistent storage still has to satisfy the
        // same rendering bounds as a newly registered schema.
        if self.builtin.is_none() {
            schema.validate().map_err(|_| Error::Unavailable)?;
        }
        Ok(current)
    }

    fn view(&self, current: ConfigSnapshot<Stored>) -> Result<CatalogEntry, Error> {
        let schema = current.value.schema.ok_or(Error::UnknownPlugin)?;
        let mut invalid_fields = Vec::new();
        let values = schema
            .fields
            .iter()
            .map(|field| {
                let value = match current.value.values.get(&field.key) {
                    Some(value) if field.kind.accepts_value(value) => value.clone(),
                    Some(_) => {
                        invalid_fields.push(field.key.clone());
                        field.kind.default_value()
                    }
                    None => field.kind.default_value(),
                };
                (field.key.clone(), value)
            })
            .collect();
        let snapshot = Snapshot {
            revision: current.revision,
            values,
        };
        Ok(CatalogEntry {
            id: self.id.clone(),
            schema,
            snapshot,
            invalid_fields,
        })
    }

    fn catalog_entry(&self) -> Result<CatalogEntry, Error> {
        self.view(self.current()?)
    }

    fn save(&self, revision: u64, edits: Values) -> Result<CatalogEntry, Error> {
        self.save_checked(self.current()?, revision, edits, |_| true)
    }

    fn save_checked(
        &self,
        current: ConfigSnapshot<Stored>,
        revision: u64,
        edits: Values,
        allowed: impl Fn(&Stored) -> bool,
    ) -> Result<CatalogEntry, Error> {
        if !allowed(&current.value) {
            return Err(Error::Unavailable);
        }
        if current.revision != revision {
            return Err(Error::Conflict);
        }
        let schema = current.value.schema.as_ref().ok_or(Error::UnknownPlugin)?;
        schema.validate_edits(&edits)?;
        if schema.fields.iter().any(|field| {
            !edits.contains_key(&field.key)
                && current
                    .value
                    .values
                    .get(&field.key)
                    .is_some_and(|value| !field.kind.accepts_value(value))
        }) {
            return Err(Error::InvalidValue);
        }
        if edits
            .iter()
            .all(|(key, value)| current.value.values.get(key) == Some(value))
        {
            return self.view(current);
        }
        if revision == MAX_SAFE_INTEGER as u64 {
            return Err(Error::Unavailable);
        }
        let saved = self
            .record
            .update(Some(revision), |latest| {
                if latest.schema.as_ref() != Some(schema) {
                    return Err(StateError::Conflict);
                }
                if !allowed(latest) {
                    return Err(StateError::Unavailable);
                }
                let mut stored = latest.clone();
                stored.values.extend(edits);
                Ok(stored)
            })
            .map_err(state_error)?;
        self.view(saved)
    }

    fn snapshot(&self) -> Result<Snapshot, Error> {
        let current = self.current()?;
        let schema = current.value.schema.ok_or(Error::UnknownPlugin)?;
        Ok(Snapshot {
            revision: current.revision,
            values: schema.effective_values(&current.value.values)?,
        })
    }
}

pub(crate) use vibeshine_sdk::state::worker::SettingsRegistration as WorkerRegistration;

/// Each launched worker interprets live operator values using its own declaration.
pub(crate) struct WorkerSettings {
    registration: Registration,
    // A cached schema supports private reads after restart. Only an
    // explicit declaration by this instance enables peer edits.
    schema: Mutex<Option<(Schema, Option<PeerEdits>)>>,
}

impl WorkerRegistration for WorkerSettings {
    fn publish(&self, schema: Schema) -> Result<(), Error> {
        self.publish_with_peer_edits(schema, PeerEdits::default())
    }

    fn publish_with_peer_edits(&self, schema: Schema, edits: PeerEdits) -> Result<(), Error> {
        schema.validate()?;
        let mut pinned = self.schema.lock().map_err(|_| Error::Unavailable)?;
        self.registration.declare(&schema, edits)?;
        *pinned = Some((schema, Some(edits)));
        Ok(())
    }

    fn snapshot(&self) -> Result<Snapshot, Error> {
        let mut pinned = self.schema.lock().map_err(|_| Error::Unavailable)?;
        let current = self.registration.current()?;
        // A restarted worker may read its persisted declaration before republishing.
        let declared = current.value.schema.ok_or(Error::UnknownPlugin)?;
        let values = pinned
            .as_ref()
            .map(|(schema, _)| schema)
            .unwrap_or(&declared)
            .effective_values(&current.value.values)?;
        pinned.get_or_insert((declared, None));
        Ok(Snapshot {
            revision: current.revision,
            values,
        })
    }
}

#[cfg(any(target_os = "linux", windows))]
mod peers;
#[cfg(any(target_os = "linux", windows))]
pub(crate) use peers::PeerSettings;

#[cfg(test)]
mod tests;
