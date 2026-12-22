//! Core-owned catalog. SQLite transactions publish an ordered set of entries
//! atomically with bounded state checks. A legacy record is retained as a
//! sentinel so an older writer cannot silently overwrite migrated data.
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::Value;
use vibeshine_module_state::Database;
use vibeshine_sdk::client::{SessionAction, SessionBindings};
use vibeshine_sdk::state::{
    Check, StateError, StateResult, config::ConfigSnapshot, validate_batch,
};

const LEGACY: &str = "library/apps-v1";
const OWNER: &str = "builtin:vibeshine-core";
pub(crate) const REMOVED_SYSTEM_APPS: &str = "library/removed-system-apps/";

/// Operator visibility is separate from editable application records. A
/// library sync, sort or bulk deletion must never recreate a hidden control.
pub(crate) fn hidden_controls(
    store: &dyn vibeshine_sdk::state::StateStore,
    bindings: &SessionBindings,
) -> StateResult<Vec<SessionAction>> {
    if bindings.buttons.is_empty() {
        return Ok(Vec::new());
    }
    let removed = store.list(REMOVED_SYSTEM_APPS)?;
    Ok(bindings
        .launchers()
        .filter_map(|(key, button)| {
            removed
                .contains(&format!("{REMOVED_SYSTEM_APPS}{key}"))
                .then_some(button.action)
        })
        .collect())
}

pub(crate) fn initialize(db: &Database) -> Result<(), crate::Error> {
    db.initialize_builtin("vibeshine-core", |tx, _| {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS core_library_meta (
                id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL, legacy BLOB
            );
            CREATE TABLE IF NOT EXISTS core_library_entries (
                position INTEGER PRIMARY KEY, uuid TEXT, moonlight_id INTEGER, value BLOB NOT NULL
            );
            CREATE INDEX IF NOT EXISTS core_library_uuid
                ON core_library_entries(uuid, position);
            CREATE INDEX IF NOT EXISTS core_library_moonlight_id
                ON core_library_entries(moonlight_id, position);",
        )?;
        Ok(())
    })?;
    Ok(())
}

pub(crate) fn moonlight_app_id(uuid: &str) -> u32 {
    let hash = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, uuid.as_bytes());
    u32::from_be_bytes(hash.as_ref()[..4].try_into().unwrap()) & 0x7fff_ffff
}

pub(crate) fn valid_monitor_uuid(uuid: &str, bindings: &crate::client::SessionControls) -> bool {
    bindings.button(SessionAction::Monitor).is_some()
        && crate::client::validation::uuid(uuid)
        && uuid != "00000000-0000-0000-0000-000000000000"
        && !bindings.reserved_uuid(uuid)
        && moonlight_app_id(uuid) > 1
        && bindings.by_id(moonlight_app_id(uuid)).is_none()
}

pub(crate) struct CatalogStore {
    database: Database,
}
struct RawSnapshot {
    revision: u64,
    legacy: Option<Vec<u8>>,
    rows: Option<Vec<Vec<u8>>>,
}

fn translate(error: crate::Error) -> StateError {
    error
        .downcast_ref::<StateError>()
        .copied()
        .unwrap_or(StateError::Unavailable)
}
fn metadata(tx: &Transaction<'_>) -> StateResult<(Option<u64>, Option<Vec<u8>>)> {
    // Compare the retained sentinel inside SQLite. Indexed lookups should not
    // copy the potentially large legacy record after migration.
    let meta: Option<(i64, bool)> = tx
        .query_row(
            "SELECT revision, legacy IS (
                SELECT value FROM module_records WHERE owner=?1 AND key=?2
            ) FROM core_library_meta WHERE id=1",
            params![OWNER, LEGACY],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|_| StateError::Unavailable)?;
    match meta {
        Some((revision, true)) if revision >= 0 => Ok((Some(revision as u64), None)),
        Some(_) => Err(StateError::InvalidValue),
        None => {
            let legacy = tx
                .query_row(
                    "SELECT value FROM module_records WHERE owner=?1 AND key=?2",
                    params![OWNER, LEGACY],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|_| StateError::Unavailable)?;
            Ok((None, legacy))
        }
    }
}

