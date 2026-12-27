//! Host adapter for SDK client protocols. The host retains all credentials,
//! grants, admission decisions and device lifetimes.
use crate::{Error, Pairing, identity::hash};
use data_encoding::HEXLOWER;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use vibeshine_sdk::{
    client::{self as sdk, Fields, Signal, TileAction},
    logging::Logger,
    outcome::{Completion, report_violation},
    settings::Values,
    state::{Change, Check, StateError, StateResult},
};
use zeroize::Zeroizing;

pub(crate) mod access;
pub(crate) mod actions;
#[cfg(moonlight_host)]
pub(crate) mod channels;
mod controls;
pub(crate) use controls::SessionControls;
pub(crate) mod hooks;
pub(crate) mod input;
pub(crate) mod pointer;
pub(crate) mod policy;
mod provider;
mod registry;
use registry::Role;
pub(crate) mod routes;
#[cfg(moonlight_host)]
pub(crate) mod stream;
#[cfg(all(test, moonlight_host))]
mod tests;
#[cfg(moonlight_host)]
pub(crate) mod tuning;
pub(crate) mod validation;

use access::Grants;
use policy::ClientPolicy;
pub(crate) use provider::Installed;
pub(crate) use provider::Settings;

pub(crate) struct Adapter {
    primary: Option<Arc<Installed>>,
    dialects: Vec<Arc<Installed>>,
    system: Option<Arc<Installed>>,
    pub(crate) buttons: Arc<SessionControls>,
    addons: Vec<Arc<Installed>>,
    services: Vec<routes::Resource>,
    pub(crate) hooks: hooks::Listeners,
    pub(crate) logger: Logger,
    otp: Mutex<Option<Invitation>>,
    #[cfg(moonlight_host)]
    pub(crate) actions: stream::Actions,
}

struct Invitation {
    pin: Zeroizing<String>,
    passphrase: Zeroizing<String>,
    name: Option<String>,
    expires: Instant,
}

pub(crate) struct Client {
    pub(crate) profile: Profile,
    pub(crate) name: String,
    pub(crate) id: String,
    pub(crate) fields: Fields,
    record: Option<Vec<u8>>,
    selected: Option<Arc<Installed>>,
    revision: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Participation {
    #[default]
    Ordinary,
    ViewOnly,
    Invalid,
}

pub(crate) struct Profile {
    pub(crate) participation: Participation,
    pub(crate) provider: Option<Arc<Installed>>,
    pub(crate) extension: sdk::Profile,
    pub(crate) policy: ClientPolicy,
    pub(crate) attributes: Values,
    /// Declared client operations reduced by every installed device policy.
    allowed_routes: std::collections::BTreeSet<String>,
    pub(crate) available: bool,
    pub(crate) commands: Vec<actions::ServerCommand>,
    pub(crate) state_commands: Vec<actions::StateCommand>,
}

impl std::ops::Deref for Profile {
    type Target = sdk::Profile;
    fn deref(&self) -> &Self::Target {
        &self.extension
    }
}

impl Profile {
    pub(crate) fn view_only(&self) -> bool {
        self.participation == Participation::ViewOnly
    }

    pub(crate) fn target_key(&self) -> Option<&str> {
        self.provider
            .as_ref()
            .filter(|_| self.active)?
            .manifest
            .target_key
            .as_deref()
    }
    pub(crate) fn desktop(&self) -> sdk::Entry {
        self.catalog.desktop.clone().unwrap_or_else(|| sdk::Entry {
            id: 1,
            name: "Desktop".into(),
            uuid: String::new(),
        })
    }

