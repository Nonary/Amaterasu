//! Library records are shared by the application editor and discovery adapters.
use super::{auth::token, wire::Fault};
use crate::client::SessionControls;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use vibeshine_sdk::state::{StateError, StateStore};

// Migrated catalogs can still carry v2's fixed built-in records. Preserve
// them in storage, but only expose the controls through system-apps.
fn builtin(controls: &SessionControls, app: &Value) -> bool {
    app["uuid"]
        .as_str()
        .is_some_and(|uuid| controls.reserved_uuid(uuid))
}

fn remote_record(controls: &SessionControls, app: &Value) -> bool {
    app["remote-monitor-profile"] == true || builtin(controls, app)
}

pub(super) struct Library {
    apps: crate::catalog_store::CatalogStore,
    store: Arc<dyn StateStore>,
    controls: Arc<SessionControls>,
}
#[derive(Clone, Copy)]
pub(super) enum SaveMode {
    Upsert,
    Create,
    Update,
}
impl Library {
    pub fn new(store: Arc<dyn StateStore>, database: vibeshine_module_state::Database) -> Self {
        Self {
            apps: crate::catalog_store::CatalogStore::new(database),
            store,
            controls: Default::default(),
        }
    }
    pub fn with_controls(mut self, controls: Arc<SessionControls>) -> Self {
        self.controls = controls;
        self
    }

    pub fn list(&self) -> Result<Value, Fault> {
        let hidden = crate::catalog_store::hidden_controls(self.store.as_ref(), &self.controls)?;
        let mut visible = Vec::new();
        let mut removed = Vec::new();
        for (key, button) in self.controls.launchers() {
            let entries = if hidden.contains(&button.action) {
                &mut removed
            } else {
                &mut visible
            };
            entries.push(json!({"id":key, "name":button.entry.name,"uuid":button.entry.uuid}));
        }
        let mut apps = self.apps.snapshot()?.value;
        apps.retain(|app| !builtin(&self.controls, app));
        Ok(json!({"status":true,"apps":apps,
            "system-apps":visible, "restorable-system-apps":removed}))
    }

    pub fn restore(&self, key: &str) -> Result<Value, Fault> {
        if !self.controls.launchers().any(|(name, _)| name == key) {
            return Err(Fault::NotFound);
        }
        self.store.delete(&format!(
            "{}{key}",
            crate::catalog_store::REMOVED_SYSTEM_APPS
        ))?;
        Ok(json!({"status":true}))
    }
    pub fn save(
        &self,
        mut app: Value,
        mode: SaveMode,
        expected: Option<Value>,
    ) -> Result<Value, Fault> {
        let name = app["name"].as_str().ok_or(Fault::Invalid)?.trim();
        if name.is_empty() || name.len() > 512 {
            return Err(Fault::Invalid);
        }
        if app["remote-monitor-profile"] == true
            && !app["uuid"]
                .as_str()
                .is_some_and(|id| crate::catalog_store::valid_monitor_uuid(id, &self.controls))
        {
            return Err(Fault::Invalid);
        }
        if app["uuid"].is_null() {
            app["uuid"] = json!(uuid()?)
        }
        let id = app["uuid"].as_str().ok_or(Fault::Invalid)?.to_owned();
        if !valid_id(&id)
            || self.controls.reserved_uuid(&id)
            || self
                .controls
                .by_id(crate::catalog_store::moonlight_app_id(&id))
                .is_some()
        {
            return Err(Fault::Invalid);
        }
        self.apps.update(None, |current| {
            if current.iter().any(|record| {
                (record["remote-monitor-profile"] == true || app["remote-monitor-profile"] == true)
                    && record["uuid"]
                        .as_str()
                        .is_some_and(|other| other != id && other.eq_ignore_ascii_case(&id))
            }) {
                return Err(StateError::Conflict);
            }
            let mut apps = current.clone();
            if let Some(entry) = apps.iter_mut().find(|a| a["uuid"] == id) {
                if matches!(mode, SaveMode::Create) {
                    return Err(StateError::Conflict);
                }
                if matches!(mode, SaveMode::Update) && expected.as_ref() != Some(&*entry) {
                    return Err(StateError::Conflict);
                }
                // An explicit editor save makes this record user-owned. It must
                // survive later changes to the provider's recent selection.
                if entry["steam-managed"] == "auto" && app["steam-id"].is_string() {
                    app["steam-managed"] = json!("manual");
                }
                *entry = app.clone();
            } else {
                if matches!(mode, SaveMode::Update) {
                    return Err(StateError::Conflict);
                }
                apps.push(app.clone())
            }
            Ok(apps)
        })?;
        Ok(json!({"status":true,"uuid":id}))
    }
    /// A client may send only the UUIDs it knows. Keep omitted applications
    /// (including titles added during the edit) in their original order.
    pub fn reorder(&self, body: &Value) -> Result<Value, Fault> {
        let order = &body["order"];
        let expected = body
            .get("expected")
            .map(|value| value.as_array().ok_or(Fault::Invalid))
            .transpose()?;
        let mut positions = std::collections::HashMap::new();
        for (index, value) in order.as_array().ok_or(Fault::Invalid)?.iter().enumerate() {
            let id = value
                .as_str()
                .filter(|id| valid_id(id))
                .ok_or(Fault::Invalid)?;
            positions.entry(id).or_insert(index);
        }
        self.apps.update(None, |current| {
            if expected.is_some_and(|ids| {
                ids.iter().ne(current
                    .iter()
                    .filter(|app| !builtin(&self.controls, app))
                    .map(|app| &app["uuid"]))
            }) {
                return Err(StateError::Conflict);
            }
            let mut apps = current.clone();
            apps.sort_by_key(|app| {
                app["uuid"]
                    .as_str()
                    .and_then(|id| positions.get(id))
                    .copied()
                    .unwrap_or(usize::MAX)
            });
            Ok(apps)
        })?;
        Ok(json!({"status":true}))
    }

