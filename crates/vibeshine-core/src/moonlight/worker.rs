//! Delegate one exclusive, already-paired request to an independently owned
//! desktop. Only the console serves HTTPS. The worker never opens a pairing,
//! admin or discovery listener and never receives the console identity.
use super::*;
use crate::catalog_store::CatalogStore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{io::Write, sync::atomic::AtomicU32};
use vibeshine_sdk::{
    session::{WorkerChannel, WorkerFactory},
    settings::Values,
};
use vibeshine_sdk_security::callbacks::{Callback, Callbacks};

pub type DesktopChannel = Box<dyn FnMut(&[u8], Duration) -> io::Result<Zeroizing<Vec<u8>>> + Send>;
type Owner = [u8; 32];
const BUSY: &str = "This pairing already owns a desktop or its previous desktop is still closing";
const MISSING: &str = "The independent desktop has no matching retained application";
const FAILED: &str = "Windows could not start and verify the independent desktop worker";
const START: Duration = Duration::from_secs(80);
const RESUME: Duration = Duration::from_secs(120);

pub(crate) struct Broker {
    pub selector: &'static str,
    pub capability: &'static str,
    callbacks: Callbacks,
    provider: &'static str,
    feature_grant: Callbacks,
    factory: WorkerFactory,
    seats: Mutex<BTreeMap<Owner, Arc<Seat>>>,
}

struct Seat {
    preferences: Values,
    requests: mpsc::SyncSender<Call>,
    entry: protocol::Entry,
    peer: IpAddr,
    ready: AtomicBool,
    live: AtomicBool,
    disconnect: AtomicBool,
    initial: u32,
    access: AtomicU32,
}
struct Call {
    message: Zeroizing<Vec<u8>>,
    result: mpsc::Sender<u16>,
    delivered: mpsc::Receiver<bool>,
}

#[derive(Serialize, Deserialize)]
struct Setup {
    cert: Vec<u8>,
    profile: Value,
    provider: Option<Vec<u8>>,
    access: u32,
    settings: Value,
    apps: Vec<Value>,
    peer: IpAddr,
    width: u32,
    height: u32,
}
#[derive(Serialize, Deserialize)]
enum Request {
    Start(Box<Setup>, BTreeMap<String, String>),
    Resume(BTreeMap<String, String>),
    Poll { access: u32, disconnect: bool },
    Delivered(bool),
}
#[derive(Serialize, Deserialize)]
enum Reply {
    Reserved(u16),
    Busy,
    Live,
    Retained,
    Pending,
    Empty,
    Acknowledged,
}

impl Pairing {
    pub fn with_desktop_broker(
        self,
        feature: crate::ClientFeature,
        capability: &'static str,
        start: impl Fn(&str, u32, u32) -> io::Result<DesktopChannel> + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        self.with_configured_desktop_broker(feature, capability, move |id, w, h, _| start(id, w, h))
    }

    /// Existing embedders return a zeroizing reply. Adapt them to the same
    /// worker path and owner checks as SDK providers.
    pub fn with_configured_desktop_broker(
        self,
        feature: crate::ClientFeature,
        capability: &'static str,
        start: impl Fn(&str, u32, u32, &Values) -> io::Result<DesktopChannel> + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        let binding = feature.exclusive.ok_or("Missing desktop selector")?;
        if self
            .extensions
            .binding(binding.namespace)
            .is_none_or(|b| b.selector != binding.selector)
        {
            return Err("Invalid independent desktop registration".into());
        }
        self.with_session_worker(
            feature.provider,
            binding.namespace,
            capability,
            Box::new(move |id, w, h, values| {
                let mut channel = start(id, w, h, values)?;
                Ok(Box::new(move |request, timeout, reply| {
                    std::mem::swap(reply, &mut *channel(request, timeout)?);
                    Ok(())
                }))
            }),
        )
    }

    /// Resolve the original declaration by its trusted owner and launch
    /// family. A worker cannot substitute a new selector or capability probe.
    pub fn with_session_worker(
        mut self,
        owner: &str,
        namespace: &str,
        capability: &'static str,
        factory: WorkerFactory,
    ) -> Result<Self, Error> {
        let (feature, feature_grant) = self
            .extensions
            .worker_target(owner, namespace)
            .ok_or("Worker requires its owner's registered launch family")?;
        let binding = feature.exclusive.ok_or("Missing worker selector")?;
        if self.extensions.broker.is_some()
            || self.extensions.parallel.is_some()
            || (feature.capability)() == Some(capability)
        {
            return Err("Invalid independent worker registration".into());
        }
        self.extensions.broker = Some(Arc::new(Broker {
            selector: binding.selector,
            capability,
            callbacks: Callbacks::new(owner, &[Callback::Desktop])?,
            feature_grant,
            provider: feature.provider,
            factory,
            seats: Mutex::default(),
        }));
        Ok(self)
    }
}

