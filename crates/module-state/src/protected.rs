//! Privileged backing storage. Namespaces are assigned by the host before
//! serving a request. Only this module constructs the on-disk secret store.
use crate::{Database, Error, database::Store};
use std::{path::Path, sync::Arc};
use vibeshine_sdk::state::{ProtectedStateStore, StateResult, StateStore};

pub(crate) const CORE: &str = "builtin:vibeshine-core";

struct Vault(Store);
impl ProtectedStateStore for Vault {
    fn get_secret(&self, key: &str) -> StateResult<Option<Vec<u8>>> {
        self.0.get(key)
    }
    fn compare_exchange_secret(
        &self,
        key: &str,
        expected: Option<&[u8]>,
        value: Option<&[u8]>,
    ) -> StateResult<()> {
        self.0.compare_exchange(key, expected, value)
    }
}

fn vault(path: &Path, owner: &str) -> Result<Arc<dyn ProtectedStateStore>, Error> {
    Ok(Arc::new(Vault(
        Database::open(path)?.scoped(owner.to_owned()),
    )))
}

pub fn core_store() -> Result<Arc<dyn ProtectedStateStore>, Error> {
    #[cfg(target_os = "linux")]
    {
        linux::connect(CORE)
    }
    #[cfg(windows)]
    {
        windows::open(CORE)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        Err("no administrator-protected state backend on this operating system".into())
    }
}

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(windows)]
mod windows;
