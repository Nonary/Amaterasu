//! Render structured provider replies only after validating references.
//! No provider can replace host identity, pairing or transport fields.
use super::{Sessions, compatibility, input, library};
use crate::{
    Pairing,
    artwork::{Cover, CoverReference},
    client::{
        Profile, access,
        routes::{Connection, SessionView},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    sync::atomic::Ordering,
};
use vibeshine_sdk::{client as sdk, logging::Logger};

pub(crate) struct Discovery {
    pub(crate) game: u32,
    pub(crate) state: String,
    pub(crate) fields: String,
}

fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(ch),
            '\u{fffe}' | '\u{ffff}' | '\0'..='\u{1f}' => (),
            _ => out.push(ch),
        }
    }
    out
}

fn fields(values: &[(String, String)]) -> Option<String> {
    let mut xml = String::new();
    if values.len() > 128 {
        return None;
    }
    for (name, value) in values {
        if !crate::client::validation::public_tag(name) {
            return None;
        }
        write!(xml, "<{name}>{}</{name}>", escape(value)).unwrap();
    }
    Some(xml)
}

impl SessionView for Sessions {
    fn visible_game(&self, cert: &[u8]) -> Option<u32> {
        self.visible_game(cert)
    }

    fn live_streams(
        &self,
        cert: &[u8],
        provider: &str,
    ) -> Option<BTreeMap<String, sdk::LiveVideo>> {
        let caller = super::certificate_id(cert);
        let mut streams = BTreeMap::new();
        // The ordinary action route selects just one connection. A device
        // may simultaneously own additional independent channels.
        for channel in self.channels() {
            let Some(session) = channel
                .lock()
                .as_ref()
                .filter(|l| l.active && l.owner == caller)
                .and_then(|l| l.extension.clone())
            else {
                continue;
            };
            if session.live() && session.owner() == Some(provider) {
                // Never report a missing video observation as a disconnect.
                streams.insert(session.handle(), *session.video.get()?);
            }
        }
        Some(streams)
    }
}

impl Sessions {
    fn current_entry(
        &self,
        profile: &Profile,
        cert: &[u8],
        viewer: Option<&str>,
    ) -> (Option<sdk::Entry>, Option<sdk::LiveSource>) {
        let slot = self.lock();
        let paused = self.paused();
        if !self.expose_game(cert, slot.as_ref(), paused.as_ref()) {
            return (None, None);
        }
        let entry =
            |app: Option<&library::App>| app.map_or_else(|| profile.desktop(), library::App::entry);
        if let Some(retained) = paused.as_ref() {
            return (Some(entry(retained.app.as_ref())), None);
        }
        let Some(active) = slot
            .as_ref()
            .filter(|l| l.active && !l.cancelled.load(Ordering::Acquire))
        else {
            return (self.input_entry(), None);
        };
        let live = viewer.and_then(|id| {
            let owner = active.extension.as_ref().filter(|s| s.live())?;
            let format = owner.video.get()?.format;
            let source = std::sync::Arc::downgrade(&active.game.lifetime);
            let viewers = self
                .additional()
                .iter()
                .filter(|channel| {
                    channel
                        .lock()
                        .as_ref()
                        .and_then(|l| l.extension.as_ref())
                        .is_some_and(|s| {
                            s.client.profile.view_only()
                                && s.live()
                                && s.source.as_ref().is_some_and(|v| v.ptr_eq(&source))
                        })
                })
                .count() as u32;
            Some(sdk::LiveSource {
                format,
                owned: owner.client.id == id,
                viewers,
            })
        });
        (Some(entry(active.app.as_ref())), live)
    }
}

pub(crate) fn advertisements(pairing: &Pairing) -> String {
    fields(&pairing.protocol.announcements()).unwrap_or_default()
}