impl Broker {
    #[cfg(all(test, windows))]
    pub(crate) fn owns_seat(&self, cert: &[u8]) -> bool {
        self.seats
            .lock()
            .unwrap()
            .contains_key(&certificate_id(cert))
    }

    pub(crate) fn connected(&self, cert: &[u8]) -> bool {
        self.seats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&certificate_id(cert))
            .is_some_and(|s| s.live.load(Ordering::Acquire))
    }

    pub(crate) fn disconnect(&self, cert: &[u8]) -> bool {
        let seats = self.seats.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = seats.get(&certificate_id(cert)) else {
            return false;
        };
        s.disconnect.store(true, Ordering::Release);
        true
    }

    pub(crate) fn update(&self, cert: &[u8], enabled: bool, grants: access::Grants) {
        if let Some(s) = self
            .seats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&certificate_id(cert))
        {
            // Do not restore a retired generation or expand the worker's
            // initial authority. A new launch receives the new profile.
            let _ = s
                .access
                .try_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                    access::Grants(old).view().then_some(if enabled {
                        grants.0 & s.initial
                    } else {
                        0
                    })
                });
        }
    }

    pub(crate) fn current(&self, cert: &[u8]) -> Option<protocol::Entry> {
        self.seats
            .lock()
            .ok()?
            .get(&certificate_id(cert))
            .filter(|s| s.ready.load(Ordering::Acquire))
            .map(|s| s.entry.clone())
    }

    pub(crate) fn launch(
        self: &Arc<Self>,
        pairing: &Arc<Pairing>,
        sessions: &Arc<Sessions>,
        peer: IpAddr,
        cert: &[u8],
        fields: &compatibility::Fields<'_>,
        resume: bool,
    ) -> Result<LaunchReply, Failure> {
        let client = pairing.request_client(
            Some(cert),
            if resume { "/resume" } else { "/launch" },
            |k| fields.get(k).map(|v| v.as_ref()),
        )?;
        let grants = client.profile.policy.grants();
        if !grants.view()
            || !grants.catalog()
            || !grants.allows(access::LAUNCH)
            || client.profile.participation != client::Participation::Ordinary
        {
            return Err(Failure::Forbidden(
                "The device lacks independent launch access",
            ));
        }
        let owner = certificate_id(cert);
        let target = sessions
            .resolve_target(pairing, &client.profile, fields, owner, None, None)?
            .filter(|t| t.id != 0 && t.special.is_none() && t.control.is_none())
            .ok_or(Failure::InvalidLaunch(
                "Expected a desktop or ordinary application",
            ))?;
        let app = target.id;
        let entry = if app == 1 {
            client.profile.desktop()
        } else {
            library::find_app(pairing, app)?
                .filter(|a| {
                    a.monitor_overrides.is_none()
                        && (!a.preset || client.profile.catalog.include_presets)
                })
                .ok_or(Failure::StreamTargetUnavailable(MISSING))?
                .entry()
        };
        let mode = fields
            .get("mode")
            .and_then(|s| Mode::parse(s))
            .filter(|m| (640..=7680).contains(&m.width) && (480..=4320).contains(&m.height))
            .ok_or(Failure::InvalidLaunch(
                "Invalid independent desktop dimensions",
            ))?;
        if fields
            .get("rikey")
            .is_none_or(|v| v.len() != 32 || !v.bytes().all(|c| c.is_ascii_hexdigit()))
            || fields
                .get("rikeyid")
                .is_none_or(|s| s.parse::<i32>().is_err())
        {
            return Err(Failure::InvalidLaunch(
                "Missing stream key or key identifier",
            ));
        }
        let local = sessions
            .calibration_local_ip(peer)
            .map_err(|_| Failure::StreamTargetUnavailable(FAILED))?;
        let profile = pairing.device_record(cert)?;
        let preferences = pairing.protocol.desktop_values(self.provider, &profile);
        let provider = pairing
            .host
            .records
            .get(&format!("client-provider/{}", client.id))?;
        let data = fields
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let request = if resume {
            Request::Resume(data)
        } else {
            // Only transfer the selected app and media/input settings. The
            // console database, other pairings and protected stores stay local.
            let options = pairing.config.snapshot()?.value;
            let mut settings = serde_json::json!({});
            for key in [
                "keyboard",
                "mouse",
                "keyboard_mouse_backend",
                "native_pen_touch",
                "controller",
                "audio_channels",
                "encoder",
                "capture",
                "dd_hdr_option",
                "dd_use_sunshine_virtual_display_driver",
                "hevc_mode",
                "av1_mode",
                "max_bitrate",
            ] {
                if let Some(v) = options.options.get(key) {
                    settings[key] = v.clone();
                }
            }
            let apps = if app == 1 {
                Vec::new()
            } else {
                CatalogStore::new(pairing.host.database.clone()).for_moonlight_id(app)?
            };
            Request::Start(
                Box::new(Setup {
                    cert: cert.to_vec(),
                    profile,
                    provider,
                    access: grants.0,
                    settings,
                    apps,
                    peer,
                    width: mode.width,
                    height: mode.height,
                }),
                data,
            )
        };
        let message = Zeroizing::new(serde_json::to_vec(&request).map_err(|_| Failure::Invalid)?);
        drop(request);
        let (result, rx) = mpsc::channel();
        let (ack, delivered) = mpsc::channel();
        let call = Call {
            message,
            result,
            delivered,
        };
        pairing.authorize_launch(cert, || {
            if !client.current(pairing)? {
                return Err(Failure::Forbidden("The pairing policy changed"));
            }
            let mut seats = self.seats.lock().unwrap_or_else(|e| e.into_inner());
            if resume {
                let seat = seats
                    .get(&owner)
                    .filter(|seat| {
                        seat.preferences == preferences
                            && seat.peer == peer
                            && seat.entry.id == app
                            && seat.entry.uuid == entry.uuid
                            && seat.initial == grants.0
                            && seat.access.load(Ordering::Acquire) == grants.0
                            && seat.ready.load(Ordering::Acquire)
                    })
                    .ok_or(Failure::StreamTargetUnavailable(MISSING))?;
                return seat
                    .requests
                    .try_send(call)
                    .map_err(|_| Failure::StreamCapacity(BUSY));
            }
            if seats.contains_key(&owner) {
                return Err(Failure::StreamCapacity(BUSY));
            }
            let (requests, queue) = mpsc::sync_channel(1);
            let seat = Arc::new(Seat {
                preferences,
                requests,
                entry,
                peer,
                ready: AtomicBool::new(false),
                live: AtomicBool::new(false),
                disconnect: AtomicBool::new(false),
                initial: grants.0,
                access: AtomicU32::new(grants.0),
            });
            seats.insert(owner, seat.clone());
            let broker = Arc::clone(self);
            let parent = Arc::downgrade(pairing);
            let stop = sessions.stopping.clone();
            let id = client.uuid();
            let cert = cert.to_owned();
            let logger = sessions.logger.clone();
            let spawn = thread::Builder::new()
                .name("desktop-broker".into())
                .spawn(move || {
                    let authorized = || {
                        !stop.load(Ordering::Acquire)
                            && broker.feature_grant.permits(Callback::Capability)
                            && broker.callbacks.permits(Callback::Desktop)
                            && parent
                                .upgrade()
                                .is_some_and(|p| p.host.trusted(&cert) == Ok(true))
                    };
                    let result = if authorized() {
                        (broker.factory)(&id, mode.width, mode.height, &seat.preferences).and_then(
                            |mut channel| {
                                let result = manage(&mut channel, &seat, call, queue, authorized);
                                // Stop advertising resume before Windows begins logoff.
                                seat.ready.store(false, Ordering::Release);
                                seat.live.store(false, Ordering::Release);
                                result
                            },
                        )
                    } else {
                        Err(io::ErrorKind::PermissionDenied.into())
                    };
                    if result.is_err() {
                        let _ = logger.log_warning(
                            "Desktop worker unavailable",
                            "The private session channel or media readiness check failed",
                            "The independent desktop is retiring. The console stream is unchanged",
                        );
                    }
                    broker
                        .seats
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&owner);
                });
            if spawn.is_err() {
                seats.remove(&owner);
                return Err(Failure::StreamTargetUnavailable(FAILED));
            }
            Ok(())
        })?;
        let port = rx
            .recv_timeout(if resume {
                Duration::from_secs(12)
            } else {
                START
            })
            .map_err(|_| Failure::StreamTargetUnavailable(FAILED))?;
        if port == 0 {
            return Err(Failure::StreamCapacity(BUSY));
        }
        pairing.authorize_launch(cert, || {
            if !client.current(pairing)? {
                return Err(Failure::Forbidden("The pairing policy changed"));
            }
            let url = SocketAddr::new(local, port);
            let field = if resume { "resume" } else { "gamesession" };
            Ok(LaunchReply {
                xml: format!("<{field}>1</{field}><sessionUrl0>rtspenc://{url}</sessionUrl0>"),
                rollback: None,
                worker: Some(ack),
            })
        })
    }
}

