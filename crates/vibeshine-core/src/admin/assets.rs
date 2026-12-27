//! One verified web release per listener, shared with the HTTPS workers.
use super::wire::Fault;
use streaming_sdk::{Endpoint, Shared, catalog as api};

pub(super) struct Assets(Shared);

impl Assets {
    pub(super) fn selected() -> streaming_sdk::Result<Option<Self>> {
        let mut console = Endpoint::open(api::DOMAIN_CONSOLE, b"{}")?;
        if !console.call_json_empty::<bool>(api::METHOD_CONSOLE_WEB_SELECTED)? {
            return Ok(None);
        }
        let assets = console.share(api::SHARE_CONSOLE_ASSETS)?;
        console.close()?;
        Ok(Some(Self(assets)))
    }

    pub(super) fn get(&self, name: &str) -> Result<Vec<u8>, Fault> {
        let mut reader =
            Endpoint::open_shared(api::DOMAIN_CONSOLE, br#"{"assets":true}"#, &[&self.0])
                .map_err(|_| Fault::Unavailable)?;
        let request = serde_json::to_vec(name).map_err(|_| Fault::Invalid)?;
        let bytes = reader
            .call(api::METHOD_CONSOLE_WEB_GET, &request)
            .map_err(|_| Fault::Unavailable)?;
        if bytes.is_empty() {
            return Err(Fault::NotFound);
        }
        Ok(bytes)
    }
}
