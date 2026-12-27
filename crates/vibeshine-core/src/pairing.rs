use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use aws_lc_rs::{
    cipher::{AES_128, DecryptingKey, DecryptionContext, EncryptingKey, UnboundCipherKey},
    rand,
};
use data_encoding::{HEXLOWER, HEXLOWER_PERMISSIVE};
use rustls::pki_types::{CertificateDer, pem::PemObject};
use subtle::ConstantTimeEq;
use vibeshine_network_reporting::ReasonCode;
use vibeshine_sdk::logging::Logger;
use x509_cert::{Certificate, der::Decode};
use zeroize::Zeroizing;

use crate::{
    Error,
    identity::{Identity, hash, pin_key},
};

const MAX_ATTEMPTS: usize = 32;
// Keep HTTP workers available for discovery and challenges during operator input.
const MAX_WAITING_FOR_PIN: usize = 2;

#[derive(Clone, Copy, Debug)]
pub struct ApprovalRequest {
    pub ticket: u64,
    pub peer: IpAddr,
}

/// Shared by both listeners and the host's local operator interface.
pub struct Pairing {
    #[cfg(any(target_os = "linux", windows))]
    root_trust: vibeshine_module_state::permissions::RootTrust,
    pub(crate) host: Identity,
    pub(crate) protocol: crate::client::Adapter,
    pub(crate) library_source: Box<dyn vibeshine_sdk::library::LibraryProvider>,
    pub(crate) steam_artwork_broker: Option<crate::steam_artwork_broker::SteamArtworkBroker>,
    pub(crate) config: crate::config::CoreConfig,
    pub(crate) plugin_settings: vibeshine_module_state::Manager,
    encoder: crate::encoder::EncoderModule,
    #[cfg(target_os = "linux")]
    virtual_screen: crate::capture::VirtualScreenModule,
    #[cfg(any(target_os = "macos", all(windows, target_arch = "x86_64")))]
    desktop_capture: crate::capture::DesktopCapture,
    #[cfg(target_os = "linux")]
    pub(crate) display: crate::display::DisplayModule,
    #[cfg(moonlight_host)]
    pub(crate) extensions: crate::moonlight::extensions::Extensions,
    #[cfg(moonlight_host)]
    streams: Mutex<Vec<std::sync::Weak<crate::moonlight::Sessions>>>,
    attempts: Mutex<HashMap<Client, Attempt>>,
    next_ticket: AtomicU64,
    notify: Box<dyn Fn(ApprovalRequest) + Send + Sync>,
    logger: Logger,
}

#[derive(Clone, Hash, Eq, PartialEq)]
pub(crate) struct Client {
    pub ip: IpAddr,
    pub id: String,
}

struct Attempt {
    server_stopping: Arc<AtomicBool>,
    ticket: u64,
    expires: Instant,
    name: Option<String>,
    invitation: bool,
    cert: CertificateDer<'static>,
    signature: Vec<u8>,
    stage: Stage,
}

type Key = Zeroizing<[u8; 16]>;
enum Stage {
    Waiting(Option<mpsc::Sender<Zeroizing<[u8; 4]>>>),
    Approved(Key),
    Challenged {
        key: Key,
        challenge: [u8; 16],
        secret: [u8; 16],
    },
    Verify {
        expected: [u8; 32],
        challenge: [u8; 16],
    },
    Proven,
}