    pub fn delete(&self, id: &str) -> Result<Value, Fault> {
        if let Some(control) = self.controls.by_uuid(id) {
            let key = self
                .controls
                .button(control)
                .and_then(|b| b.visibility.as_deref())
                .ok_or(Fault::NotFound)?;
            self.store.put(
                &format!("{}{key}", crate::catalog_store::REMOVED_SYSTEM_APPS),
                b"1",
            )?;
            return Ok(json!({"status":true,"removed":1}));
        }
        if self.controls.reserved_uuid(id) {
            return Err(Fault::NotFound);
        }
        let mut removed = false;
        self.apps.update(None, |current| {
            let apps: Vec<_> = current
                .iter()
                .filter(|a| a["uuid"] != id)
                .cloned()
                .collect();
            removed = apps.len() != current.len();
            Ok(apps)
        })?;
        if !removed {
            return Err(Fault::NotFound);
        }
        Ok(json!({"status":true,"removed":1}))
    }
    pub fn upload(&self, b: &Value) -> Result<Value, Fault> {
        let bytes = data_encoding::BASE64
            .decode(b["data"].as_str().ok_or(Fault::Invalid)?.as_bytes())
            .map_err(|_| Fault::Invalid)?;
        if !crate::artwork::valid_uploaded_png(&bytes) {
            return Err(Fault::InvalidCover);
        }
        let key = format!("library/covers/{}", token()?);
        self.store.put(&key, &bytes)?;
        Ok(json!({"status":true,"path":key}))
    }
    pub fn sync(
        &self,
        provider: &str,
        games: &[Value],
        remove_missing: bool,
        inventory_complete: bool,
        exclusions: &[Value],
        checks: &[vibeshine_sdk::state::Check],
    ) -> Result<Value, Fault> {
        let mut added = 0;
        let mut removed = 0;
        let mut updated = 0;
        self.apps.update_with_checks(None, checks, |current| {
            let (apps, add_count, remove_count, update_count) = reconcile_with_exclusions(
                &self.controls,
                current,
                provider,
                games,
                remove_missing,
                inventory_complete,
                exclusions,
            )?;
            added = add_count;
            removed = remove_count;
            updated = update_count;
            Ok(apps)
        })?;
        Ok(json!({"status":true,"added":added,"removed":removed,"updated":updated}))
    }

    pub fn purge(&self) -> Result<Value, Fault> {
        let mut removed = 0;
        self.apps.update(None, |current| {
            let apps: Vec<_> = current
                .iter()
                .filter(|a| {
                    remote_record(&self.controls, a)
                        || !["steam", "lutris"]
                            .iter()
                            .any(|provider| a[format!("{provider}-managed").as_str()] == "auto")
                })
                .cloned()
                .collect();
            removed = current.len() - apps.len();
            Ok(apps)
        })?;
        Ok(json!({"status":true,"removed":removed}))
    }
}
// A provider owns only records explicitly marked auto. User fields survive
// reconciliation; the last synced value lets us recognize later user edits.
#[cfg(test)]
fn reconcile(
    current: &[Value],
    provider: &str,
    games: &[Value],
    remove_missing: bool,
    inventory_complete: bool,
) -> Result<(Vec<Value>, usize, usize, usize), StateError> {
    reconcile_with_exclusions(
        &SessionControls::default(),
        current,
        provider,
        games,
        remove_missing,
        inventory_complete,
        &[],
    )
}