impl Pairing {
    pub(crate) fn advertised_grants(
        &self,
        mut grants: access::Grants,
        _paired: bool,
    ) -> access::Grants {
        if !input::direct::available() {
            grants.0 &= !(access::TOUCH | access::PEN);
        }
        let snapshot = self.config.snapshot().ok();
        #[cfg(any(windows, target_os = "macos"))]
        {
            grants.0 &= !access::disabled_desktop_inputs(snapshot.as_ref().map(|s| &s.value));
        }
        #[cfg(target_os = "macos")]
        if !vibeshine_input_devices::desktop_input_available() {
            grants.0 &= !(access::KEYBOARD | access::MOUSE);
        }
        if !snapshot
            .is_some_and(|s| s.value.option("controller") == Some(&serde_json::Value::Bool(true)))
        {
            grants.0 &= !access::CONTROLLER;
        }
        #[cfg(target_os = "macos")]
        if grants.allows(access::CONTROLLER)
            && !vibeshine_input_devices::usbip::macusbip_available()
        {
            grants.0 &= !access::CONTROLLER;
        }
        #[cfg(windows)]
        if _paired
            && grants.allows(access::CONTROLLER)
            && !self.extensions.replaces_gamepads()
            && !crate::drivers::windows::gamepad_ready()
        {
            grants.0 &= !access::CONTROLLER;
        }
        grants
    }
}

pub(crate) fn discovery_on(
    pairing: &Pairing,
    sessions: Option<&Sessions>,
    client: &crate::client::Client,
    cert: Option<&[u8]>,
    worker: Option<Option<sdk::Entry>>,
) -> Discovery {
    let paired = cert.is_some();
    let profile = &client.profile;
    let grants = pairing.advertised_grants(profile.policy.grants(), paired);
    let permitted = paired && sessions.is_some();
    let viewer = (grants.view()
        && profile
            .provider
            .as_ref()
            .is_some_and(|p| p.manifest.viewer.is_some()))
    .then_some(client.id.as_str());
    let (current, live) = if let Some(entry) = worker {
        (entry.filter(|_| paired && grants.catalog()), None)
    } else {
        sessions
            .zip(cert)
            .filter(|_| grants.catalog())
            .map(|(s, cert)| s.current_entry(profile, cert, viewer))
            .unwrap_or_default()
    };
    let facts = sdk::DiscoveryFacts {
        current,
        live,
        available: if permitted {
            pairing.protocol.available_operations(profile, grants)
        } else {
            BTreeSet::new()
        },
        attributes: if permitted {
            profile.attributes.clone()
        } else {
            Default::default()
        },
        paired,
        virtual_ready: permitted && compatibility::virtual_ready(pairing),
        shortcuts: if permitted {
            profile.commands.iter().map(|c| c.name.clone()).collect()
        } else {
            Vec::new()
        },
        context: profile.context.clone(),
    };
    let announcements = pairing.protocol.announcements();
    let public = fields(&announcements).unwrap_or_default();
    if let Some(proposal) = profile
        .provider
        .as_ref()
        .and_then(|p| p.call(sdk::DISCOVERY, &facts))
    {
        if (proposal.game == 0
            || facts
                .current
                .as_ref()
                .is_some_and(|e| e.id == proposal.game))
            && !proposal.state.is_empty()
            && proposal.state.len() <= 128
            && !proposal.fields.iter().any(|(name, _)| {
                announcements
                    .iter()
                    .any(|(tag, _)| tag.eq_ignore_ascii_case(name))
            })
            && let Some(fields) = fields(&proposal.fields)
        {
            return Discovery {
                game: proposal.game,
                state: escape(&proposal.state),
                fields: public + &fields,
            };
        }
        let _ = pairing.protocol.logger.log_warning(
            "Client discovery fields ignored",
            "The supplied metadata conflicts with the current game or reserved server fields",
            "The host publishes its standard server information",
        );
    }
    let ordinary = sdk::Discovery::ordinary(&facts);
    Discovery {
        game: ordinary.game,
        state: ordinary.state,
        fields: public,
    }
}