pub(crate) enum Failure {
    Invalid,
    Conflict,
    PairingDisabled,
    Deny(ReasonCode, &'static str),
    #[cfg(moonlight_host)]
    StreamCapacity(&'static str),
    #[cfg(moonlight_host)]
    StreamTargetUnavailable(&'static str),
    #[cfg(moonlight_host)]
    InvalidLaunch(&'static str),
    #[cfg(moonlight_host)]
    Forbidden(&'static str),
    #[cfg(moonlight_host)]
    Terminated(&'static str),
    #[cfg(moonlight_host)]
    StreamPrerequisite {
        route: &'static str,
        cause: &'static str,
        source: Error,
    },
    Internal(Error),
}

impl From<vibeshine_sdk::state::StateError> for Failure {
    fn from(e: vibeshine_sdk::state::StateError) -> Self {
        Self::Internal(e.into())
    }
}
impl From<aws_lc_rs::error::Unspecified> for Failure {
    fn from(e: aws_lc_rs::error::Unspecified) -> Self {
        Self::Internal(e.into())
    }
}

fn invalid_proof() -> Failure {
    Failure::Deny(
        ReasonCode::AuthInvalid,
        "Moonlight pairing proof did not verify",
    )
}

pub(crate) fn bytes(hex: &str) -> Result<Vec<u8>, Failure> {
    HEXLOWER_PERMISSIVE
        .decode(hex.as_bytes())
        .map_err(|_| Failure::Invalid)
}

fn fixed<const N: usize>(hex: &str) -> Result<[u8; N], Failure> {
    bytes(hex)?.try_into().map_err(|_| Failure::Invalid)
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_arch = "x86_64")
))]
impl Pairing {
    /// Opt in to exact locally approved native deployments before installing
    /// worker graphs. Only pass pins from the trusted host's startup options.
    #[cfg(any(target_os = "linux", windows))]
    pub fn with_root_trust(
        mut self,
        trust: vibeshine_module_state::permissions::RootTrust,
    ) -> Self {
        self.root_trust = trust;
        self
    }

    #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
    pub(crate) fn load_worker_graph(
        &self,
        path: &Path,
        host: vibeshine::NetworkHost,
    ) -> Result<vibeshine_module_state::interfaces::SessionInterfaces, Error> {
        vibeshine_module_state::session_config::load_with_trust(
            path,
            self.plugin_settings.clone(),
            host,
            &self.root_trust,
        )
    }

    pub(crate) fn register_capture_plugins(
        manager: &crate::PluginManager,
        configure: impl FnOnce(
            &mut crate::capture::CapturePluginsBuilder,
        ) -> Result<(), vibeshine_sdk::settings::Error>,
    ) -> Result<crate::capture::Acquisition, Error> {
        let mut builder = manager.operation_for("capture.acquire", "Capture provider");
        configure(&mut builder)?;
        Ok(builder.register()?)
    }

    /// Register trusted capture replacements and decorators before sharing Pairing.
    /// Each worker selects a provider on open, keeping the host's pinned output,
    /// negotiated frame contract and downstream hooks. A replacement can supply
    /// compatible frames without opening the built-in provider.
    pub fn with_capture_plugins(
        mut self,
        configure: impl FnOnce(
            &mut crate::capture::CapturePluginsBuilder,
        ) -> Result<(), vibeshine_sdk::settings::Error>,
    ) -> Result<Self, Error> {
        #[cfg(target_os = "linux")]
        {
            let operation = Self::register_capture_plugins(self.plugin_manager(), configure)?;
            self.virtual_screen.set_acquisition(operation);
        }
        #[cfg(any(target_os = "macos", all(windows, target_arch = "x86_64")))]
        {
            self.desktop_capture =
                crate::capture::DesktopCapture::register(self.plugin_manager(), configure)?;
        }
        Ok(self)
    }

    #[cfg(any(target_os = "macos", all(windows, target_arch = "x86_64")))]
    /// Open capture workers with the same plugin selection as this host.
    pub fn desktop_capture(&self) -> &crate::capture::DesktopCapture {
        &self.desktop_capture
    }
}

impl Pairing {
    /// Stable public ID used to distinguish this host in a client library.
    pub fn host_id(&self) -> &str {
        &self.host.id
    }

    /// SHA-256 of the DER leaf certificate served by this host. A local
    /// operator can provide this pin to a client before its first connection.
    pub fn certificate_sha256(&self) -> [u8; 32] {
        hash(&[self.host.cert.as_ref()])
    }

    /// Open paired devices and the platform-protected host identity.
    /// The callback should deliver the ticket promptly to a trusted operator interface.
    pub fn open(
        database: &Path,
        notify: impl Fn(ApprovalRequest) + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        let protected = vibeshine_module_state::protected::core_store()?;
        Self::open_with_protected(database, protected.as_ref(), notify)
    }

    /// Entry point for trusted embedders that provision their own protected backend.
    pub fn open_with_protected(
        database: &Path,
        protected: &dyn vibeshine_sdk::state::ProtectedStateStore,
        notify: impl Fn(ApprovalRequest) + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        let db = vibeshine_module_state::Database::open(database)?;
        let host = Identity::open(&db, protected)?;
        let plugin_settings = vibeshine_module_state::Manager::new(db);
        Ok(Self {
            #[cfg(any(target_os = "linux", windows))]
            root_trust: Default::default(),
            #[cfg(target_os = "linux")]
            virtual_screen: crate::capture::VirtualScreenModule::register(&plugin_settings)?,
            #[cfg(any(target_os = "macos", all(windows, target_arch = "x86_64")))]
            desktop_capture: Default::default(),
            #[cfg(target_os = "linux")]
            display: crate::display::DisplayModule::register(&plugin_settings)?,
            encoder: crate::encoder::EncoderModule::from_records(host.records.clone())?,
            protocol: crate::client::Adapter::from_records(host.records.as_ref())?,
            plugin_settings,
            config: crate::config::CoreConfig::new(host.records.clone())?,
            library_source: Box::new(vibeshine_steam_library::SteamProvider::default()),
            steam_artwork_broker: None,
            host,
            attempts: Mutex::default(),
            #[cfg(moonlight_host)]
            extensions: Default::default(),
            #[cfg(moonlight_host)]
            streams: Mutex::default(),
            next_ticket: AtomicU64::new(1),
            notify: Box::new(notify),
            logger: vibeshine_module_state::diagnostic_logger("vibeshine-core"),
        })
    }

    /// Select the trusted native source for this host's Steam catalog. It
    /// supplies Steam app IDs for the existing launch and artwork routes.
    pub fn with_steam_library_source(
        mut self,
        source: Box<dyn vibeshine_sdk::library::LibraryProvider>,
    ) -> Self {
        self.library_source = source;
        self
    }

    /// Grant the built-in Steam artwork fallback access to the fixed Steam CDN
    /// through this host's network authority. Local artwork works without it.
    pub fn with_steam_artwork_network(mut self, host: vibeshine::NetworkHost) -> Self {
        self.steam_artwork_broker =
            Some(crate::steam_artwork_broker::SteamArtworkBroker::new(host));
        self
    }

    /// Apply the committed diagnostic threshold to the shared host log.
    pub fn apply_log_settings(&self, logs: &crate::logging::LogStore) -> Result<(), Error> {
        let snapshot = self.config.snapshot()?;
        logs.set_minimum_level(snapshot.revision, snapshot.value.minimum_log_level());
        Ok(())
    }

    /// The SDK manager shared by the console, linked providers and worker loader.
    pub fn plugin_manager(&self) -> &vibeshine_module_state::Manager {
        &self.plugin_settings
    }

    /// Compatibility accessor for existing embedders.
    pub fn plugin_settings(&self) -> &vibeshine_module_state::PluginSettings {
        self.plugin_manager()
    }

    /// Open encoders with a fresh snapshot of the settings edited in the console.
    pub fn encoder(&self) -> &crate::encoder::EncoderModule {
        &self.encoder
    }

    /// Create session-scoped capture layers using the settings edited in the console.
    #[cfg(target_os = "linux")]
    pub fn virtual_screen(&self) -> &crate::capture::VirtualScreenModule {
        &self.virtual_screen
    }

    fn live(&self) -> MutexGuard<'_, HashMap<Client, Attempt>> {
        let mut attempts = self.attempts.lock().unwrap();
        let now = Instant::now();
        attempts.retain(|_, attempt| {
            if attempt.expires > now {
                return true;
            }
            let _ = self.logger.log_warning(
                &format!("Pairing request {} expired", attempt.ticket),
                "The pairing exchange did not finish before its deadline",
                "The approval ticket is closed. Start a new pairing request in Moonlight.",
            );
            false
        });
        attempts
    }

    pub(crate) fn pending(&self) -> Vec<ApprovalRequest> {
        let mut pending: Vec<_> = self
            .live()
            .iter()
            .filter_map(|(client, a)| {
                matches!(a.stage, Stage::Waiting(Some(_))).then_some(ApprovalRequest {
                    ticket: a.ticket,
                    peer: client.ip,
                })
            })
            .collect();
        pending.sort_by_key(|r| r.ticket);
        pending
    }

    /// Supplies the Moonlight-displayed PIN to one outstanding request, once.
    pub fn submit_pin(&self, ticket: u64, pin: &str) -> bool {
        self.submit_named_pin(ticket, pin, None)
    }
    pub(crate) fn submit_named_pin(&self, ticket: u64, pin: &str, name: Option<&str>) -> bool {
        if name.is_some_and(|s| s.is_empty() || s.len() > 128 || s.chars().any(char::is_control)) {
            return false;
        }
        if pin.len() != 4 || !pin.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let mut attempts = self.live();
        let Some(attempt) = attempts.values_mut().find(|a| a.ticket == ticket) else {
            return false;
        };
        let Stage::Waiting(sender) = &mut attempt.stage else {
            return false;
        };
        let buffer = Zeroizing::new(pin.as_bytes().try_into().unwrap());
        attempt.name = name.map(str::to_owned);
        sender.take().is_some_and(|tx| tx.send(buffer).is_ok())
    }

    // Discovery and pairing precede dialect detection and must have one
    // policy for the host, independent of untrusted request hints.
    fn check_pairing(&self) -> Result<crate::client::Settings, Failure> {
        match self.protocol.settings() {
            Ok(settings) if settings.enable_pairing => Ok(settings),
            Ok(_) => Err(Failure::PairingDisabled),
            Err(error) => {
                let _ = self.logger.log_warning(
                    "Pairing policy unavailable",
                    "The host could not read its pairing permission",
                    "New pairings must retry while existing devices retain their access",
                );
                Err(Failure::Internal(error.into()))
            }
        }
    }

    pub(crate) fn stop_pairing(&self) {
        let mut attempts = self.live();
        self.protocol.clear_invitation();
        attempts.clear();
        let _ = self.logger.log_warning(
            "Pairing disabled",
            "The operator turned off new pairings for this host",
            "Pending exchanges and invitations are closed. Previously paired devices keep their access.",
        );
    }

    pub(crate) fn begin(
        &self,
        client: Client,
        salt: &str,
        pem_hex: &str,
        invitation_proof: Option<&str>,
        server_stopping: &Arc<AtomicBool>,
    ) -> Result<String, Failure> {
        let salt_text = salt;
        let salt = fixed::<16>(salt)?;
        let cert =
            CertificateDer::from_pem_slice(&bytes(pem_hex)?).map_err(|_| Failure::Invalid)?;
        let parsed = Certificate::from_der(&cert).map_err(|_| Failure::Invalid)?;
        webpki::EndEntityCert::try_from(&cert).map_err(|_| Failure::Invalid)?;
        let signature = parsed
            .signature
            .as_bytes()
            .ok_or(Failure::Invalid)?
            .to_vec();
        let ticket = self.next_ticket.fetch_add(1, Ordering::Relaxed);
        let lifetime = Duration::from_secs(self.config.snapshot()?.value.pairing_timeout_seconds);
        let deadline = Instant::now() + lifetime;
        let (tx, rx) = mpsc::channel();
        {
            let mut attempts = self.live();
            self.check_pairing()?;
            if server_stopping.load(Ordering::Acquire) {
                let _ = self.logger.log_warning(
                    "Could not start pairing",
                    "The web service is shutting down",
                    "Start a fresh pairing request when the service is running.",
                );
                return Err(Failure::Conflict);
            }
            let waiting = attempts
                .iter()
                .filter(|(k, a)| **k != client && matches!(a.stage, Stage::Waiting(_)))
                .count();
            if waiting >= MAX_WAITING_FOR_PIN
                || (attempts.len() >= MAX_ATTEMPTS && !attempts.contains_key(&client))
            {
                return Err(Failure::Conflict);
            }
            // Moonlight starts from scratch after a mistyped PIN. Replacing the
            // transcript also invalidates its approval ticket and wakes its waiter.
            let (name, stage) = if let Some(proof) = invitation_proof {
                let Some((pin, name)) = self.protocol.redeem(salt_text, proof) else {
                    return Err(invalid_proof());
                };
                (name, Stage::Approved(pin_key(&salt, pin.as_bytes())))
            } else {
                (None, Stage::Waiting(Some(tx)))
            };
            let previous = attempts.insert(
                client.clone(),
                Attempt {
                    server_stopping: server_stopping.clone(),
                    ticket,
                    expires: deadline,
                    name,
                    invitation: invitation_proof.is_some(),
                    cert,
                    signature,
                    stage,
                },
            );
            if let Some(previous) = previous {
                let _ = self.logger.log_warning(
                    &format!("Pairing request {} was replaced", previous.ticket),
                    "The same client started a new pairing exchange",
                    &format!(
                        "The previous ticket is closed. Use ticket {ticket} for the new exchange."
                    ),
                );
            }
        }
        if invitation_proof.is_some() {
            return Ok(format!(
                "<plaincert>{}</plaincert>",
                HEXLOWER.encode(self.host.pem.as_bytes())
            ));
        }
        (self.notify)(ApprovalRequest {
            ticket,
            peer: client.ip,
        });
        let pin = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        let mut attempts = self.live();
        let attempt = attempts
            .get_mut(&client)
            .filter(|a| a.ticket == ticket)
            .ok_or(Failure::Conflict)?;
        let pin = pin.map_err(|_| Failure::Conflict)?;
        attempt.stage = Stage::Approved(pin_key(&salt, &pin[..]));
        attempt.expires = Instant::now() + lifetime;
        Ok(format!(
            "<plaincert>{}</plaincert>",
            HEXLOWER.encode(self.host.pem.as_bytes())
        ))
    }

    pub(crate) fn close_server(&self, stopping: &Arc<AtomicBool>) {
        let mut attempts = self.attempts.lock().unwrap();
        stopping.store(true, Ordering::Release);
        let before = attempts.len();
        attempts.retain(|_, a| !Arc::ptr_eq(&a.server_stopping, stopping));
        if attempts.len() != before {
            let _ = self.logger.log_warning(
                "Pending pairing exchanges were closed",
                "Their web service is shutting down",
                "Start a fresh pairing request when the service is running.",
            );
        }
    }

    pub(crate) fn advance(
        &self,
        client: &Client,
        field: &str,
        value: &str,
    ) -> Result<String, Failure> {
        let mut attempts = self.live();
        self.check_pairing()?;
        let a = attempts.get_mut(client).ok_or(Failure::Conflict)?;
        let (next, response) = match (&a.stage, field) {
            (Stage::Approved(key), "clientchallenge") => {
                let mut input = fixed::<16>(value)?;
                decrypt(key, &mut input)?;
                let mut challenge = [0; 16];
                let mut secret = [0; 16];
                rand::fill(&mut challenge)?;
                rand::fill(&mut secret)?;
                let digest = hash(&[&input, &self.host.signature, &secret]);
                let mut reply = [0u8; 48];
                reply[..32].copy_from_slice(&digest);
                reply[32..].copy_from_slice(&challenge);
                EncryptingKey::ecb(UnboundCipherKey::new(&AES_128, &key[..])?)?
                    .encrypt(&mut reply)?;
                (
                    Stage::Challenged {
                        key: key.clone(),
                        challenge,
                        secret,
                    },
                    format!(
                        "<challengeresponse>{}</challengeresponse>",
                        HEXLOWER.encode(&reply)
                    ),
                )
            }
            (
                Stage::Challenged {
                    key,
                    challenge,
                    secret,
                },
                "serverchallengeresp",
            ) => {
                let mut expected = fixed::<32>(value)?;
                decrypt(key, &mut expected)?;
                let proof = self.host.signed_secret(secret).map_err(Failure::Internal)?;
                (
                    Stage::Verify {
                        expected,
                        challenge: *challenge,
                    },
                    format!("<pairingsecret>{}</pairingsecret>", HEXLOWER.encode(&proof)),
                )
            }
            (
                Stage::Verify {
                    expected,
                    challenge,
                },
                "clientpairingsecret",
            ) => {
                let proof = bytes(value)?;
                let valid = proof
                    .split_at_checked(16)
                    .is_some_and(|(secret, signature)| {
                        let digest = hash(&[challenge, &a.signature, secret]);
                        bool::from(digest.ct_eq(expected))
                            && valid_signature(&a.cert, secret, signature)
                    });
                if !valid {
                    attempts.remove(client);
                    return Err(invalid_proof());
                }
                (Stage::Proven, String::new())
            }
            _ => return Err(Failure::Conflict),
        };
        a.stage = next;
        Ok(response)
    }

    pub(crate) fn forget(&self, cert: &[u8]) -> vibeshine_sdk::state::StateResult<()> {
        #[cfg(moonlight_host)]
        let mut streams = self
            .streams
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut attempts = self.live();
        self.host.forget(cert)?;
        attempts.retain(|_, attempt| attempt.cert.as_ref() != cert);
        #[cfg(moonlight_host)]
        streams.retain(|service| {
            if let Some(service) = service.upgrade() {
                service.revoke(cert);
                true
            } else {
                false
            }
        });
        Ok(())
    }

    #[cfg(moonlight_host)]
    pub(crate) fn register_streams(&self, service: &Arc<crate::moonlight::Sessions>) {
        let mut streams = self
            .streams
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        streams.retain(|service| service.strong_count() > 0);
        streams.push(Arc::downgrade(service));
    }

    #[cfg(moonlight_host)]
    pub(crate) fn frame_limiter_backend(&self) -> Option<crate::frame_limiter::Backend> {
        self.streams
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .filter_map(std::sync::Weak::upgrade)
            .find_map(|service| service.frame_limiter_backend())
    }

    /// A pin may be removed by the client or by an operator. Hold the same
    /// lock through the pin check and reservation for every entry point.
    #[cfg(moonlight_host)]
    pub(crate) fn authorize_launch<T>(
        &self,
        cert: &[u8],
        reserve: impl FnOnce() -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let _streams = self
            .streams
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let trusted = crate::moonlight::launch_requirement(
            &self.logger,
            "Paired client trust store",
            "The host could not verify the saved client pin and access policy",
            || self.host.trusted(cert),
        )?;
        if !trusted {
            return Err(Failure::Deny(
                ReasonCode::AuthInvalid,
                "Unpaired TLS certificate",
            ));
        }
        reserve()
    }

    pub(crate) fn connected(&self, cert: &[u8]) -> bool {
        #[cfg(moonlight_host)]
        return self
            .streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(std::sync::Weak::upgrade)
            .any(|s| s.connected(cert).is_some());
        #[cfg(not(moonlight_host))]
        false
    }

    pub(crate) fn disconnect(&self, cert: &[u8]) -> bool {
        #[cfg(moonlight_host)]
        {
            // Stop every attached service, without holding the registry during teardown.
            let streams = self
                .streams
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .filter_map(std::sync::Weak::upgrade)
                .collect::<Vec<_>>();
            let mut disconnected = false;
            for service in streams {
                disconnected |= service.disconnect(cert);
            }
            disconnected
        }
        #[cfg(not(moonlight_host))]
        false
    }

    #[cfg(moonlight_host)]
    pub(crate) fn desktop_service(&self) -> Option<Arc<crate::moonlight::Sessions>> {
        self.streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find_map(std::sync::Weak::upgrade)
    }

    pub(crate) fn close_application(&self, expected: Option<&str>) -> bool {
        let mut matched = expected.is_none();
        #[cfg(moonlight_host)]
        for service in self
            .streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(std::sync::Weak::upgrade)
        {
            if expected.is_none() || service.current_uuid().as_deref() == expected {
                service.close_application();
                matched = true;
            }
        }
        matched
    }

    pub(crate) fn invitation_address(&self) -> String {
        // Kernel route selection only. No datagram is sent to the documentation address.
        #[cfg(moonlight_host)]
        if let Some(ip) = self
            .streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(std::sync::Weak::upgrade)
            .find_map(|s| s.calibration_local_ip(IpAddr::from([192, 0, 2, 1])).ok())
        {
            return ip.to_string();
        }
        String::new()
    }

    pub(crate) fn update_client(
        &self,
        cert: &[u8],
        enabled: bool,
        grants: crate::client::access::Grants,
        save: impl FnOnce() -> vibeshine_sdk::state::StateResult<()>,
    ) -> vibeshine_sdk::state::StateResult<()> {
        #[cfg(moonlight_host)]
        let streams = self.streams.lock().unwrap_or_else(|e| e.into_inner());
        save()?;
        #[cfg(moonlight_host)]
        for service in streams.iter().filter_map(std::sync::Weak::upgrade) {
            service.update_access(cert, enabled, grants);
        }
        Ok(())
    }

    pub(crate) fn confirm(&self, client: &Client, cert: &[u8]) -> Result<(), Failure> {
        let mut attempts = self.live();
        let settings = self.check_pairing()?;
        if attempts
            .get(client)
            .is_some_and(|a| matches!(a.stage, Stage::Proven) && a.cert.as_ref() == cert)
        {
            let defaults = self
                .protocol
                .enrollment(self.host.records.list("devices/")?.is_empty(), &settings);
            self.host
                .trust_with_defaults(cert, attempts[client].name.as_deref(), defaults)?;
            if attempts[client].invitation {
                self.remember(cert);
            }
            attempts.remove(client);
        } else if !self.host.trusted(cert)? {
            return Err(invalid_proof());
        }
        Ok(())
    }
}

fn decrypt(key: &Key, data: &mut [u8]) -> Result<(), Failure> {
    DecryptingKey::ecb(UnboundCipherKey::new(&AES_128, &key[..])?)?
        .decrypt(data, DecryptionContext::None)?;
    Ok(())
}

fn valid_signature(cert: &CertificateDer<'_>, secret: &[u8], signature: &[u8]) -> bool {
    use webpki::aws_lc_rs::*;
    webpki::EndEntityCert::try_from(cert).is_ok_and(|cert| {
        [
            RSA_PKCS1_2048_8192_SHA256,
            ECDSA_P256_SHA256,
            ECDSA_P384_SHA256,
            ECDSA_P521_SHA256,
        ]
        .iter()
        .any(|alg| cert.verify_signature(*alg, secret, signature).is_ok())
    })
}

impl Pairing {
    /// Select a non-default starting port on a new configuration. Later starts
    /// use the settings saved by the operator in the console.
    pub fn initialize_port(&self, port: u16) -> Result<(), Error> {
        if self.config.snapshot()?.revision == 0 {
            match self
                .config
                .save(&serde_json::json!({"port":port}), false, Some(0))
            {
                Ok(_) | Err(vibeshine_sdk::state::StateError::Conflict) => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    /// Base port saved through the State SDK. Listener changes take effect at start.
    pub fn configured_port(&self) -> Result<u16, Error> {
        Ok(self.config.snapshot()?.value.port)
    }
}