fn decode_legacy(legacy: Option<&[u8]>) -> StateResult<ConfigSnapshot<Vec<Value>>> {
    let (revision, value) = match legacy {
        Some(bytes) => serde_json::from_slice(bytes).map_err(|_| StateError::InvalidValue)?,
        None => (0, Vec::new()),
    };
    Ok(ConfigSnapshot { revision, value })
}
impl CatalogStore {
    pub(crate) fn new(database: Database) -> Self {
        Self { database }
    }
    fn raw_snapshot(&self) -> StateResult<RawSnapshot> {
        self.database
            .read_builtin(|tx| {
                let (revision, legacy) = metadata(tx)?;
                let rows = if revision.is_some() {
                    let mut statement =
                        tx.prepare("SELECT value FROM core_library_entries ORDER BY position")?;
                    Some(
                        statement
                            .query_map([], |r| r.get(0))?
                            .collect::<Result<Vec<Vec<u8>>, _>>()?,
                    )
                } else {
                    None
                };
                Ok(RawSnapshot {
                    revision: revision.unwrap_or(0),
                    legacy,
                    rows,
                })
            })
            .map_err(translate)
    }
    pub(crate) fn snapshot(&self) -> StateResult<ConfigSnapshot<Vec<Value>>> {
        let raw = self.raw_snapshot()?;
        match raw.rows {
            Some(rows) => Ok(ConfigSnapshot {
                revision: raw.revision,
                value: rows
                    .into_iter()
                    .map(|r| serde_json::from_slice(&r).map_err(|_| StateError::InvalidValue))
                    .collect::<StateResult<_>>()?,
            }),
            None => decode_legacy(raw.legacy.as_deref()),
        }
    }
    /// Find a cover owner without deserializing the entire migrated catalog.
    pub(crate) fn find_uuid(&self, uuid: &str) -> StateResult<Option<Value>> {
        let (migrated, legacy, row) = self
            .database
            .read_builtin(|tx| {
                let (revision, legacy) = metadata(tx)?;
                let row: Option<Vec<u8>> = if revision.is_some() {
                    tx.query_row(
                        "SELECT value FROM core_library_entries
                         WHERE uuid=?1 ORDER BY position LIMIT 1",
                        [uuid],
                        |row| row.get(0),
                    )
                    .optional()?
                } else {
                    None
                };
                Ok((revision.is_some(), legacy, row))
            })
            .map_err(translate)?;
        if migrated {
            row.map(|bytes| serde_json::from_slice(&bytes).map_err(|_| StateError::InvalidValue))
                .transpose()
        } else {
            Ok(decode_legacy(legacy.as_deref())?
                .value
                .into_iter()
                .find(|v| v["uuid"] == uuid))
        }
    }
    pub(crate) fn for_moonlight_id(&self, id: u32) -> StateResult<Vec<Value>> {
        let (migrated, legacy, rows) = self
            .database
            .read_builtin(|tx| {
                let (revision, legacy) = metadata(tx)?;
                let rows = if revision.is_some() {
                    let mut statement = tx.prepare(
                        "SELECT value FROM core_library_entries
                         WHERE moonlight_id=?1 ORDER BY position",
                    )?;
                    statement
                        .query_map([id], |row| row.get(0))?
                        .collect::<Result<Vec<Vec<u8>>, _>>()?
                } else {
                    Vec::new()
                };
                Ok((revision.is_some(), legacy, rows))
            })
            .map_err(translate)?;
        if migrated {
            rows.into_iter()
                .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| StateError::InvalidValue))
                .collect()
        } else {
            Ok(decode_legacy(legacy.as_deref())?
                .value
                .into_iter()
                .filter(|v| {
                    v["uuid"]
                        .as_str()
                        .is_some_and(|uuid| moonlight_app_id(uuid) == id)
                })
                .collect())
        }
    }
    pub(crate) fn update(
        &self,
        expected_revision: Option<u64>,
        edit: impl FnMut(&Vec<Value>) -> StateResult<Vec<Value>>,
    ) -> StateResult<ConfigSnapshot<Vec<Value>>> {
        self.update_with_checks(expected_revision, &[], edit)
    }
    pub(crate) fn update_with_checks(
        &self,
        expected_revision: Option<u64>,
        checks: &[Check],
        mut edit: impl FnMut(&Vec<Value>) -> StateResult<Vec<Value>>,
    ) -> StateResult<ConfigSnapshot<Vec<Value>>> {
        validate_batch(checks, &[])?;
        // Re-run semantic checks only for a concurrent catalog commit.
        const MAX_ATTEMPTS: usize = 4;
        for attempt in 0..MAX_ATTEMPTS {
            let raw = self.raw_snapshot()?;
            let previous_legacy = raw.legacy.clone();
            let migrated = raw.rows.is_some();
            let current = match raw.rows {
                Some(rows) => ConfigSnapshot {
                    revision: raw.revision,
                    value: rows
                        .into_iter()
                        .map(|r| serde_json::from_slice(&r).map_err(|_| StateError::InvalidValue))
                        .collect::<StateResult<_>>()?,
                },
                None => decode_legacy(raw.legacy.as_deref())?,
            };
            if expected_revision.is_some_and(|revision| revision != current.revision) {
                return Err(StateError::Conflict);
            }
            let value = edit(&current.value)?;
            let changed = value != current.value;
            let encoded = if changed {
                value
                    .iter()
                    .map(|entry| serde_json::to_vec(entry).map_err(|_| StateError::InvalidValue))
                    .collect::<StateResult<Vec<_>>>()?
            } else {
                Vec::new()
            };
            let mut retryable = false;
            let result = self
                .database
                .initialize_builtin("vibeshine-core", |tx, _| {
                    let (revision, legacy) = metadata(tx)?;
                    let actual_revision = match revision {
                        Some(revision) => revision,
                        None => decode_legacy(legacy.as_deref())?.revision,
                    };
                    let same_legacy = if revision.is_some() && !migrated {
                        tx.query_row(
                            "SELECT legacy IS ?1 FROM core_library_meta WHERE id=1",
                            [previous_legacy.as_deref()],
                            |row| row.get::<_, bool>(0),
                        )?
                    } else {
                        legacy == previous_legacy
                    };
                    if !same_legacy {
                        return Err(StateError::Conflict.into());
                    }
                    for check in checks {
                        let matches: bool = tx.query_row(
                        "SELECT (SELECT value FROM module_records WHERE owner=?1 AND key=?2) IS ?3",
                        params![OWNER, check.key, check.expected],
                        |row| row.get(0),
                    )?;
                        if !matches {
                            return Err(StateError::Conflict.into());
                        }
                    }
                    if actual_revision != current.revision || revision.is_some() != migrated {
                        retryable = actual_revision != current.revision;
                        return Err(StateError::Conflict.into());
                    }
                    if !changed {
                        return Ok(ConfigSnapshot {
                            revision: current.revision,
                            value,
                        });
                    }
                    let revision = current
                        .revision
                        .checked_add(1)
                        .filter(|r| *r <= i64::MAX as u64)
                        .ok_or(StateError::LimitExceeded)?;
                    tx.execute(
                        "INSERT INTO core_library_meta(id,revision,legacy) VALUES(1,?1,?2)
                     ON CONFLICT(id) DO UPDATE SET revision=excluded.revision",
                        params![revision as i64, legacy],
                    )?;
                    tx.execute("DELETE FROM core_library_entries", [])?;
                    {
                        let mut insert = tx.prepare(
                            "INSERT INTO core_library_entries(position,uuid,moonlight_id,value)
                         VALUES(?1,?2,?3,?4)",
                        )?;
                        for (position, (entry, bytes)) in value.iter().zip(encoded).enumerate() {
                            let uuid = entry["uuid"].as_str();
                            insert.execute(params![
                                position as i64,
                                uuid,
                                uuid.map(moonlight_app_id),
                                bytes,
                            ])?;
                        }
                    }
                    Ok(ConfigSnapshot { revision, value })
                })
                .map(|(result, _)| result)
                .map_err(translate);
            if !retryable || expected_revision.is_some() || attempt + 1 == MAX_ATTEMPTS {
                return result;
            }
        }
        Err(StateError::Conflict)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Arc, Barrier};
    use vibeshine_sdk::state::{StateStore, config::ConfigRecord};

    fn fixture() -> (std::path::PathBuf, Database, Arc<dyn StateStore>) {
        let mut nonce = [0; 16];
        aws_lc_rs::rand::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "vibeshine-catalog-{}.sqlite",
            data_encoding::HEXLOWER.encode(&nonce)
        ));
        let db = Database::open(&path).unwrap();
        initialize(&db).unwrap();
        let (_, state) = db
            .initialize_builtin("vibeshine-core", |_, _| Ok(()))
            .unwrap();
        (path, db, state)
    }

    #[test]
    fn large_catalog_migrates_reopens_and_keeps_atomic_checks() {
        let (path, db, state) = fixture();
        let legacy = ConfigRecord::<Vec<Value>>::new(state.clone(), LEGACY).unwrap();
        legacy
            .update(None, |_| Ok(vec![json!({"uuid":"old","name":"Old"})]))
            .unwrap();
        let store = CatalogStore::new(db.clone());
        assert_eq!(store.snapshot().unwrap().value[0]["uuid"], "old");
        state.put("library/settings", b"old").unwrap();
        let checks = [Check {
            key: "library/settings".into(),
            expected: Some(b"old".to_vec()),
        }];
        let records: Vec<_> = (0..20_000).map(|n| json!({"uuid":format!("id-{n}"),"name":"A game with a substantial installed path", "path":"x".repeat(100)})).collect();
        assert!(
            serde_json::to_vec(&records).unwrap().len() > vibeshine_sdk::state::MAX_VALUE_BYTES
        );
        let saved = store
            .update_with_checks(Some(1), &checks, |_| Ok(records.clone()))
            .unwrap();
        assert_eq!(saved.revision, 2);
        state.put("library/settings", b"new").unwrap();
        assert_eq!(
            store
                .update_with_checks(Some(2), &checks, |_| Ok(vec![]))
                .err(),
            Some(StateError::Conflict)
        );
        assert_eq!(
            store
                .update_with_checks(Some(2), &checks, |current| Ok(current.clone()))
                .err(),
            Some(StateError::Conflict)
        );
        assert_eq!(store.find_uuid("id-77").unwrap(), Some(records[77].clone()));
        assert_eq!(
            store.for_moonlight_id(moonlight_app_id("id-77")).unwrap(),
            vec![records[77].clone()]
        );
        assert_eq!(
            store.update(Some(1), |_| Ok(vec![])).err(),
            Some(StateError::Conflict)
        );
        drop(store);
        drop(legacy);
        drop(state);
        drop(db);
        let reopened = Database::open(&path).unwrap();
        let store = CatalogStore::new(reopened);
        assert_eq!(store.snapshot().unwrap().value, records);
        drop(store);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn concurrent_readers_see_whole_commits_and_legacy_edits_are_detected() {
        let (path, db, state) = fixture();
        let store = CatalogStore::new(db.clone());
        store
            .update(None, |_| Ok(vec![json!({"generation":0}); 200]))
            .unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let reader_db = Database::open(&path).unwrap();
        let reader_barrier = barrier.clone();
        let reader = std::thread::spawn(move || {
            let reader = CatalogStore::new(reader_db);
            reader_barrier.wait();
            for _ in 0..40 {
                let values = reader.snapshot().unwrap().value;
                assert_eq!(values.len(), 200);
                assert!(values.iter().all(|v| v == &values[0]));
            }
        });
        barrier.wait();
        for generation in 1..20 {
            store
                .update(None, |_| Ok(vec![json!({"generation":generation}); 200]))
                .unwrap();
        }
        reader.join().unwrap();
        state.put(LEGACY, br#"[1,[]]"#).unwrap();
        assert_eq!(store.snapshot().err(), Some(StateError::InvalidValue));
        drop(store);
        drop(state);
        drop(db);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn concurrent_legacy_edit_with_same_revision_cannot_be_overwritten() {
        let (path, db, state) = fixture();
        state.put(LEGACY, br#"[1,[{"uuid":"first"}]]"#).unwrap();
        let store = CatalogStore::new(db.clone());
        let result = store.update(None, |_| {
            state.put(LEGACY, br#"[1,[{"uuid":"second"}]]"#)?;
            Ok(vec![json!({"uuid":"candidate"})])
        });
        assert_eq!(result.err(), Some(StateError::Conflict));
        assert_eq!(store.snapshot().unwrap().value[0]["uuid"], "second");
        drop(store);
        drop(state);
        drop(db);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn moonlight_index_preserves_collisions_before_and_after_migration() {
        let (path, db, state) = fixture();
        let a = "collision-55045";
        let b = "collision-70885";
        let id = moonlight_app_id(a);
        assert_eq!(id, moonlight_app_id(b));
        let entries = vec![json!({"uuid":a}), json!({"uuid":b})];
        state
            .put(LEGACY, &serde_json::to_vec(&(1, &entries)).unwrap())
            .unwrap();
        let store = CatalogStore::new(db.clone());
        assert_eq!(store.for_moonlight_id(id).unwrap(), entries);
        store
            .update(None, |current| {
                let mut next = current.clone();
                next.push(json!({"uuid":"another"}));
                Ok(next)
            })
            .unwrap();
        assert_eq!(store.for_moonlight_id(id).unwrap(), entries);
        drop(store);
        drop(state);
        drop(db);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn concurrent_edits_retry_other_entries_but_reject_stale_same_entry() {
        fn run_pair(
            db: &Database,
            same_entry: bool,
        ) -> Vec<StateResult<ConfigSnapshot<Vec<Value>>>> {
            let barrier = Arc::new(Barrier::new(2));
            let mut threads = Vec::new();
            for n in 0..2 {
                let db = db.clone();
                let barrier = barrier.clone();
                threads.push(std::thread::spawn(move || {
                    let store = CatalogStore::new(db);
                    let index = if same_entry { 0 } else { n };
                    let mut first_attempt = true;
                    store.update(None, |current| {
                        if current[index]["value"] != 0 {
                            return Err(StateError::Conflict);
                        }
                        if first_attempt {
                            first_attempt = false;
                            barrier.wait();
                        }
                        let mut next = current.clone();
                        next[index]["value"] = json!(n + 1);
                        Ok(next)
                    })
                }));
            }
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        }
        let (path, db, state) = fixture();
        let store = CatalogStore::new(db.clone());
        let initial = vec![json!({"value":0}), json!({"value":0})];
        store.update(None, |_| Ok(initial.clone())).unwrap();
        assert!(run_pair(&db, false).iter().all(Result::is_ok));
        let values = store.snapshot().unwrap().value;
        assert_eq!(values[0]["value"], 1);
        assert_eq!(values[1]["value"], 2);
        store.update(None, |_| Ok(initial.clone())).unwrap();
        let results = run_pair(&db, true);
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter(|r| matches!(r, Err(StateError::Conflict)))
                .count(),
            1
        );
        drop(store);
        drop(state);
        drop(db);
        std::fs::remove_file(path).unwrap();
    }
}