fn reconcile_with_exclusions(
    controls: &SessionControls,
    current: &[Value],
    provider: &str,
    games: &[Value],
    remove_missing: bool,
    inventory_complete: bool,
    exclusions: &[Value],
) -> Result<(Vec<Value>, usize, usize, usize), StateError> {
    use std::collections::{BTreeMap, BTreeSet};
    if !matches!(provider, "steam" | "lutris") {
        return Err(StateError::InvalidValue);
    }
    let id_key = format!("{provider}-id");
    let managed_key = format!("{provider}-managed");
    let mut selected = BTreeMap::new();
    for game in games {
        let id = game["id"].as_str().ok_or(StateError::InvalidValue)?;
        match provider {
            "steam" => {
                let number = id.parse::<u32>().map_err(|_| StateError::InvalidValue)?;
                if number == 0 || id != number.to_string() {
                    return Err(StateError::InvalidValue);
                }
            }
            _ => {
                let number = id.parse::<i64>().map_err(|_| StateError::InvalidValue)?;
                if id != number.to_string() {
                    return Err(StateError::InvalidValue);
                }
            }
        }
        let name = game["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 512)
            .ok_or(StateError::InvalidValue)?;
        if selected.insert(id, (name, game)).is_some() {
            return Err(StateError::InvalidValue);
        }
    }
    let mut excluded_ids = BTreeSet::new();
    let mut excluded_names = BTreeSet::new();
    if provider == "steam" {
        for exclusion in exclusions {
            if let Some(id) = exclusion
                .as_str()
                .or_else(|| exclusion.get("id").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
            {
                excluded_ids.insert(id);
            }
            if let Some(name) = exclusion
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                excluded_names.insert(name.to_ascii_lowercase());
            }
        }
    }
    let mut apps = current.to_vec();
    let mut removed = 0;
    apps.retain_mut(|app| {
        if remote_record(controls, app) || app[managed_key.as_str()] != "auto" {
            return true;
        }
        let Some(id) = app[id_key.as_str()].as_str().map(str::to_owned) else {
            return true;
        };
        let entry = selected.get(id.as_str());
        let excluded = provider == "steam"
            && (entry.is_some_and(|(_, game)| game["excluded"] == true)
                || excluded_ids.contains(id.as_str())
                || app["name"]
                    .as_str()
                    .is_some_and(|name| excluded_names.contains(&name.to_ascii_lowercase())));
        let missing = entry.is_none_or(|(_, game)| game["filtered"] == true);
        let mut keep = !inventory_complete || (!excluded && !(remove_missing && missing));
        if !keep && provider == "steam" && has_steam_customizations(app, &id) {
            // Older auto records predate the explicit ownership transition on
            // edit. Preserve any record whose defaults cannot be established.
            app[managed_key.as_str()] = json!("manual");
            keep = true;
        }
        if !keep {
            removed += 1;
        }
        keep
    });
    // Index once after removals; keep the first managed duplicate and leave
    // any other pre-existing entries untouched.
    let mut existing = BTreeSet::new();
    let mut managed = BTreeMap::new();
    let mut manual: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, app) in apps.iter().enumerate() {
        if remote_record(controls, app) {
            continue;
        }
        if let Some(id) = app[id_key.as_str()].as_str() {
            existing.insert(id.to_owned());
            if app[managed_key.as_str()] == "auto" {
                managed.entry(id.to_owned()).or_insert(index);
            } else if provider == "steam" {
                manual.entry(id.to_owned()).or_default().push(index);
            }
        }
    }
    let mut uuids: BTreeSet<String> = apps
        .iter()
        .filter_map(|a| a["uuid"].as_str().map(str::to_ascii_lowercase))
        .collect();
    let mut added = 0;
    let mut updated = 0;
    for (id, (name, game)) in selected {
        if game["filtered"] == true {
            continue;
        }
        if let Some(indices) = manual.get(id) {
            for &index in indices {
                let app = &mut apps[index];
                if app["image-path"]
                    .as_str()
                    .is_none_or(|path| path.is_empty() || path == "./assets/steam.png")
                {
                    app["image-path"] = json!(format!("steam:{id}"));
                    app["sync-image-path"] = json!(format!("steam:{id}"));
                    updated += 1;
                }
            }
        }
        if let Some(&index) = managed.get(id) {
            let app = &mut apps[index];
            let before = app.clone();
            let old_name = app["sync-name"].as_str();
            if old_name.is_some_and(|old| app["name"] == old) {
                app["name"] = json!(name);
            }
            app["sync-name"] = json!(name);
            sync_cover(app, provider, id);
            if provider == "steam"
                && app["cmd"] == format!("steam steam://rungameid/{id}")
                && let Some(command) = vibeshine_steam_library::launch_command(id)
            {
                app["cmd"] = json!(command);
            }
            if *app != before {
                updated += 1;
            }
            continue;
        }
        // A manually linked entry wins over creating another copy.
        if existing.contains(id) {
            continue;
        }
        let uuid = match provider {
            "steam" => {
                let number = id.parse::<u32>().map_err(|_| StateError::InvalidValue)?;
                format!("53544541-4d00-5000-8000-{number:012x}")
            }
            _ => uuid().map_err(|_| StateError::Unavailable)?,
        };
        // A legacy record with this reserved identity may contain user data.
        // Preserve it as-is and do not create another entry with the same UUID.
        if !uuids.insert(uuid.to_ascii_lowercase()) {
            continue;
        }
        let command = match provider {
            "steam" => {
                vibeshine_steam_library::launch_command(id).ok_or(StateError::Unavailable)?
            }
            _ => format!("lutris lutris:rungameid/{id}"),
        };
        let mut app = json!({"uuid":uuid, "name":name, id_key.as_str():id,
            managed_key.as_str():"auto", "cmd":command, "sync-provider":provider,
            "sync-name":name, "prep-cmd":[], "detached":[]});
        sync_cover(&mut app, provider, id);
        apps.push(app);
        existing.insert(id.to_owned());
        added += 1;
    }
    Ok((apps, added, removed, updated))
}