    pub(crate) fn tile(&self, kind: TileAction) -> Option<&sdk::Tile> {
        self.catalog.tiles.iter().find(|t| t.action == kind)
    }
}

pub(crate) fn client_id(id: &str) -> String {
    let mut bytes = hash(&[b"client-extension", id.as_bytes()]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = HEXLOWER.encode(&bytes[..16]);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

impl Client {
    pub(crate) fn uuid(&self) -> String {
        client_id(&self.id)
    }

    pub(crate) fn current(&self, pairing: &Pairing) -> StateResult<bool> {
        Ok(pairing
            .host
            .records
            .get(&format!("client-settings/{}", self.id))?
            == self.record
            && self
                .selected
                .as_ref()
                .map_or_else(|| Ok(Settings::ordinary()), |p| p.settings())
                .map(|s| s.revision)
                .unwrap_or_default()
                == self.revision)
    }
}

impl Default for Adapter {
    fn default() -> Self {
        Self {
            primary: None,
            dialects: Vec::new(),
            system: None,
            buttons: Default::default(),
            addons: Vec::new(),
            services: Vec::new(),
            hooks: Default::default(),
            logger: vibeshine_module_state::diagnostic_logger("vibeshine-core.clients"),
            otp: Mutex::default(),
            #[cfg(moonlight_host)]
            actions: Default::default(),
        }
    }
}

impl Adapter {
    pub(crate) fn settings(&self) -> Result<Settings, vibeshine_sdk::settings::Error> {
        self.primary
            .as_ref()
            .map_or_else(|| Ok(Settings::ordinary()), |p| p.settings())
    }

    pub(crate) fn validate_edits(&self, id: &str, edits: &Values) -> bool {
        self.installed()
            .find(|p| p.id == id)
            .is_none_or(|p| p.validate(edits))
    }

    pub(crate) fn stops_pairing(&self, id: &str, edits: &Values) -> bool {
        self.primary
            .as_ref()
            .filter(|p| p.id == id)
            .and_then(|p| p.manifest.bindings.pairing.as_ref())
            .and_then(|k| edits.get(k))
            == Some(&Value::Bool(false))
    }

    pub(crate) fn has_controls(&self) -> bool {
        self.installed().any(|p| {
            p.manifest.routes.iter().any(|r| {
                matches!(
                    r.source,
                    sdk::Source::Control(_)
                        | sdk::Source::Negotiated { .. }
                        | sdk::Source::Interval { .. }
                        | sdk::Source::FrameSent
                )
            })
        })
    }

    pub(crate) fn proof_field(&self) -> Option<&str> {
        Some(
            &self
                .primary
                .as_ref()?
                .manifest
                .invitation_proof
                .as_ref()?
                .field,
        )
    }

    pub(crate) fn features(&self) -> Option<&sdk::Console> {
        self.primary
            .as_ref()
            .filter(|_| self.enabled())
            .map(|p| &p.manifest.console)
    }

    pub(crate) fn console(&self) -> Value {
        let enabled = self.enabled();
        json!({"enabled":enabled,
            "provider":self.primary.as_ref().map(|p|&p.id),
            "monitor_profiles":self.buttons.button(sdk::SessionAction::Monitor).is_some(),
            "features":self.primary.as_ref().filter(|_|enabled).map(|p|&p.manifest.console),
            "invitations":enabled&&self.proof_field().is_some()&&self.settings().is_ok_and(|s|s.enable_pairing),
            "devices":self.installed().filter(|p|p.manifest.device.schema.is_some()).map(|p|json!({
                "id":p.id,"schema":p.manifest.device.schema,"keys":p.keys,"flags":p.manifest.device.flags,"rules":p.manifest.device.rules
            })).collect::<Vec<_>>(),
            "applications":self.installed().filter_map(|p| {
                let schema = p.manifest.application.as_ref()?;
                let keys: Fields = schema.fields.iter().map(|f| (f.key.clone(),p.app_key(&f.key))).collect();
                Some(json!({"id":p.id,"schema":schema,"keys":keys}))
            }).collect::<Vec<_>>(),
            "bindings": self.installed().map(|p|(&p.id,&p.manifest.bindings)).collect::<std::collections::BTreeMap<_,_>>()
        })
    }

    pub(crate) fn enabled(&self) -> bool {
        self.settings().is_ok_and(|s| s.enabled)
    }

    pub(crate) fn clear_invitation(&self) {
        self.otp.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    /// The normal console authentication and CSRF checks guard creation.
    pub(crate) fn invite(
        &self,
        passphrase: &str,
        name: Option<String>,
    ) -> Result<Zeroizing<String>, Error> {
        let mut slot = self.otp.lock().unwrap_or_else(|e| e.into_inner());
        if !self.settings().is_ok_and(|s| s.enabled && s.enable_pairing)
            || self.proof_field().is_none()
        {
            let _ = self.logger.log_warning(
                "Pairing invitation unavailable",
                "The host could not confirm permission to create invitations",
                "No pairing PIN was issued",
            );
            return Err("Invitation pairing is disabled".into());
        }
        let mut pin = Zeroizing::new(String::with_capacity(4));
        while pin.len() < 4 {
            let mut byte = [0];
            aws_lc_rs::rand::fill(&mut byte)?;
            if byte[0] < 250 {
                pin.push((b'0' + byte[0] % 10) as char);
            }
        }
        *slot = Some(Invitation {
            pin: pin.clone(),
            passphrase: Zeroizing::new(passphrase.to_owned()),
            name,
            expires: Instant::now() + Duration::from_secs(180),
        });
        Ok(pin)
    }

    pub(crate) fn redeem(
        &self,
        salt: &str,
        proof: &str,
    ) -> Option<(Zeroizing<String>, Option<String>)> {
        let proof: [u8; 32] = data_encoding::HEXLOWER_PERMISSIVE
            .decode(proof.as_bytes())
            .ok()?
            .try_into()
            .ok()?;
        if !self.enabled() {
            return None;
        }
        let mut slot = self.otp.lock().unwrap_or_else(|e| e.into_inner());
        let invitation = slot.as_ref()?;
        if Instant::now() >= invitation.expires {
            *slot = None;
            return None;
        }
        let spec = self.primary.as_ref()?.manifest.invitation_proof.as_ref()?;
        let pin = invitation.pin.as_bytes();
        let salt = salt.as_bytes();
        let secret = invitation.passphrase.as_bytes();
        let expected = match spec.transcript {
            sdk::Transcript::PinSaltPassphrase => hash(&[pin, salt, secret]),
            sdk::Transcript::SaltPinPassphrase => hash(&[salt, pin, secret]),
        };
        if !bool::from(expected.ct_eq(&proof)) {
            return None;
        }
        slot.take().map(|invite| (invite.pin, invite.name))
    }

    pub(crate) fn check<T>(
        &self,
        operation: &str,
        result: Completion<T>,
        success: bool,
    ) -> Option<T> {
        if let Err(cause) = result.decision.check_result(success) {
            report_violation(
                &self.logger,
                operation,
                cause,
                "The host discards this unconfirmed reply and keeps the existing client access policy",
            );
            None
        } else {
            Some(result.result)
        }
    }
}

impl Installed {
    fn device_handle(&self, cert: &[u8]) -> String {
        HEXLOWER.encode(&hash(&[
            b"client.action\0",
            self.owner.as_bytes(),
            b"\0",
            cert,
        ]))
    }

    fn app_key(&self, key: &str) -> String {
        format!("plugins.{}.{key}", self.id)
    }

    pub(crate) fn application_values(&self, record: Option<&Values>) -> Values {
        self.app_values(record, false)
    }

    pub(crate) fn catalog_values(&self, record: &Values) -> Values {
        self.app_values(Some(record), true)
    }

    fn app_values(&self, record: Option<&Values>, catalog: bool) -> Values {
        let Some(schema) = &self.manifest.application else {
            return Values::new();
        };
        schema
            .fields
            .iter()
            .filter(|f| !catalog || self.manifest.catalog_fields.contains(&f.key))
            .map(|f| {
                let value = record
                    .and_then(|r| r.get(&self.app_key(&f.key)))
                    .and_then(|v| {
                        if f.kind.accepts_value(v) {
                            Some(v.clone())
                        } else {
                            let _ = self.logger.log_warning(
                                "Invalid application preference",
                                "The saved value does not match the installed client schema",
                                "The provider receives the default for this application field",
                            );
                            None
                        }
                    })
                    .unwrap_or_else(|| f.kind.default_value());
                (f.key.clone(), value)
            })
            .collect()
    }

    /// Only explicitly requested public inputs are visible to this provider.
    /// Identity hints communicate their shape, never the device's raw ID.
    fn public_fields<'a>(&self, field: impl Fn(&str) -> Option<&'a str>) -> Fields {
        self.manifest
            .query
            .iter()
            .filter_map(|key| {
                let value = field(key)?;
                let public = match key.to_ascii_lowercase().as_str() {
                    "uniqueid" if !value.is_empty() => "present",
                    "uuid" if validation::uuid(value) => "00000000-0000-0000-0000-000000000000",
                    "uuid" => "",
                    _ => value,
                };
                Some((key.clone(), public.into()))
            })
            .collect()
    }

    pub(crate) fn attributes(&self, record: &Value) -> Values {
        self.manifest.device.schema.iter().flat_map(|s|&s.fields).filter_map(|field| {
            let value=match record.get(&self.keys[&field.key]) {
                None=>field.kind.default_value(),
                Some(v)=>validation::normalize(&field.kind,v).or_else(||{
                    let _=self.logger.log_warning("Invalid saved device attribute",
                        "The operator value does not match the registered field",
                        "All operations requiring this field remain unavailable until it is repaired");
                    None
                })?,
            };
            Some((field.key.clone(),value))
        }).collect()
    }
}

impl Adapter {
    pub(crate) fn enrollment(&self, first: bool, settings: &Settings) -> Values {
        let mut defaults = Values::new();
        for provider in self.installed() {
            let Some(preset) = &provider.manifest.device.enrollment else {
                continue;
            };
            let own;
            let values = if self
                .primary
                .as_ref()
                .is_some_and(|p| Arc::ptr_eq(p, provider))
            {
                settings
            } else {
                let Ok(v) = provider.settings() else { continue };
                own = v;
                &own
            };
            if values.enabled && values.values.get(&preset.when_enabled) == Some(&Value::Bool(true))
            {
                let preset = if first {
                    &preset.first
                } else {
                    &preset.subsequent
                };
                defaults.extend(
                    preset
                        .iter()
                        .map(|(k, v)| (provider.keys[k].clone(), v.clone())),
                );
            }
        }
        defaults
    }

    // Only the registered provider's operator-edited fields. A request
    // parameter or another extension cannot select a desktop identity.
    #[cfg(any(windows, test))]
    pub(crate) fn desktop_values(&self, provider: &str, record: &Value) -> Values {
        self.installed()
            .find(|p| p.id == provider)
            .map(|p| p.attributes(record))
            .unwrap_or_default()
    }

    pub(crate) fn device_keys(&self) -> impl Iterator<Item = &str> {
        self.installed()
            .flat_map(|p| p.keys.values().map(String::as_str))
    }

    pub(crate) fn validate_application(&self, app: &Value) -> bool {
        self.installed().all(|p| {
            p.manifest.application.iter().all(|schema| {
                schema.fields.iter().all(|field| {
                    app.get(p.app_key(&field.key))
                        .is_none_or(|v| field.kind.accepts_value(v))
                })
            })
        })
    }

    pub(crate) fn validate_device(&self, record: &mut Value) -> bool {
        for p in self.installed() {
            for field in p.manifest.device.schema.iter().flat_map(|s| &s.fields) {
                if let Some(value) = record.get_mut(&p.keys[&field.key]) {
                    let Some(normalized) = validation::normalize(&field.kind, value) else {
                        return false;
                    };
                    *value = normalized;
                }
            }
        }
        true
    }

    pub(crate) fn grants(&self, record: &Value) -> Grants {
        let mut access = Grants(u32::MAX);
        for p in self.installed() {
            access.0 &= Grants::from_policy(&p.manifest.device, &p.attributes(record)).0;
        }
        access
    }

    pub(crate) fn permits(&self, record: &Value, op: &str) -> bool {
        self.installed()
            .all(|p| p.manifest.device.permits(op, &p.attributes(record)))
    }

    pub(crate) fn declared(&self, op: &str) -> bool {
        self.installed().any(|p| {
            p.manifest
                .device
                .rules
                .iter()
                .any(|rule| rule.operation == op)
        })
    }
}

impl Pairing {
    /// These values never include a raw credential, device storage ID,
    /// service payloads, host paths or configured command text.
    pub(crate) fn request_client<'a>(
        &self,
        cert: Option<&[u8]>,
        path: &str,
        field: impl Fn(&str) -> Option<&'a str>,
    ) -> StateResult<Client> {
        self.request_with_signal(cert, path, field, Signal::Ordinary)
    }

    pub(crate) fn request_with_signal<'a>(
        &self,
        cert: Option<&[u8]>,
        path: &str,
        field: impl Fn(&str) -> Option<&'a str>,
        signal: Signal,
    ) -> StateResult<Client> {
        self.client_for(cert, path, field, signal)
    }

    #[cfg(test)]
    pub(crate) fn client(&self, cert: Option<&[u8]>, signal: Signal) -> StateResult<Client> {
        self.client_for(cert, "", |_| None, signal)
    }

    pub(crate) fn remember(&self, cert: &[u8]) {
        let Some(provider) = &self.protocol.primary else {
            return;
        };
        self.remember_owner(cert, provider);
    }

    fn remember_owner(&self, cert: &[u8], provider: &Installed) {
        if !matches!(provider.role, Role::Default | Role::Dialect) {
            return;
        }
        let id = HEXLOWER.encode(&hash(&[cert]));
        let key = format!("client-provider/{id}");
        if self
            .host
            .records
            .apply(
                &[Check {
                    key: format!("devices/{id}"),
                    expected: Some(cert.to_vec()),
                }],
                &[Change::Put {
                    key,
                    value: provider.owner.as_bytes().into(),
                }],
            )
            .is_err()
        {
            let _=self.protocol.logger.log_warning("Client detection could not be saved",
                "The pairing changed or the State SDK could not commit the marker",
                "This request keeps its selected behavior and subsequent requests can detect it again");
        }
    }

    fn client_for<'a>(
        &self,
        cert: Option<&[u8]>,
        path: &str,
        field: impl Fn(&str) -> Option<&'a str>,
        signal: Signal,
    ) -> StateResult<Client> {
        let id = cert
            .map(|key| HEXLOWER.encode(&hash(&[key])))
            .unwrap_or_default();
        let record = if cert.is_some() {
            self.host.records.get(&format!("client-settings/{id}"))?
        } else {
            None
        };
        let value = record
            .as_deref()
            .map(serde_json::from_slice::<Value>)
            .transpose()
            .map_err(|_| StateError::InvalidValue)?
            .unwrap_or_else(|| json!({}));
        if !value.is_object() {
            return Err(StateError::InvalidValue);
        }
        let policy =
            ClientPolicy::from_saved(&value, self.protocol.grants(&value), &self.protocol.logger);
        let name = value["name"].as_str().unwrap_or_default().to_string();
        let mut profile = Profile {
            participation: self.protocol.participation(&field),
            provider: None,
            extension: Default::default(),
            policy,
            attributes: Values::new(),
            allowed_routes: Default::default(),
            available: false,
            commands: Vec::new(),
            state_commands: Vec::new(),
        };
        let mut revision = 0;
        let prior = if cert.is_some() {
            self.host.records.get(&format!("client-provider/{id}"))?
        } else {
            None
        };
        let selected = self.protocol.select(&field, prior.as_deref()).cloned();
        let mut fields = Fields::new();
        if let Some(p) = &selected {
            fields = p.public_fields(field);
            profile.attributes = p.attributes(&value);
            profile.allowed_routes = p
                .manifest
                .routes
                .iter()
                .filter(|route| self.protocol.permits(&value, &route.operation))
                .map(|route| route.operation.clone())
                .collect();
            let video = sdk::operations::VIDEO_PLAN;
            if cert.is_some()
                && p.manifest.device.rules.iter().any(|r| r.operation == video)
                && self.protocol.permits(&value, video)
            {
                profile.allowed_routes.insert(video.into());
            }
            let settings = p.settings().unwrap_or_else(|_| {
                let _ = p.logger.log_warning(
                    "Client settings unavailable",
                    "The Settings SDK could not read this provider",
                    "The host keeps device access checks and uses ordinary Moonlight behavior",
                );
                Settings::ordinary()
            });
            revision = settings.revision;
            if settings.enabled {
                let remembered = prior.as_deref() == Some(p.owner.as_bytes());
                let request = sdk::Request {
                    path: path.into(),
                    fields: fields.clone(),
                    signal,
                    paired: cert.is_some(),
                    remembered,
                    device_handle: cert.map(|cert| p.device_handle(cert)),
                    attributes: profile.attributes.clone(),
                    device: profile.policy.preferences(),
                    settings: settings.values,
                };
                if let Some(extension) = p.call(sdk::INTERPRET, &request) {
                    if validation::profile(&extension) {
                        profile.provider = Some(p.clone());
                        profile.available = true;
                        if extension.active
                            && extension.remember
                            && !remembered
                            && let Some(cert) = cert
                        {
                            self.remember_owner(cert, p);
                        }
                        if extension.active {
                            profile.extension = extension;
                        } else {
                            profile.extension.context = extension.context;
                        }
                        if p.manifest.routes.iter().any(|r| {
                            matches!(r.target, sdk::Target::ConfiguredShortcut)
                                && profile.allowed_routes.contains(&r.operation)
                        }) && let Some(raw) = settings.shortcuts
                        {
                            profile.commands =
                                raw.as_str().and_then(actions::commands).unwrap_or_else(|| {
                                    let _ = p.logger.log_warning(
                                        "Client shortcuts unavailable",
                                        "The operator's command list is invalid",
                                        "The host omits command shortcuts for this client",
                                    );
                                    Vec::new()
                                });
                        }
                        if profile.active
                            && let Some(raw) = settings.transitions
                        {
                            profile.state_commands=raw.as_str().and_then(|s|serde_json::from_str(s).ok())
                                .as_ref().and_then(actions::state_commands).unwrap_or_else(||{
                                    let _=p.logger.log_warning("Application actions unavailable","The host transition list is invalid",
                                        "The application can pause and resume without those actions");Vec::new()
                                });
                        }
                    } else {
                        let _ = p.logger.log_warning(
                            "Client profile was discarded",
                            "The protocol proposed conflicting or unbounded metadata",
                            "The host keeps the saved permissions and ordinary Moonlight behavior",
                        );
                    }
                }
            } else if signal == Signal::Exclusive {
                let _ = p.logger.log_warning(
                    "Client protocol disabled",
                    "The operator disabled the selected protocol",
                    "Only ordinary Moonlight operations are available",
                );
            }
        }
        Ok(Client {
            profile,
            name,
            id,
            fields,
            record,
            selected,
            revision,
        })
    }
}
