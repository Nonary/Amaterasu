//! A distribution may import legacy catalog rows that represented host
//! actions. Replacing a menu must never make those rows executable.
use super::*;
use std::collections::BTreeSet;
use vibeshine_sdk::state::StateStore;

const RESERVED: &str = "library/session-identities/";

#[derive(Default, Clone)]
pub(crate) struct SessionControls {
    pub(super) active: sdk::SessionBindings,
    protected: BTreeSet<String>,
}

impl std::ops::Deref for SessionControls {
    type Target = sdk::SessionBindings;
    fn deref(&self) -> &Self::Target {
        &self.active
    }
}

#[cfg(test)]
impl From<sdk::SessionBindings> for SessionControls {
    fn from(active: sdk::SessionBindings) -> Self {
        Self {
            active,
            ..Default::default()
        }
    }
}

impl SessionControls {
    pub(crate) fn reserved_uuid(&self, id: &str) -> bool {
        self.by_uuid(id).is_some() || self.protected.contains(&id.to_ascii_lowercase())
    }

    /// A menu has no authority to take over an existing application, even
    /// through a differently cased UUID or a numeric alias.
    pub(super) fn check_catalog(
        &self,
        pairing: &Pairing,
        menu: &sdk::SessionBindings,
    ) -> Result<(), Error> {
        let store = crate::catalog_store::CatalogStore::new(pairing.host.database.clone());
        let catalog = store.snapshot()?;
        for id in catalog.value.iter().filter_map(|app| app["uuid"].as_str()) {
            if !self.protected.contains(&id.to_ascii_lowercase())
                && (menu.by_uuid(id).is_some()
                    || menu
                        .by_id(crate::catalog_store::moonlight_app_id(id))
                        .is_some())
            {
                return Err("A session menu identity conflicts with a saved application".into());
            }
        }
        Ok(())
    }
}

impl Adapter {
    pub(crate) fn from_records(records: &dyn StateStore) -> StateResult<Self> {
        let mut protected = BTreeSet::new();
        for key in records.list(RESERVED)? {
            let id = key
                .strip_prefix(RESERVED)
                .filter(|s| validation::uuid(s))
                .ok_or(StateError::InvalidValue)?;
            protected.insert(id.to_ascii_lowercase());
        }
        Ok(Self {
            buttons: Arc::new(SessionControls {
                protected,
                ..Default::default()
            }),
            ..Default::default()
        })
    }
}

impl Pairing {
    /// Trusted catalog migration only. A provider manifest cannot reserve
    /// arbitrary saved games. A marker persists even in a later distribution
    /// that ships without the original menu. No stored application is edited.
    pub fn protect_legacy_session_records(mut self, identities: &[String]) -> Result<Self, Error> {
        let controls = Arc::make_mut(&mut self.protocol.buttons);
        let mut changes = Vec::new();
        for id in identities {
            if !validation::uuid(id) || id == "00000000-0000-0000-0000-000000000000" {
                return Err("Invalid legacy session identity".into());
            }
            let id = id.to_ascii_lowercase();
            if controls.protected.insert(id.clone()) {
                changes.push(Change::Put {
                    key: format!("{RESERVED}{id}"),
                    value: b"1".to_vec(),
                });
            }
        }
        if !changes.is_empty() {
            self.host.records.apply(&[], &changes)?;
        }
        Ok(self)
    }
}