fn exchange(channel: &mut WorkerChannel, data: &[u8], timeout: Duration) -> io::Result<Reply> {
    let mut reply = Zeroizing::new(Vec::new());
    channel(data, timeout, &mut reply)?;
    Ok(serde_json::from_slice(&reply)?)
}

fn manage(
    channel: &mut WorkerChannel,
    seat: &Seat,
    first: Call,
    queue: mpsc::Receiver<Call>,
    authorized: impl Fn() -> bool,
) -> io::Result<()> {
    let mut next = Some(first);
    let mut idle = None;
    let mut cold = true;
    let short = Duration::from_secs(8);
    loop {
        let access = if authorized() {
            seat.access.load(Ordering::Acquire)
        } else {
            0
        };
        let disconnect = seat.disconnect.swap(false, Ordering::AcqRel);
        if !access::Grants(access).view() || disconnect {
            if !cold {
                exchange(
                    channel,
                    &serde_json::to_vec(&Request::Poll { access, disconnect })?,
                    short,
                )?;
            }
            break;
        }
        if let Some(call) = next.take() {
            let reply = exchange(
                channel,
                &call.message,
                if cold { Duration::from_secs(35) } else { short },
            )?;
            match reply {
                Reply::Reserved(port) if port != 0 => {
                    let sent = call.result.send(port).is_ok()
                        && call.delivered.recv_timeout(short) == Ok(true);
                    let response = exchange(
                        channel,
                        &serde_json::to_vec(&Request::Delivered(sent))?,
                        short,
                    )?;
                    if !matches!(response, Reply::Acknowledged) {
                        return Err(io::Error::other(FAILED));
                    }
                    if !sent && cold {
                        return Ok(());
                    }
                }
                Reply::Busy => {
                    let _ = call.result.send(0);
                    if cold {
                        return Ok(());
                    }
                }
                _ => return Err(io::Error::other(FAILED)),
            }
            cold = false;
        }
        let state = exchange(
            channel,
            &serde_json::to_vec(&Request::Poll {
                access,
                disconnect: false,
            })?,
            short,
        )?;
        seat.live
            .store(matches!(state, Reply::Live), Ordering::Release);
        seat.ready.store(
            matches!(state, Reply::Live | Reply::Retained),
            Ordering::Release,
        );
        match state {
            Reply::Live | Reply::Pending => idle = None,
            Reply::Retained => {
                if idle.get_or_insert_with(Instant::now).elapsed() >= RESUME {
                    break;
                }
            }
            Reply::Empty => break,
            _ => return Err(io::Error::other(FAILED)),
        }
        next = queue.recv_timeout(Duration::from_millis(400)).ok();
    }
    Ok(())
}