pub(super) fn page_xml(
    page: &sdk::Page,
    rows: Vec<sdk::Row>,
    applications: Option<(usize, &str)>,
) -> Option<String> {
    let mut seen = BTreeSet::new();
    let mut xml = String::new();
    if rows.len() > page.entries.len().max(1) {
        return None;
    }
    if applications.is_some()
        && rows
            .iter()
            .map(|r| r.id)
            .ne(page.entries.iter().map(|e| e.id))
    {
        return None;
    }
    let count = rows.len();
    for (index, row) in rows.into_iter().enumerate() {
        if let Some((at, library)) = applications
            && at == index
        {
            xml.push_str(library);
        }
        if row.title.is_empty()
            || row.title.len() > 4096
            || !seen.insert(row.id)
            || (!page.restricted && !page.entries.iter().any(|e| e.id == row.id))
        {
            return None;
        }
        let hdr = u8::from(row.hdr && page.hdr && !page.restricted);
        write!(
            xml,
            "<App><IsHdrSupported>{hdr}</IsHdrSupported><AppTitle>{}</AppTitle>{}<ID>{}</ID></App>",
            escape(&row.title),
            fields(&row.fields)?,
            row.id
        )
        .unwrap();
    }
    if let Some((at, library)) = applications
        && at >= count
    {
        xml.push_str(library);
    }
    Some(xml)
}

pub(super) fn list(
    profile: &Profile,
    entries: &[sdk::Entry],
    apps: &[library::App],
    current: Option<u32>,
    hdr: bool,
    logger: &Logger,
) -> String {
    let restricted = !profile.policy.grants().catalog();
    let mut result = String::new();
    let public = profile
        .provider
        .as_ref()
        .filter(|_| profile.active && !restricted);
    let games: std::collections::BTreeMap<_, _> = public
        .map(|p| {
            // Stored covers have public revisions even without application settings.
            let has_fields = !p.manifest.catalog_fields.is_empty();
            apps.iter()
                .filter(|app| app.monitor_overrides.is_none())
                .filter(|app| has_fields || matches!(app.cover, CoverReference::Stored(_)))
                .map(|app| (app.id, app))
                .collect()
        })
        .unwrap_or_default();
    // Keep large catalogs within the same per-call limit as signed workers.
    for offset in (0..entries.len().max(1)).step_by(24) {
        let rows = &entries[offset..entries.len().min(offset + 24)];
        let page = sdk::Page {
            details: rows
                .iter()
                .filter_map(|e| {
                    let app = games.get(&e.id).filter(|a| a.uuid == e.uuid)?;
                    Some((e.id, super::client_library::details(public?, app)))
                })
                .collect(),
            entries: rows.to_vec(),
            offset,
            total: entries.len(),
            current,
            hdr,
            restricted,
            context: profile.context.clone(),
        };
        if let Some(xml) = profile
            .provider
            .as_ref()
            .filter(|_| profile.active)
            .and_then(|p| p.call(sdk::PAGE, &page))
            .and_then(|rows| page_xml(&page, rows, None))
        {
            result.push_str(&xml);
        } else if !restricted {
            let _ = logger.log_warning(
                "Client catalog page unavailable",
                "The protocol returned no usable page for the selected applications",
                "The host lists the same permitted entries with standard titles",
            );
            for entry in &page.entries {
                write!(result,"<App><AppTitle>{}</AppTitle><ID>{}</ID><IsHdrSupported>{}</IsHdrSupported></App>",
                    escape(&entry.name),entry.id,u8::from(hdr)).unwrap();
            }
        }
    }
    result
}

pub(super) fn cover(profile: &Profile, id: u32, logger: &Logger) -> Option<Cover> {
    provider_cover(profile.provider.as_ref()?, id, logger)
}

pub(super) fn provider_cover(
    provider: &crate::client::Installed,
    id: u32,
    logger: &Logger,
) -> Option<Cover> {
    let mut bytes = Vec::new();
    while bytes.len() <= vibeshine_sdk::state::MAX_VALUE_BYTES {
        let part = provider.call(
            sdk::ARTWORK,
            &sdk::AssetRequest {
                id,
                offset: bytes.len() as u32,
            },
        )?;
        if part.len() > sdk::CHUNK {
            break;
        }
        bytes.extend_from_slice(&part);
        if part.len() < sdk::CHUNK {
            if bytes.is_empty() {
                return None;
            }
            if crate::artwork::valid_uploaded_png(&bytes) {
                return Some(Cover {
                    mime: "image/png",
                    bytes,
                });
            }
            break;
        }
    }
    let _ = logger.log_warning(
        "Client artwork unavailable",
        "The selected tile did not yield a complete PNG within the cover size limit",
        "The application remains available without a custom cover",
    );
    None
}