fn has_steam_customizations(app: &Value, id: &str) -> bool {
    let name = app["name"].as_str();
    if name.is_none() || name != app["sync-name"].as_str() {
        return true;
    }
    let default_cover = format!("steam:{id}");
    if app["image-path"] != default_cover || app["sync-image-path"] != default_cover {
        return true;
    }
    let Some(command) = app["cmd"].as_str().filter(|s| !s.is_empty()) else {
        return true;
    };
    if command != format!("steam steam://rungameid/{id}")
        && vibeshine_steam_library::launch_command(id).as_deref() != Some(command)
    {
        return true;
    }
    if app["prep-cmd"] != json!([]) || app["detached"] != json!([]) {
        return true;
    }
    app.as_object().is_none_or(|fields| {
        fields.keys().any(|key| {
            !matches!(
                key.as_str(),
                "uuid"
                    | "name"
                    | "cmd"
                    | "image-path"
                    | "sync-image-path"
                    | "sync-name"
                    | "sync-provider"
                    | "prep-cmd"
                    | "detached"
                    | "steam-id"
                    | "steam-managed"
            )
        })
    })
}

fn sync_cover(app: &mut Value, provider: &str, id: &str) {
    if provider != "steam" {
        return;
    }
    let cover = format!("steam:{id}");
    let old = app["sync-image-path"].as_str();
    if app["image-path"]
        .as_str()
        .is_none_or(|path| path.is_empty() || Some(path) == old)
    {
        app["image-path"] = json!(cover);
        app["sync-image-path"] = json!(cover);
    }
}

fn uuid() -> Result<String, Fault> {
    let t = token()?;
    Ok(format!(
        "{}-{}-4{}-a{}-{}",
        &t[..8],
        &t[8..12],
        &t[13..16],
        &t[17..20],
        &t[20..32]
    ))
}
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

fn data_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
}
#[cfg(target_os = "linux")]
pub(crate) fn lutris_install_directory(id: i64) -> Option<PathBuf> {
    let path = data_dir()?.join("lutris/pga.db");
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let directory = db
        .query_row(
            "SELECT directory FROM games WHERE id = ?1 AND installed = 1",
            [id],
            |row| row.get::<_, String>(0),
        )
        .ok()?;
    let directory = PathBuf::from(directory);
    directory.is_absolute().then_some(directory)
}