fn read(input: &mut impl Read) -> Result<Request, Error> {
    let mut len = [0; 4];
    input.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if !(1..=1024 * 1024).contains(&len) {
        return Err("Invalid desktop request length".into());
    }
    let mut buf = Zeroizing::new(vec![0; len]);
    input.read_exact(&mut buf)?;
    Ok(serde_json::from_slice(&buf)?)
}

fn write(output: &mut impl Write, reply: Reply) -> Result<(), Error> {
    let buf = serde_json::to_vec(&reply)?;
    output.write_all(&(buf.len() as u32).to_le_bytes())?;
    output.write_all(&buf)?;
    output.flush()?;
    Ok(())
}

/// Only called after the distribution verifies the worker token, interactive
/// session, private pipe server and the exclusive selector's local capability.
pub fn run_desktop_worker(
    mut pipe: impl Read + Write,
    host: NetworkHost,
    configure: impl FnOnce(Pairing) -> Result<Pairing, Error>,
) -> Result<(), Error> {
    let Request::Start(setup, fields) = read(&mut pipe)? else {
        return Err("Expected desktop initialization".into());
    };
    let mut pairing = configure(Pairing::temporary()?)?;
    pairing.extensions.managed_desktop = true;
    let cert = &setup.cert;
    pairing
        .host
        .trust_with_defaults(cert, None, serde_json::from_value(setup.profile.clone())?)?;
    if let Some(provider) = setup.provider.as_ref() {
        let key = data_encoding::HEXLOWER.encode(&crate::identity::hash(&[cert]));
        pairing
            .host
            .records
            .put(&format!("client-provider/{key}"), provider)?;
    }
    if pairing.protocol.grants(&pairing.device_record(cert)?).0 & !setup.access != 0 {
        return Err("Worker policy exceeds parent grants".into());
    }
    pairing.config.save(&setup.settings, false, None)?;
    CatalogStore::new(pairing.host.database.clone()).update(None, |_| Ok(setup.apps.clone()))?;
    #[cfg(windows)]
    let pairing = {
        // The audio transport owns endpoint discovery and retries. Windows
        // can publish Remote Audio well after the first video frame. Every
        // open and reopen must still require the worker session's endpoint.
        let mut pairing = pairing.with_windows_session_audio();
        let (_, output) = crate::capture::prepare_remote_output(setup.width, setup.height)?;
        pairing.extensions.remote_output = Some(output);
        pairing
    };
    let pairing = Arc::new(pairing);
    let bind = SocketAddr::new(local_ip("0.0.0.0".parse()?, setup.peer)?, 0);
    let mut grants = vibeshine::PluginNetworkGrants::default();
    grants.allow_rtsp(bind, [setup.peer]);
    let network = host.plugin_network("vibeshine-core", grants);
    let sessions = Sessions::start(
        bind,
        bind,
        host,
        &network,
        &pairing,
        Arc::new(AtomicBool::new(false)),
        None,
    )?;
    #[cfg(windows)]
    sessions
        .standard_capabilities
        .warm_desktop(&pairing, &sessions.logger);
    let mut next = Some(Request::Resume(fields));
    let mut resume = false;
    let mut pending: Option<LaunchReply> = None;
    let mut effective = setup.access;
    loop {
        let request = match next.take() {
            Some(r) => r,
            None => match read(&mut pipe) {
                Ok(r) => r,
                Err(_) => break,
            },
        };
        let reply = match request {
            Request::Resume(fields) if pending.is_none() && effective == setup.access => {
                let fields = fields
                    .iter()
                    .map(|(k, v)| (k.as_str().into(), v.as_str().into()))
                    .collect();
                if !pairing.extensions.exclusive(&fields).is_ok_and(|v| v) {
                    break;
                }
                let result = sessions.reserve(
                    &pairing,
                    setup.peer,
                    cert,
                    &fields,
                    resume,
                    &client::hooks::RequestContext::new(),
                );
                resume = true;
                match result {
                    Ok(reply) => {
                        pending = Some(reply);
                        Reply::Reserved(sessions.rtsp_port)
                    }
                    Err(_) => {
                        let _=sessions.logger.log_warning("Desktop reservation unavailable",
                            "The selected app or the retained session did not pass exclusive admission",
                            "No stream is replaced and no media authority is transferred");
                        Reply::Busy
                    }
                }
            }
            Request::Delivered(sent) if pending.is_some() => {
                let reply = pending.take().unwrap();
                if sent {
                    reply.sent();
                }
                Reply::Acknowledged
            }
            Request::Poll { access, disconnect } if pending.is_none() => {
                let grants = access::Grants(access & setup.access);
                if effective != grants.0 {
                    sessions.update_access(cert, grants.view(), grants);
                    effective = grants.0;
                }
                if disconnect {
                    sessions.disconnect(cert);
                }
                sessions.reap_paused_application();
                let slot = sessions.lock();
                if slot.as_ref().is_some_and(|s| s.active) {
                    Reply::Live
                }
                // PLAY owns the sockets during preparation. A missing socket
                // is not evidence that the launch has ended.
                else if slot.as_ref().is_some_and(|s| Instant::now() < s.expires) {
                    Reply::Pending
                } else if sessions.paused().is_some() {
                    Reply::Retained
                } else {
                    Reply::Empty
                }
            }
            _ => break,
        };
        write(&mut pipe, reply)?;
    }
    sessions.shutdown();
    Ok(())
}