pub fn lutris_games() -> Result<(Option<PathBuf>, Vec<Value>), Fault> {
    let Some(path) = data_dir()
        .map(|p| p.join("lutris/pga.db"))
        .filter(|p| p.is_file())
    else {
        return Ok((None, vec![]));
    };
    let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| Fault::Unavailable)?;
    let mut q = db
        .prepare("SELECT id, name, runner FROM games WHERE installed = 1")
        .map_err(|_| Fault::Unavailable)?;
    let rows=q.query_map([],|row|{
        let id=row.get::<_,i64>(0)?.to_string();let name:String=row.get(1)?;let runner:Option<String>=row.get(2)?;
        Ok(json!({"id":id,"lutris_id":id,"name":name,"runner":runner,"installed":true,"steam_backed":runner.as_deref()==Some("steam")}))
    }).map_err(|_|Fault::Unavailable)?;
    let games = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| Fault::Unavailable)?;
    Ok((Some(path), games))
}

#[cfg(test)]
mod reconciliation_tests {
    use super::*;

    fn game(id: &str, name: &str) -> Value {
        json!({"id":id,"name":name})
    }
    fn generated(id: &str, name: &str, uuid: &str) -> Value {
        let mut app = reconcile(&[], "steam", &[game(id, name)], true, true)
            .unwrap()
            .0
            .remove(0);
        app["uuid"] = json!(uuid);
        app
    }

    #[test]
    fn system_visibility_and_profile_identity_survive_refresh_and_reopen() {
        let path = std::env::temp_dir().join(format!("library-remote-{}.sqlite", token().unwrap()));
        let open = || {
            let database = vibeshine_module_state::Database::open(&path).unwrap();
            crate::catalog_store::initialize(&database).unwrap();
            let (_, store) = database
                .initialize_builtin("vibeshine-core", |_, _| Ok(()))
                .unwrap();
            use vibeshine_sdk::client::Protocol;
            Library::new(store, database).with_controls(Arc::new(
                vibeshine_remote_sessions::RemoteSessions
                    .manifest()
                    .sessions
                    .unwrap()
                    .into(),
            ))
        };
        let library = open();
        let monitor = vibeshine_remote_sessions::Control::Monitor.uuid();
        let legacy = json!({"name":"Remote Monitor", "uuid":monitor, "cmd":"unused", "lutris-managed":"auto", "lutris-id":"9"});
        library
            .apps
            .update(None, |_| Ok(vec![legacy.clone()]))
            .unwrap();
        let uuid = "53544541-4D00-5000-8000-00000000002A";
        let original = json!({
            "name":"Work", "uuid":uuid, "remote-monitor-profile":true,
            "steam-managed":"auto", "steam-id":"42", "lutris-managed":"auto", "lutris-id":"7"
        });
        library
            .save(original.clone(), SaveMode::Create, None)
            .unwrap();
        assert!(matches!(
            library.save(
                json!({"uuid":uuid.to_ascii_lowercase(),"name":"Other"}),
                SaveMode::Create,
                None
            ),
            Err(Fault::Conflict)
        ));
        assert!(matches!(
            library.save(
                json!({"uuid":monitor,"name":"Reserved"}),
                SaveMode::Upsert,
                None
            ),
            Err(Fault::Invalid)
        ));
        library.delete(&monitor).unwrap();
        library
            .sync("steam", &[game("42", "Game")], true, true, &[], &[])
            .unwrap();
        library.sync("lutris", &[], true, true, &[], &[]).unwrap();
        library
            .reorder(&json!({"order":[uuid], "expected":[uuid]}))
            .unwrap();
        assert_eq!(library.purge().unwrap()["removed"], 0);
        assert!(library.apps.snapshot().unwrap().value.contains(&legacy));
        drop(library);
        let library = open();
        let list = library.list().unwrap();
        assert_eq!(list["apps"], json!([original]));
        assert_eq!(list["system-apps"][0]["id"], "input");
        assert_eq!(list["restorable-system-apps"][0]["uuid"], monitor);
        assert!(matches!(library.restore("invalid"), Err(Fault::NotFound)));
        library.restore("monitor").unwrap();
        assert_eq!(library.list().unwrap()["restorable-system-apps"], json!([]));
        drop(library);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn explicit_save_modes_protect_existing_and_deleted_apps() {
        let path = std::env::temp_dir().join(format!("library-save-{}.sqlite", token().unwrap()));
        let database = vibeshine_module_state::Database::open(&path).unwrap();
        crate::catalog_store::initialize(&database).unwrap();
        let (_, store) = database
            .initialize_builtin("vibeshine-core", |_, _| Ok(()))
            .unwrap();
        let library = Library::new(store, database);
        let original = json!({"uuid":"a","name":"Original","steam-id":"42","steam-managed":"auto"});
        library
            .save(original.clone(), SaveMode::Create, None)
            .unwrap();
        assert!(matches!(
            library.save(json!({"uuid":"a","name":"Clobber"}), SaveMode::Create, None),
            Err(Fault::Conflict)
        ));
        assert_eq!(library.list().unwrap()["apps"][0], original);
        let mut edit = original.clone();
        edit["name"] = json!("My game");
        edit["cmd"] = json!("custom launch");
        library
            .save(edit.clone(), SaveMode::Update, Some(original.clone()))
            .unwrap();
        assert!(matches!(
            library.save(original.clone(), SaveMode::Update, Some(original.clone())),
            Err(Fault::Conflict)
        ));
        let fresh = library.list().unwrap()["apps"][0].clone();
        library
            .save(
                json!({"uuid":"unrelated","name":"Other"}),
                SaveMode::Create,
                None,
            )
            .unwrap();
        let mut second = fresh.clone();
        second["name"] = json!("Second edit");
        library.save(second, SaveMode::Update, Some(fresh)).unwrap();
        assert_eq!(
            library.list().unwrap()["apps"][0]["steam-managed"],
            "manual"
        );
        library.sync("steam", &[], true, true, &[], &[]).unwrap();
        assert_eq!(library.list().unwrap()["apps"][0]["cmd"], "custom launch");
        library.delete("a").unwrap();
        assert!(matches!(
            library.save(original.clone(), SaveMode::Update, Some(original.clone())),
            Err(Fault::Conflict)
        ));
        assert_eq!(library.list().unwrap()["apps"].as_array().unwrap().len(), 1);
        library.save(original, SaveMode::Upsert, None).unwrap();
        library
            .save(
                json!({"uuid":"a","name":"Legacy upsert"}),
                SaveMode::Upsert,
                None,
            )
            .unwrap();
        assert_eq!(
            library.list().unwrap()["apps"]
                .as_array()
                .unwrap()
                .iter()
                .find(|app| app["uuid"] == "a")
                .unwrap()["name"],
            "Legacy upsert"
        );
        drop(library);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn legacy_customized_auto_records_survive_pruning() {
        let make = |id: &str| json!({"uuid":id,"name":"Game","sync-name":"Game","steam-id":id,"steam-managed":"auto","cmd":format!("steam steam://rungameid/{id}"),"image-path":format!("steam:{id}"),"sync-image-path":format!("steam:{id}"),"prep-cmd":[],"detached":[]});
        let mut cover = make("1");
        cover["image-path"] = json!("library/covers/custom");
        let mut command = make("2");
        command["cmd"] = json!("custom command");
        let mut prep = make("3");
        prep["prep-cmd"] = json!([{"do":"my prep"}]);
        let mut legacy_name = make("4");
        legacy_name.as_object_mut().unwrap().remove("sync-name");
        let plain = make("5");
        let mut disabled_default = make("6");
        disabled_default["auto-detach"] = json!(false);
        let mut cleared_command = make("7");
        cleared_command["cmd"] = json!("");
        let (apps, _, removed, _) = reconcile(
            &[
                cover,
                command,
                prep,
                legacy_name,
                plain,
                disabled_default,
                cleared_command,
            ],
            "steam",
            &[],
            true,
            true,
        )
        .unwrap();
        assert_eq!(removed, 1);
        assert_eq!(apps.len(), 6);
        assert!(apps.iter().all(|app| app["steam-managed"] == "manual"));
    }

    #[test]
    fn large_library_sync_survives_reopen() {
        let path = std::env::temp_dir().join(format!("library-large-{}.sqlite", token().unwrap()));
        let database = vibeshine_module_state::Database::open(&path).unwrap();
        crate::catalog_store::initialize(&database).unwrap();
        let (_, store) = database
            .initialize_builtin("vibeshine-core", |_, _| Ok(()))
            .unwrap();
        let library = Library::new(store, database);
        let name = "A".repeat(400);
        let games: Vec<_> = (1..=3000).map(|id| game(&id.to_string(), &name)).collect();
        library.sync("steam", &games, true, true, &[], &[]).unwrap();
        let before = library.list().unwrap();
        assert!(serde_json::to_vec(&before).unwrap().len() > 1024 * 1024);
        drop(library);
        let database = vibeshine_module_state::Database::open(&path).unwrap();
        crate::catalog_store::initialize(&database).unwrap();
        let (_, store) = database
            .initialize_builtin("vibeshine-core", |_, _| Ok(()))
            .unwrap();
        let library = Library::new(store, database);
        assert_eq!(library.list().unwrap(), before);
        drop(library);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn stable_ids_and_user_edits_survive_repeated_sync() {
        let (apps, added, _, _) =
            reconcile(&[], "steam", &[game("42", "Original")], true, true).unwrap();
        assert_eq!(added, 1);
        assert_eq!(apps[0]["uuid"], "53544541-4d00-5000-8000-00000000002a");
        assert_eq!(apps[0]["image-path"], "steam:42");
        let (updated, _, _, _) =
            reconcile(&apps, "steam", &[game("42", "Renamed")], true, true).unwrap();
        assert_eq!(updated[0]["name"], "Renamed");
        let mut edited = updated;
        edited[0]["name"] = json!("Custom");
        edited[0]["image-path"] = json!("library/covers/custom");
        edited[0]["cmd"] = json!("custom launch");
        let (after, _, _, _) =
            reconcile(&edited, "steam", &[game("42", "Another")], true, true).unwrap();
        assert_eq!(after[0]["name"], "Custom");
        assert_eq!(after[0]["image-path"], "library/covers/custom");
        assert_eq!(after[0]["cmd"], "custom launch");
        assert_eq!(after[0]["uuid"], apps[0]["uuid"]);
        let (empty, _, removed, _) = reconcile(&after, "steam", &[], true, true).unwrap();
        assert_eq!(removed, 0);
        assert_eq!(empty[0]["steam-managed"], "manual");
        assert_eq!(empty[0]["cmd"], "custom launch");
        let (readded, _, _, _) =
            reconcile(&empty, "steam", &[game("42", "Original")], true, true).unwrap();
        assert_eq!(readded[0]["uuid"], apps[0]["uuid"]);
    }

    #[test]
    fn upgrades_only_the_exact_old_generated_steam_command() {
        let original = vec![
            json!({"uuid":"old", "name":"A", "steam-id":"42", "steam-managed":"auto", "cmd":"steam steam://rungameid/42"}),
            json!({"uuid":"custom", "name":"B", "steam-id":"43", "steam-managed":"auto", "cmd":"steam steam://rungameid/43 --custom"}),
        ];
        let (apps, _, _, _) = reconcile(
            &original,
            "steam",
            &[game("42", "A"), game("43", "B")],
            false,
            true,
        )
        .unwrap();
        assert_eq!(
            apps[0]["cmd"],
            vibeshine_steam_library::launch_command("42").unwrap()
        );
        assert_eq!(apps[1]["cmd"], original[1]["cmd"]);
    }

    #[test]
    fn only_owned_entries_removed_and_incomplete_scan_preserves_missing() {
        let current = vec![
            json!({"uuid":"manual","steam-id":"1","steam-managed":"manual","sync-provider":"steam"}),
            generated("2", "Auto", "auto"),
            generated("3", "Excluded", "excluded"),
        ];
        let excluded = json!({"id":"3","name":"Excluded","excluded":true,"filtered":true});
        let (apps, _, removed, _) = reconcile(&current, "steam", &[excluded], false, true).unwrap();
        assert_eq!(removed, 1);
        assert_eq!(apps.len(), 2);
        let (apps, _, removed, _) = reconcile(&apps, "steam", &[], true, true).unwrap();
        assert_eq!(removed, 1);
        assert_eq!(apps[0]["uuid"], "manual");
    }

    #[test]
    fn invalid_or_duplicate_provider_data_cannot_change_catalog() {
        let current = vec![json!({"uuid":"keep","steam-id":"1","steam-managed":"auto"})];
        assert!(reconcile(&current, "steam", &[game("2; rm", "Bad")], true, true).is_err());
        assert!(
            reconcile(
                &current,
                "steam",
                &[game("2", "Good"), game("2", "Duplicate")],
                true,
                true
            )
            .is_err()
        );
        assert!(reconcile(&current, "steam", &[game("02", "Bad")], true, true).is_err());
        let (apps, _, _, _) =
            reconcile(&current, "steam", &[game("1", "Good")], true, true).unwrap();
        assert_eq!(apps[0]["uuid"], "keep");
    }
    #[test]
    fn updates_count_only_changed_records_and_preserves_legacy_user_data() {
        let legacy_uuid = "53544541-4d00-5000-8000-00000000002a";
        let original = vec![
            json!({"uuid":"old","steam-id":"10","steam-managed":"auto", "name":"Custom", "cmd":"custom"}),
            json!({"uuid":"duplicate","steam-id":"10","steam-managed":"auto", "name":"Second"}),
            json!({"uuid":legacy_uuid,"name":"Legacy custom","cmd":"legacy"}),
        ];
        let (apps, added, _, updated) = reconcile(
            &original,
            "steam",
            &[game("10", "Store name"), game("42", "Store legacy")],
            false,
            true,
        )
        .unwrap();
        assert_eq!((added, updated), (0, 1));
        assert_eq!(apps[0]["name"], "Custom");
        assert_eq!(apps[0]["cmd"], "custom");
        assert_eq!(apps[1], original[1]);
        assert_eq!(apps[2], original[2]);
        let (again, _, _, updated) = reconcile(
            &apps,
            "steam",
            &[game("10", "Store name"), game("42", "Store legacy")],
            false,
            true,
        )
        .unwrap();
        assert_eq!(updated, 0);
        assert_eq!(again, apps);
    }

    #[test]
    fn lutris_accepts_full_signed_database_ids() {
        let (apps, added, _, _) = reconcile(
            &[],
            "lutris",
            &[game("9223372036854775807", "Game")],
            false,
            true,
        )
        .unwrap();
        assert_eq!(added, 1);
        assert_eq!(apps[0]["lutris-id"], "9223372036854775807");
        assert_eq!(
            apps[0]["cmd"],
            "lutris lutris:rungameid/9223372036854775807"
        );
    }
    #[test]
    fn partial_snapshot_never_prunes_even_explicit_exclusions() {
        let current = vec![
            json!({"uuid":"a","steam-id":"1","steam-managed":"auto"}),
            json!({"uuid":"b","steam-id":"2","steam-managed":"auto"}),
        ];
        let excluded = json!({"id":"1","name":"Excluded","excluded":true,"filtered":true});
        let (apps, added, removed, _) = reconcile(
            &current,
            "steam",
            &[excluded, game("3", "New")],
            true,
            false,
        )
        .unwrap();
        assert_eq!((added, removed), (1, 0));
        assert_eq!(apps.len(), 3);
        assert_eq!(apps[0], current[0]);
        assert_eq!(apps[1], current[1]);
    }
    #[test]
    fn manual_steam_default_art_is_repaired_without_touching_custom_data() {
        let current = vec![
            json!({"uuid":"manual","steam-id":"42","steam-managed":"manual","name":"Custom","cmd":"custom launch","image-path":"./assets/steam.png"}),
            json!({"uuid":"other","steam-id":"42","name":"Custom cover","image-path":"library/covers/custom"}),
            json!({"uuid":"noimage","steam-id":"43","name":"No image"}),
        ];
        let games = vec![game("42", "Store"), game("43", "Another")];
        let (apps, added, removed, updated) =
            reconcile(&current, "steam", &games, true, true).unwrap();
        assert_eq!((added, removed, updated), (0, 0, 2));
        assert_eq!(apps[0]["uuid"], "manual");
        assert_eq!(apps[0]["name"], "Custom");
        assert_eq!(apps[0]["cmd"], "custom launch");
        assert_eq!(apps[0]["steam-managed"], "manual");
        assert_eq!(apps[0]["image-path"], "steam:42");
        assert_eq!(apps[1], current[1]);
        assert_eq!(apps[2]["image-path"], "steam:43");
        let (again, _, _, updated) = reconcile(&apps, "steam", &games, true, true).unwrap();
        assert_eq!(updated, 0);
        assert_eq!(again, apps);
    }

    #[test]
    fn explicit_exclusions_remove_missing_auto_only_on_complete_scan() {
        let current = vec![
            generated("1", "First", "a"),
            generated("2", "Second", "b"),
            json!({"uuid":"manual","steam-id":"1","steam-managed":"manual","name":"First"}),
        ];
        let exclusions = vec![json!("1"), json!({"name":"sEcOnD"})];
        let (partial, _, removed, _) = reconcile_with_exclusions(
            &SessionControls::default(),
            &current,
            "steam",
            &[],
            false,
            false,
            &exclusions,
        )
        .unwrap();
        assert_eq!(removed, 0);
        assert_eq!(partial, current);
        let (complete, _, removed, _) = reconcile_with_exclusions(
            &SessionControls::default(),
            &current,
            "steam",
            &[],
            false,
            true,
            &exclusions,
        )
        .unwrap();
        assert_eq!(removed, 2);
        assert_eq!(complete, vec![current[2].clone()]);
    }
}
