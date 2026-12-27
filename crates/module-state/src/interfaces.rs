//! Trusted host registry. Construct a separate registry for each session and
//! register only the publisher-pinned modules approved to own each interface.
mod access;
mod authority;
pub(crate) use access::Dependencies;
pub use authority::{CallAudit, CallStage, DeferredDelegation, Delegation, ParticipantAudit};
pub mod display;
#[cfg(any(windows, test))]
mod windows_pipe;
#[cfg(windows)]
use windows_pipe::TimedStream;
#[cfg(target_os = "linux")]
mod encoder;
mod extensions;
mod monitor;
#[cfg(target_os = "linux")]
pub mod processor;
mod settings;
pub use access::WorkerAccess;
#[cfg(target_os = "linux")]
pub use encoder::SignedEncoderProvider;
pub(crate) use extensions::ProcessingScope;
pub use extensions::{HookConfig, Participant, PlanLease, TopicConfig};
pub use monitor::SessionMonitor;
use vibeshine_sdk_security::session::Play;
pub use vibeshine_sdk_security::session::Scope as SessionScope;

use crate::permissions::{Activation, Deployment};
use crate::settings::{PeerSettings, WorkerSettings};
use crate::{Database, Error, PluginSettings, VerifiedModule, WorkerLaunch};
#[cfg(target_os = "linux")]
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::collections::{BTreeMap, VecDeque};
use std::io;
#[cfg(target_os = "linux")]
use std::io::{Read, Write};
use std::net::SocketAddr;
#[cfg(target_os = "linux")]
use std::os::{fd::OwnedFd, unix::net::UnixStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{LazyLock, Mutex, MutexGuard, TryLockError};
use std::thread;
use std::time::{Duration, Instant};
#[cfg(target_os = "linux")]
use vibeshine::PluginNetworkGrants;
use vibeshine::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog};
use vibeshine_sdk::interfaces::{
    Descriptor, InterfaceError, Requirement, Services, capture_observer, worker,
};
use vibeshine_sdk::logging::{Diagnostic, FailureAction, Logger, Warning};
use vibeshine_sdk::settings::peer;
use vibeshine_sdk::trace::{self, Outcome};
pub use vibeshine_sdk_sandbox::{EncoderDevice, WorkerAccount, peers::PeerGrant};
use vibeshine_sdk_security::{Access as Floor, CallChain};

const MAX_LAYERS_PER_OPERATION: usize = 8;
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
const CAPTURE_OBSERVER_START_TIMEOUT: Duration = Duration::from_millis(250);
const OBSERVER_DIAGNOSTIC_HISTORY: usize = 128;
const CAPTURE_DIAGNOSTIC_DRAIN: Duration = Duration::from_millis(25);

/// A validated observer diagnostic and its host-bound identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureObserverDiagnostic {
    pub owner: String,
    pub diagnostic: Diagnostic,
}

struct CaptureObserverLog {
    records: Mutex<VecDeque<CaptureObserverDiagnostic>>,
}

enum DiagnosticMessage {
    Record(Logger, Diagnostic),
    Flush(mpsc::Sender<()>),
}

type DiagnosticForwarder = mpsc::SyncSender<DiagnosticMessage>;

fn diagnostic_forwarder() -> Option<DiagnosticForwarder> {
    let (send, pending) = mpsc::sync_channel(OBSERVER_DIAGNOSTIC_HISTORY);
    thread::Builder::new()
        .name("capture-diagnostics".into())
        .spawn(move || {
            for message in pending {
                match message {
                    DiagnosticMessage::Record(downstream, diagnostic) => {
                        let _ = catch_unwind(AssertUnwindSafe(|| match diagnostic {
                            Diagnostic::Warning(warning) => downstream.record_warning(warning),
                            Diagnostic::Failure(failure) => downstream.record(failure),
                            Diagnostic::Log(record) => downstream.record_log(record),
                        }));
                    }
                    DiagnosticMessage::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        })
        .ok()
        .map(|_| send)
}

impl CaptureObserverLog {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            records: Mutex::new(VecDeque::new()),
        })
    }

    fn logger(
        self: &Arc<Self>,
        owner: String,
        downstream: Logger,
        forward: Option<DiagnosticForwarder>,
    ) -> Logger {
        let log = self.clone();
        let bound_owner = owner.clone();
        Logger::with_diagnostics(move |diagnostic| {
            {
                let mut records = log
                    .records
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if records.len() >= OBSERVER_DIAGNOSTIC_HISTORY {
                    records.pop_front();
                }
                records.push_back(CaptureObserverDiagnostic {
                    owner: owner.clone(),
                    diagnostic: diagnostic.clone(),
                });
            }
            if let Some(forward) = &forward {
                let _ = forward.try_send(DiagnosticMessage::Record(
                    downstream.forwarded(),
                    diagnostic.clone(),
                ));
            }
            Ok(())
        })
        .with_owner(&bound_owner)
    }

    fn recent(&self) -> Vec<CaptureObserverDiagnostic> {
        self.records
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .cloned()
            .collect()
    }
}

static OBSERVER_LOG: LazyLock<Arc<CaptureObserverLog>> = LazyLock::new(CaptureObserverLog::new);
static INTERFACE_LOG: LazyLock<Arc<CaptureObserverLog>> = LazyLock::new(CaptureObserverLog::new);
static CAPTURE_STDERR: LazyLock<Option<DiagnosticForwarder>> = LazyLock::new(diagnostic_forwarder);
// A failed exchange must not create a new potentially stuck sink thread. The
// queue and its worker are shared across retirements, while INTERFACE_LOG keeps
// the bounded local history even if the downstream sink stalls or queue fills.
static INTERFACE_FORWARDER: LazyLock<Option<DiagnosticForwarder>> =
    LazyLock::new(diagnostic_forwarder);

pub(crate) fn worker_outcome_logger(owner: &str, downstream: &Logger) -> Logger {
    INTERFACE_LOG.logger(
        owner.to_owned(),
        downstream.clone(),
        INTERFACE_FORWARDER.clone(),
    )
}

// Isolate a small number of caller-provided sinks while bounding the number of
// threads retained if sinks never return. Each lane has a bounded queue and
// every record is stored in OBSERVER_LOG before forwarding is attempted.
const CAPTURE_SINK_LANES: usize = 4;
static CAPTURE_SINK_FORWARDERS: LazyLock<[Option<DiagnosticForwarder>; CAPTURE_SINK_LANES]> =
    LazyLock::new(|| std::array::from_fn(|_| diagnostic_forwarder()));
static NEXT_CAPTURE_SINK: AtomicUsize = AtomicUsize::new(0);

/// Records validated capture diagnostics locally and forwards them on a bounded queue.
#[derive(Clone)]
pub struct CaptureDiagnostics {
    downstream: Option<Logger>,
    forward: Option<DiagnosticForwarder>,
}

impl CaptureDiagnostics {
    /// Share the host's stderr forwarder across capture sessions.
    pub fn stderr() -> Self {
        Self {
            downstream: None,
            forward: CAPTURE_STDERR.clone(),
        }
    }

    /// Forward to a caller-supplied sink on a bounded shared worker lane.
    pub fn with_sink(downstream: Logger) -> Self {
        let lane = NEXT_CAPTURE_SINK.fetch_add(1, Ordering::Relaxed) % CAPTURE_SINK_LANES;
        Self {
            downstream: Some(downstream),
            forward: CAPTURE_SINK_FORWARDERS[lane].clone(),
        }
    }

    pub fn logger(&self, owner: impl Into<String>) -> Logger {
        let owner = owner.into();
        let downstream = self
            .downstream
            .clone()
            .unwrap_or_else(|| crate::diagnostic_logger(&owner));
        OBSERVER_LOG.logger(owner, downstream, self.forward.clone())
    }

    /// Give queued records a bounded chance to reach stderr before CLI exit.
    pub fn flush(&self) {
        if let Some(forward) = &self.forward {
            let (done, flushed) = mpsc::channel();
            if forward.try_send(DiagnosticMessage::Flush(done)).is_ok() {
                let _ = flushed.recv_timeout(CAPTURE_DIAGNOSTIC_DRAIN);
            }
        }
    }
}

/// The bounded process-local capture and observer diagnostic history, oldest first.
pub fn recent_capture_observer_diagnostics() -> Vec<CaptureObserverDiagnostic> {
    OBSERVER_LOG.recent()
}

struct ProviderProcess {
    // Field drop order closes the RPC socket first, giving publish() EOF for cleanup.
    transport: TimedStream,
    worker: crate::module::backend::WorkerProcess,
}

/// A signed metadata observer for one host-owned Virtual Screen capture session.
pub struct CaptureObserver {
    connection: Option<ObserverConnection>,
    logger: Logger,
}

struct ObserverConnection {
    call: Option<vibeshine_sdk_security::Call>,
    trace: trace::Trace,
    // EOF gives the worker a chance to exit before retirement starts.
    transport: TimedStream,
    _retire: Sender<()>,
}

fn warn_observer_retired(logger: &Logger, error: &io::Error, explanation: Option<&Warning>) {
    let reason = explanation
        .map(|warning| {
            // Leave space for the host's retirement summary and effect in
            // the bounded SDK warning, including when the reason is UTF-8.
            let reason = warning.reason.trim();
            let end = reason.floor_char_boundary(256);
            if end == reason.len() {
                reason.to_owned()
            } else {
                format!("{}…", &reason[..end])
            }
        })
        .unwrap_or_else(|| {
            match error
                .get_ref()
                .and_then(|e| e.downcast_ref::<InterfaceError>())
            {
                Some(InterfaceError::ProviderFailed) => {
                    "The observer reported a failure without a more specific cause".into()
                }
                Some(reported) => reported.reason().to_owned(),
                None => match error.kind() {
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => {
                        "The capture notification exceeded its deadline".into()
                    }
                    io::ErrorKind::InvalidData => {
                        "The worker returned an invalid acknowledgement".into()
                    }
                    kind => format!("The capture notification exchange failed ({kind})"),
                },
            }
        });
    let mut warning = Warning::new(
        "Retired Virtual Screen capture observer", &reason,
        "This observer receives no more notifications for this session. Virtual Screen capture continues with the selected native source.",
    ).for_operation("virtual_screen.observe", FailureAction::Degrade);
    warning.audit_id = explanation.and_then(|warning| warning.audit_id);
    let _ = logger.record_warning(warning);
}

impl CaptureObserver {
    /// Deliver one notification within the caller's shared capture deadline.
    /// A failed exchange closes the channel and retires the worker in the background.
    pub fn observe(
        &mut self,
        observation: &capture_observer::Observation,
        deadline: Instant,
    ) -> io::Result<()> {
        let connection = self
            .connection
            .as_mut()
            .ok_or(io::ErrorKind::NotConnected)?;
        if connection
            .call
            .as_ref()
            .is_some_and(|call| !call.chain().active())
        {
            let error = io::Error::from(io::ErrorKind::PermissionDenied);
            warn_observer_retired(&self.logger, &error, None);
            self.connection.take();
            return Err(error);
        }
        let activity = connection.trace.action(
            "virtual_screen.observe",
            deadline.saturating_duration_since(Instant::now()),
        );
        let _scope = activity.enter();
        connection.transport.deadline = deadline;
        let mut explanation = None;
        let result = capture_observer::exchange_reported(&mut connection.transport, observation)
            .and_then(|reply| {
                if reply.result.is_ok() {
                    if connection.call.as_ref().is_some_and(|call| !call.chain().active()) {
                        return Err(io::ErrorKind::PermissionDenied.into());
                    }
                    connection.transport.remaining()?;
                }
                if let Err(violation) = reply.check() {
                    let effect = if reply.result.is_ok() {
                        "The acknowledgement was received. The observer remains available."
                    } else {
                        "The original notification error is preserved. The observer retires and capture continues."
                    };
                    vibeshine_sdk::outcome::report_violation(
                        &self.logger,
                        "virtual_screen.observe",
                        violation.0,
                        effect,
                    );
                } else if reply.result.is_err() {
                    explanation = reply.decision.explanation().cloned();
                }
                reply.result.map_err(io::Error::other)
            });
        if let Err(error) = &result {
            warn_observer_retired(&self.logger, error, explanation.as_ref());
            self.connection.take();
        }
        activity.result(&result);
        result
    }
}

#[cfg(target_os = "linux")]
struct TimedStream {
    socket: UnixStream,
    deadline: Instant,
}
#[cfg(target_os = "linux")]
impl TimedStream {
    fn new(socket: UnixStream, deadline: Instant) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        Ok(Self { socket, deadline })
    }

    fn remaining(&self) -> io::Result<Duration> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            Err(io::ErrorKind::TimedOut.into())
        } else {
            Ok(remaining)
        }
    }

    fn transfer(
        &self,
        interest: PollFlags,
        mut operation: impl FnMut(&UnixStream) -> io::Result<usize>,
    ) -> io::Result<usize> {
        loop {
            self.remaining()?;
            match operation(&self.socket) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => (),
                result => return result,
            }
            // Linux poll uses a timespec. A socket timeout can round a short
            // capture budget up to a scheduler tick.
            let timeout = Timespec::try_from(self.remaining()?).map_err(io::Error::other)?;
            match poll(&mut [PollFd::new(&self.socket, interest)], Some(&timeout)) {
                Ok(0) => return Err(io::ErrorKind::TimedOut.into()),
                Ok(_) | Err(rustix::io::Errno::INTR) => (),
                Err(error) => return Err(error.into()),
            }
        }
    }
}
#[cfg(target_os = "linux")]
impl Read for TimedStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.transfer(PollFlags::IN, |mut socket| socket.read(buf))
    }
}
#[cfg(target_os = "linux")]
impl Write for TimedStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.transfer(PollFlags::OUT, |mut socket| socket.write(buf))
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

struct Provider {
    settings: Option<PeerSettings>,
    requests: vibeshine::stream_layers::ServiceSlot,
    descriptor: Descriptor,
    owner: String,
    endpoint: Backend,
    layers: Vec<Layer>,
}

enum Backend {
    Signed(Box<Endpoint>),
    Builtin(Box<access::InterfaceLayer>),
}

struct Layer {
    owner: Option<String>,
    operations: Vec<String>,
    endpoint: Option<Endpoint>,
}

#[derive(Clone, Copy)]
enum Role {
    Provider,
    Layer,
}

struct Endpoint {
    session_scope: Option<SessionScope>,
    channel: Option<Arc<authority::Channel>>,
    activation: Option<Activation>,
    role: Role,
    process: Mutex<Option<ProviderProcess>>,
    owner: String,
    logger: Logger,
}

pub use vibeshine_sdk::privileges::Operation as Grant;

/// Per-package resources selected by the trusted session owner.
#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkerMedia {
    pub udp_peers: Vec<SocketAddr>,
    pub tcp_peers: Vec<SocketAddr>,
    /// Individually reviewable peers. Do not combine with the legacy lists.
    pub peers: Vec<PeerGrant>,
    pub encoder: Option<EncoderDevice>,
    /// A separately reviewable render node. No encoder stream is implied.
    pub gpu: Option<std::path::PathBuf>,
}

impl WorkerMedia {
    pub(crate) fn peer_operations(&self) -> Result<Vec<Grant>, Error> {
        if !self.peers.is_empty() && (!self.udp_peers.is_empty() || !self.tcp_peers.is_empty()) {
            return Err("cannot combine named network peers with legacy peer lists".into());
        }
        #[cfg(windows)]
        if !self.udp_peers.is_empty() || !self.tcp_peers.is_empty() {
            return Err("Windows workers require individually named network peers".into());
        }
        PeerGrant::operations(&self.peers)
    }

    #[cfg(target_os = "linux")]
    fn grants(&self) -> PluginNetworkGrants {
        let mut grants = PluginNetworkGrants::default();
        for &peer in &self.udp_peers {
            grants.allow_udp_connect(peer);
        }
        for &peer in &self.tcp_peers {
            grants.allow_tcp_connect(peer);
        }
        grants
    }
}

/// A single alias must identify the same resource at every hop. This also
/// applies to callers registered through the embedding API, without a graph file.
#[derive(Default)]
pub(crate) struct PeerBindings(BTreeMap<Grant, SocketAddr>);

impl PeerBindings {
    pub(crate) fn bind(&mut self, media: &WorkerMedia) -> Result<(), Error> {
        let bindings: Vec<_> = media
            .peer_operations()?
            .into_iter()
            .zip(media.peers.iter().map(|grant| grant.peer))
            .collect();
        if bindings
            .iter()
            .any(|(op, peer)| self.0.get(op).is_some_and(|bound| bound != peer))
        {
            return Err("conflicting network destinations for the same named operation".into());
        }
        let new = bindings
            .iter()
            .filter(|(op, _)| !self.0.contains_key(op))
            .count();
        if self.0.len() + new > 512 {
            return Err("too many named peer bindings in this session".into());
        }
        self.0.extend(bindings);
        Ok(())
    }
}

pub struct SessionInterfaces {
    account: WorkerAccount,
    network: NetworkHost,
    settings: Option<PluginSettings>,
    published: access::Published,
    routes: Arc<Routes>,
}

#[derive(Default)]
struct Routes {
    authority: authority::Authority,
    peers: Mutex<PeerBindings>,
    admin_operations: Vec<Grant>,
    display: Option<display::Broker>,
    extensions: extensions::Extensions,
    providers: BTreeMap<String, BTreeMap<u16, Provider>>,
}

impl SessionInterfaces {
    pub fn new(account: Option<WorkerAccount>) -> Result<Self, Error> {
        Ok(Self::from_selected_account(
            WorkerAccount::select(account)?,
            None,
        ))
    }

    /// Share the host's decision authority and audit recorder with isolated workers.
    pub fn with_network(
        account: Option<WorkerAccount>,
        network: NetworkHost,
    ) -> Result<Self, Error> {
        Ok(Self::from_selected_account(
            WorkerAccount::select(account)?,
            Some(network),
        ))
    }

    pub(crate) fn from_selected_account(
        account: WorkerAccount,
        network: Option<NetworkHost>,
    ) -> Self {
        let network = network.unwrap_or_else(|| {
            let audit = MemoryAuditRecorder::new(std::num::NonZeroUsize::new(1024).unwrap());
            NetworkHost::new(Arc::new(audit), Arc::new(StderrEmergencyLog))
        });
        Self {
            account,
            network,
            settings: None,
            published: Arc::default(),
            routes: Arc::default(),
        }
    }

    /// Let admitted providers, layers and observers publish and read their scoped settings.
    pub fn with_settings(mut self, settings: PluginSettings) -> Self {
        self.settings = Some(settings);
        self
    }

    /// The verified provider that owns a configured route, independent of
    /// the current layer. Only the trusted host can inspect this binding.
    pub fn provider_owner(&self, interface: &str, major: u16) -> Option<&str> {
        self.routes
            .providers
            .get(interface)?
            .get(&major)
            .map(|p| p.owner.as_str())
    }

    fn settings_for(
        &self,
        module: &VerifiedModule,
        logger: &Logger,
        activation: Option<&Activation>,
    ) -> Option<Arc<WorkerSettings>> {
        if activation.is_some_and(|a| !a.allows_worker("settings")) {
            return None;
        }
        self.settings
            .as_ref()?
            .grant(module)
            .inspect_err(|error| {
                let _ = logger.log_warning(
                    "Could not provision the settings channel",
                    &error.to_string(),
                    "The worker can continue with settings unavailable.",
                );
            })
            .ok()
    }

    fn private_state_for(
        &self,
        module: &VerifiedModule,
        activation: Option<&Activation>,
    ) -> Option<Arc<dyn vibeshine_sdk::state::StateStore>> {
        if module.private_defaults && activation.is_some_and(|a| a.allows_worker("state")) {
            Some(Arc::new(
                self.settings.as_ref()?.database().worker_store(module),
            ))
        } else {
            None
        }
    }

    /// The host selects both the verified executable and the ID/major it may
    /// publish. A worker's announcement cannot replace a registered provider.
    pub fn register(&mut self, module: &VerifiedModule, id: &str, major: u16) -> Result<(), Error> {
        self.register_with_media(module, id, major, &WorkerMedia::default())
    }

    pub fn register_with_media<'a>(
        &mut self,
        module: impl Into<WorkerLaunch<'a>>,
        id: &str,
        major: u16,
        media: &WorkerMedia,
    ) -> Result<(), Error> {
        self.register_with_access(module, id, major, media, &WorkerAccess::default())
    }

    /// Register a provider with its own outbound operation and state grants.
    pub fn register_with_access<'a>(
        &mut self,
        module: impl Into<WorkerLaunch<'a>>,
        id: &str,
        major: u16,
        media: &WorkerMedia,
        access: &WorkerAccess,
    ) -> Result<(), Error> {
        self.check_registration(id, major)?;
        let module = module
            .into()
            .resolve(self.settings.as_ref().map(PluginSettings::database))?;
        let resources = self.resources_with_access(
            module,
            media,
            access,
            format!("provider {id} v{major}"),
            self.plan_channels(id, major, None),
        )?;
        let settings = resources.settings.clone().map(PeerSettings::worker);
        let (descriptor, endpoint) = Self::launch(module, self.account, resources, Role::Provider)?;
        self.insert_provider(
            id,
            major,
            module.owner().into(),
            descriptor,
            Backend::Signed(Box::new(endpoint)),
            settings,
        )
    }

    fn check_registration(&mut self, id: &str, major: u16) -> Result<(), Error> {
        Requirement::new(id, major, 0).validate()?;
        if extensions::reserved(id, major) || display::reserved(id) {
            return Err("This interface is reserved for the session broker".into());
        }
        if self
            .configuring()?
            .providers
            .get(id)
            .is_some_and(|versions| versions.contains_key(&major))
        {
            return Err("interface already registered".into());
        }
        Ok(())
    }

    fn insert_provider(
        &mut self,
        id: &str,
        major: u16,
        owner: String,
        descriptor: Descriptor,
        endpoint: Backend,
        settings: Option<PeerSettings>,
    ) -> Result<(), Error> {
        if descriptor
            .operations
            .iter()
            .any(|op| op.starts_with(peer::PREFIX))
        {
            return Err("Settings operations are reserved for the host mediator".into());
        }
        if descriptor.id != id || descriptor.major != major {
            return Err("provider announcement differs from its approved interface".into());
        }
        self.configuring()?
            .providers
            .entry(id.into())
            .or_default()
            .insert(
                major,
                Provider {
                    settings,
                    requests: Default::default(),
                    descriptor,
                    endpoint,
                    owner,
                    layers: Vec::new(),
                },
            );
        Ok(())
    }

    /// Append a signed layer to the specified operations, outermost first.
    /// Only the host may choose the interface, operations and package identity.
    pub fn register_layer<'a>(
        &mut self,
        module: impl Into<WorkerLaunch<'a>>,
        interface: &str,
        major: u16,
        operations: &[String],
        media: &WorkerMedia,
    ) -> Result<(), Error> {
        self.start_layer(
            module.into(),
            interface,
            major,
            operations,
            (media, &WorkerAccess::default()),
            true,
        )
    }

    /// Reserve the configured operations even if the layer worker fails to start.
    /// Configuration and descriptor mismatches still fail registration.
    pub fn register_configured_layer(
        &mut self,
        launch: WorkerLaunch<'_>,
        interface: &str,
        major: u16,
        operations: &[String],
        media: &WorkerMedia,
    ) -> Result<(), Error> {
        self.register_layer_with_access(
            launch,
            interface,
            major,
            operations,
            media,
            &WorkerAccess::default(),
        )
    }

    /// Configure a required layer. An independent service call uses this
    /// layer's identity. Its single-use continuation keeps the original caller.
    pub fn register_layer_with_access<'a>(
        &mut self,
        launch: impl Into<WorkerLaunch<'a>>,
        interface: &str,
        major: u16,
        operations: &[String],
        media: &WorkerMedia,
        access: &WorkerAccess,
    ) -> Result<(), Error> {
        self.start_layer(
            launch.into(),
            interface,
            major,
            operations,
            (media, access),
            false,
        )
    }

    fn start_layer(
        &mut self,
        launch: WorkerLaunch<'_>,
        interface: &str,
        major: u16,
        operations: &[String],
        (media, access): (&WorkerMedia, &WorkerAccess),
        retryable: bool,
    ) -> Result<(), Error> {
        let module = launch.module();
        let db = self
            .settings
            .as_ref()
            .map(PluginSettings::database)
            .cloned();
        let account = self.account;
        let resources = self.resources_with_access(
            module,
            media,
            access,
            format!("layer {interface} v{major} {operations:?}"),
            self.plan_channels(interface, major, Some(operations)),
        );
        let provider = self
            .configuring()?
            .providers
            .get_mut(interface)
            .and_then(|versions| versions.get_mut(&major))
            .ok_or("a layer requires a registered interface provider")?;
        // Reserve the route before checking the driver or starting the worker.
        let slot = provider.reserve_layer(Some(module.owner()), operations, retryable)?;
        let resources = match resources {
            Ok(resources) => resources,
            Err(error) => {
                provider.warn_unavailable(
                    operations,
                    "The configured layer capabilities are invalid or lack approval",
                );
                if !retryable && crate::permissions::blocked(&error) {
                    return Ok(());
                }
                return Err(error);
            }
        };
        let start = launch
            .resolve(db.as_ref())
            .and_then(|module| Self::launch(module, account, resources, Role::Layer));
        let (descriptor, endpoint) = match start {
            Ok(started) => started,
            Err(error) => {
                let reason = match error.downcast_ref::<io::Error>().map(io::Error::kind) {
                    Some(io::ErrorKind::UnexpectedEof) => {
                        "The layer worker closed its startup channel before sending a complete announcement".into()
                    }
                    Some(io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                        "The layer worker did not announce its interface before the startup deadline".into()
                    }
                    Some(io::ErrorKind::InvalidData) => {
                        "The layer worker sent an invalid startup announcement".into()
                    }
                    Some(kind) => format!("The layer worker startup failed ({kind})"),
                    None => "The host could not prepare or start the layer worker".into(),
                };
                provider.warn_unavailable(operations, &reason);
                return if retryable { Err(error) } else { Ok(()) };
            }
        };
        if descriptor.id != interface
            || descriptor.major != major
            || descriptor.minor < provider.descriptor.minor
            || !operations
                .iter()
                .all(|op| descriptor.operations.contains(op))
        {
            let reason = "layer announcement differs from its approved interface or operations";
            provider.warn_unavailable(operations, reason);
            return Err(reason.into());
        }
        provider.layers[slot].endpoint = Some(endpoint);
        Ok(())
    }

    /// Reserve the configured operations of a layer that failed driver preflight.
    pub fn mark_layer_unavailable(
        &mut self,
        interface: &str,
        major: u16,
        operations: &[String],
    ) -> Result<(), Error> {
        let provider = self
            .configuring()?
            .providers
            .get_mut(interface)
            .and_then(|versions| versions.get_mut(&major))
            .ok_or("a layer requires a registered interface provider")?;
        provider.reserve_layer(None, operations, false)?;
        provider.warn_unavailable(
            operations,
            "The host could not prepare this layer's driver dependencies",
        );
        Ok(())
    }

    fn launch(
        module: &VerifiedModule,
        account: WorkerAccount,
        resources: crate::module::backend::Resources<'_>,
        role: Role,
    ) -> Result<(Descriptor, Endpoint), Error> {
        let channel = resources.services.as_ref().map(|s| s.channel.clone());
        let (descriptor, process) =
            Self::launch_process(module, account, resources, role, CALL_TIMEOUT)?;
        Ok((
            descriptor,
            Endpoint {
                session_scope: module.session_scope.clone(),
                channel,
                activation: process.worker.activation(),
                role,
                process: Mutex::new(Some(process)),
                owner: module.owner().into(),
                logger: crate::diagnostic_logger(module.owner()),
            },
        ))
    }

    fn launch_process(
        module: &VerifiedModule,
        account: WorkerAccount,
        resources: crate::module::backend::Resources<'_>,
        role: Role,
        startup_timeout: Duration,
    ) -> Result<(Descriptor, ProviderProcess), Error> {
        let deadline = Instant::now() + startup_timeout;
        #[cfg(target_os = "linux")]
        let (transport, input, output) = {
            let (socket, endpoint) = UnixStream::pair()?;
            let transport = TimedStream::new(socket, deadline)?;
            let input = OwnedFd::from(endpoint.try_clone()?);
            let output = OwnedFd::from(endpoint);
            (
                transport,
                std::process::Stdio::from(input),
                std::process::Stdio::from(output),
            )
        };
        #[cfg(windows)]
        let (transport, input, output) = TimedStream::pair(deadline)?;
        let scoped = resources.services.is_some();
        let worker = crate::module::backend::spawn(module, account, resources, input, output)?;
        let mut process = ProviderProcess { worker, transport };
        let startup = process.worker.trace.action(
            "worker.initialize",
            deadline.saturating_duration_since(Instant::now()),
        );
        let _scope = startup.enter();
        let descriptor = match (role, scoped) {
            (Role::Provider, true) => worker::read_scoped_descriptor(&mut process.transport),
            (Role::Layer, true) => worker::read_scoped_layer_descriptor(&mut process.transport),
            (Role::Provider, false) => worker::read_descriptor(&mut process.transport),
            (Role::Layer, false) => worker::read_layer_descriptor(&mut process.transport),
        }
        .inspect_err(|error| {
            if error.kind() == io::ErrorKind::Unsupported {
                let logger = crate::diagnostic_logger(module.owner());
                let _ = logger.log_warning(
                    "Incompatible plugin protocol",
                    "This binary uses an older or unknown worker interface.",
                    "Rebuild the plugin with the current SDK. The host can select another provider.",
                );
            }
        })?;
        process.transport.remaining()?;
        process.worker.confirm();
        startup.finish(Outcome::Completed);
        Ok((descriptor, process))
    }

    /// Start an explicitly approved observer with its own settings capability when
    /// configured. The worker receives only capture notifications and settings.
    /// Observers are addressed by their returned handles, outside the worker registry.
    pub fn launch_capture_observer<'a>(
        &self,
        module: impl Into<WorkerLaunch<'a>>,
    ) -> Result<CaptureObserver, Error> {
        self.launch_capture_observer_with_diagnostics(module, &CaptureDiagnostics::stderr())
    }

    /// Use the capture session's diagnostics for this worker's startup and retirement warnings.
    pub fn launch_capture_observer_with_diagnostics<'a>(
        &self,
        module: impl Into<WorkerLaunch<'a>>,
        diagnostics: &CaptureDiagnostics,
    ) -> Result<CaptureObserver, Error> {
        let launch = module.into();
        let logger = diagnostics.logger(launch.module().owner());
        let module = launch.resolve_with_logger(
            self.settings.as_ref().map(PluginSettings::database),
            &logger,
        )?;
        let activation = Deployment::new("capture metadata observer", self.account)
            .channel("settings", self.settings.is_some())
            .requiring("observe")
            .authorize(module, self.settings.as_ref().map(PluginSettings::database))?;
        let call = activation
            .as_ref()
            .map(|a| self.media_call(a, "observe"))
            .transpose()?;
        let (descriptor, process) = Self::launch_process(
            module,
            self.account,
            crate::module::backend::Resources {
                settings: self.settings_for(module, &logger, activation.as_ref()),
                state: self.private_state_for(module, activation.as_ref()),
                activation: activation.clone(),
                observer_error_replies: true,
                ..Default::default()
            },
            Role::Provider,
            CAPTURE_OBSERVER_START_TIMEOUT,
        )?;
        if descriptor.id != capture_observer::INTERFACE
            || descriptor.major != capture_observer::MAJOR
            || descriptor.operations != [capture_observer::OPERATION]
        {
            return Err("worker did not announce the approved capture observer interface".into());
        }
        let (retire, closing) = mpsc::channel();
        // The capture thread only closes the IPC channel. A stalled worker's
        // grace period and reaping run outside the frame and session teardown paths.
        let ProviderProcess { transport, worker } = process;
        let trace = worker.trace.clone();
        thread::Builder::new()
            .name("capture-observer-retire".into())
            .spawn(move || {
                let _ = closing.recv();
                drop(worker);
            })?;
        Ok(CaptureObserver {
            connection: Some(ObserverConnection {
                call,
                trace,
                transport,
                _retire: retire,
            }),
            logger,
        })
    }

    /// Bind the caller from the same signed image we launch. All calls use
    /// this session's registry and the host's grants throughout that run.
    pub fn run_consumer(
        &self,
        db: &Database,
        module: &VerifiedModule,
        grants: &[Grant],
    ) -> Result<(), Error> {
        self.run_consumer_with_media(db, module, grants, &WorkerMedia::default())
    }

    fn resources<'a>(
        &self,
        module: &VerifiedModule,
        media: &'a WorkerMedia,
        activation: Option<Activation>,
    ) -> Result<crate::module::backend::Resources<'a>, Error> {
        if !media.peers.is_empty() {
            self.routes
                .peers
                .lock()
                .map_err(|_| "named peer registry unavailable")?
                .bind(media)?;
        }
        Ok(crate::module::backend::Resources {
            #[cfg(target_os = "linux")]
            network: (!module.native_registration() && media.peers.is_empty())
                .then(|| self.network.plugin_network(module.owner(), media.grants())),
            peers: (!media.peers.is_empty())
                .then(|| (self.network.clone(), media.peers.as_slice())),
            encoder: media.encoder.as_ref(),
            gpu: media.gpu.as_deref(),
            state: self.private_state_for(module, activation.as_ref()),
            settings: self.settings_for(
                module,
                &crate::diagnostic_logger(module.owner()),
                activation.as_ref(),
            ),
            activation,
            ..Default::default()
        })
    }

    pub fn run_consumer_with_media<'a>(
        &self,
        db: &Database,
        module: impl Into<WorkerLaunch<'a>>,
        grants: &[Grant],
        media: &WorkerMedia,
    ) -> Result<(), Error> {
        access::validate(grants)?;
        let module = module.into().resolve(Some(db))?;
        let activation = Deployment::new("interface consumer", self.account)
            .services(grants)
            .display(self.routes.display.as_ref().map(|b| &b.target))
            .media(media)
            .channel("state", true)
            .channel("settings", true)
            .authorize(module, Some(db))?;
        self.activate();
        crate::module::backend::run(
            module,
            db,
            None,
            Some(&Access {
                play: None,
                chain: CallChain::start(authority::principal(
                    module.owner(),
                    grants,
                    activation.as_ref(),
                )),
                display: Some(&display::Connection::default()),
                activation: activation.as_ref(),
                request_deadline: None,
                routes: &self.routes,
                caller: module.owner(),
                grants,
            }),
            self.account,
            self.resources(module, media, activation.clone())?,
            activation.clone(),
        )
    }
}

struct Access<'a> {
    play: Option<Play<'a>>,
    chain: CallChain,
    display: Option<&'a display::Connection>,
    activation: Option<&'a Activation>,
    // Only a top-level host request can wait for a slot. Nested worker
    // calls must immediately report a busy provider to avoid cycles.
    request_deadline: Option<Instant>,
    routes: &'a Routes,
    caller: &'a str,
    grants: &'a [Grant],
}
impl Access<'_> {
    fn authority(&self) -> vibeshine_sdk_security::Caller<'_> {
        match self.activation {
            Some(activation) => vibeshine_sdk_security::Caller::Reviewed(activation.mediator()),
            None => vibeshine_sdk_security::Caller::Configured,
        }
    }

    fn allowed(&self, interface: &Requirement, operation: Option<&str>) -> bool {
        if !self
            .authority()
            .permits_service(self.caller, self.grants, interface, operation)
        {
            return false;
        }
        operation.is_none_or(|op| {
            let floor = if display::reserved(&interface.id) || self.routes.admin(interface, op) {
                Floor::Admin
            } else {
                Floor::Ordinary
            };
            self.permits_effect(interface, op, floor)
        })
    }
    fn provider(
        &self,
        interface: &Requirement,
        operation: Option<&str>,
    ) -> Result<&Provider, InterfaceError> {
        interface.validate()?;
        if !self.allowed(interface, operation) {
            return Err(InterfaceError::Denied);
        }
        let versions = self
            .routes
            .providers
            .get(&interface.id)
            .ok_or(InterfaceError::MissingProvider)?;
        let provider = versions
            .get(&interface.major)
            .filter(|p| p.descriptor.minor >= interface.min_minor)
            .ok_or(InterfaceError::IncompatibleVersion)?;
        if matches!(&provider.endpoint,Backend::Signed(endpoint) if !endpoint.active()) {
            return Err(InterfaceError::Unavailable);
        }
        if operation.is_some_and(|name| !provider.descriptor.operations.iter().any(|op| op == name))
        {
            return Err(InterfaceError::UnknownOperation);
        }
        if operation.is_some_and(|op| provider.missing_layer(op)) {
            return Err(InterfaceError::Unavailable);
        }
        Ok(provider)
    }
}
impl Services for Access<'_> {
    fn resolve(&self, interface: &Requirement) -> Result<Descriptor, InterfaceError> {
        if display::reserved(&interface.id) {
            return self.resolve_display(interface);
        }
        if extensions::reserved(&interface.id, interface.major) {
            return self.resolve_extension(interface);
        }
        let provider = self.provider(interface, None)?;
        let mut result = provider.descriptor.clone();
        result
            .operations
            .retain(|op| self.allowed(interface, Some(op)));
        let edits = self.visible_edits(provider, interface);
        if result.operations.is_empty() && edits.is_empty() {
            return Err(InterfaceError::Denied);
        }
        if !result.operations.is_empty() {
            result.operations.retain(|op| !provider.missing_layer(op));
            if result.operations.is_empty() && edits.is_empty() {
                return Err(InterfaceError::Unavailable);
            }
        }
        result.operations.extend(edits);
        result.validate()?;
        Ok(result)
    }

    fn invoke(
        &self,
        interface: &Requirement,
        operation: &str,
        payload: &str,
    ) -> Result<String, InterfaceError> {
        self.invoke_reported(interface, operation, payload)?.result
    }

    fn invoke_reported(
        &self,
        interface: &Requirement,
        operation: &str,
        payload: &str,
    ) -> vibeshine_sdk::interfaces::ReportedCall<String> {
        self.invoke_by(
            interface,
            operation,
            payload,
            Instant::now() + CALL_TIMEOUT,
            None,
        )
    }
}

impl Access<'_> {
    fn invoke_by(
        &self,
        interface: &Requirement,
        operation: &str,
        payload: &str,
        deadline: Instant,
        plan: Option<&str>,
    ) -> vibeshine_sdk::interfaces::ReportedCall<String> {
        interface.validate_call(operation, payload)?;
        let deadline = self
            .chain
            .deadline()
            .map_or(deadline, |end| end.min(deadline));
        if display::reserved(&interface.id) {
            return self.invoke_display(interface, operation, payload, deadline);
        }
        if extensions::reserved(&interface.id, interface.major) {
            return self.extend(interface, operation, payload);
        }
        if operation.starts_with(peer::PREFIX) {
            return self.edit_setting(interface, operation, payload);
        }
        let provider = self.provider(interface, Some(operation))?;
        // Session-only endpoints never receive direct service calls,
        // including a request carrying worker-supplied stream metadata.
        if plan.is_none() && provider.session_scoped(operation) {
            return Err(InterfaceError::Denied);
        }
        // Check every applicable layer before waiting for the provider.
        // A layer can synthesize the result without entering the provider.
        let lease = plan
            .map(|channel| {
                provider
                    .plan_lease(
                        operation,
                        channel,
                        self.play,
                        &self.routes.extensions.processing,
                    )
                    .ok_or(InterfaceError::Denied)
            })
            .transpose()?;
        let mut deadline = deadline;
        let _permit = if let Some(limit) = self.request_deadline {
            deadline = deadline.min(limit);
            Some(
                provider
                    .requests
                    .wait_until(deadline)
                    .map_err(|_| InterfaceError::Busy)?,
            )
        } else {
            None
        };
        // A grant can be revoked while this call waits for its slot.
        let allowed = || {
            self.allowed(interface, Some(operation))
                && lease.as_ref().is_none_or(|lease| lease.active())
        };
        if !allowed() {
            return Err(InterfaceError::Denied);
        }
        let reply = provider.dispatch(
            &provider.layers,
            self,
            &self.chain,
            operation,
            payload.into(),
            deadline,
        )?;
        // The provider or an intercepting layer may have waited on another
        // service. Discard its contribution if any approval was withdrawn.
        if !allowed()
            || provider.missing_layer(operation)
            || matches!(&provider.endpoint, Backend::Signed(target) if !target.active())
        {
            return Err(InterfaceError::Denied);
        }
        Ok(reply)
    }
}

impl Provider {
    fn missing_layer(&self, operation: &str) -> bool {
        self.layers.iter().any(|layer| {
            layer.endpoint.as_ref().is_none_or(|e| !e.active())
                && layer.operations.iter().any(|op| op == operation)
        })
    }

    fn warn_unavailable(&self, operations: &[String], reason: &str) {
        let logger = crate::diagnostic_logger("interface host");
        for op in operations {
            let _ = logger.log_warning(
                &format!("Configured layer is unavailable for {} v{} {op}", self.descriptor.id, self.descriptor.major),
                reason,
                "Calls to this operation are unavailable while its required layer is missing. Other operations keep their configured routes.",
            );
        }
    }

    fn reserve_layer(
        &mut self,
        owner: Option<&str>,
        operations: &[String],
        retryable: bool,
    ) -> Result<usize, Error> {
        if owner == Some(&self.owner) {
            return Err("a provider cannot layer its own interface".into());
        }
        if operations.is_empty() || operations.len() > self.descriptor.operations.len() {
            return Err("a layer requires a nonempty subset of the provider operations".into());
        }
        for (index, op) in operations.iter().enumerate() {
            if !self.descriptor.operations.contains(op) || operations[..index].contains(op) {
                return Err("unknown or duplicate layer operation".into());
            }
        }
        if owner.is_some()
            && let Some((index, layer)) = self.layers.iter().enumerate().find(|(_, layer)| {
                layer.owner.as_deref() == owner
                    && operations.iter().any(|op| layer.operations.contains(op))
            })
        {
            if retryable
                && layer.endpoint.is_none()
                && operations.len() == layer.operations.len()
                && operations.iter().all(|op| layer.operations.contains(op))
            {
                return Ok(index);
            }
            return Err("layer already registered for this operation".into());
        }
        if operations.iter().any(|op| {
            self.layers
                .iter()
                .filter(|layer| layer.operations.contains(op))
                .count()
                >= MAX_LAYERS_PER_OPERATION
        }) {
            return Err("operation already has eight layers".into());
        }
        let index = self.layers.len();
        self.layers.push(Layer {
            owner: owner.map(str::to_owned),
            operations: operations.to_vec(),
            endpoint: None,
        });
        Ok(index)
    }

    fn dispatch(
        &self,
        layers: &[Layer],
        access: &Access<'_>,
        chain: &CallChain,
        operation: &str,
        payload: String,
        deadline: Instant,
    ) -> Result<worker::Reply, InterfaceError> {
        if Instant::now() >= deadline {
            return Err(InterfaceError::Unavailable);
        }
        if !chain.active() || (chain.is_deferred() && !chain.refresh()) {
            return Err(InterfaceError::Denied);
        }
        let entry = Grant {
            interface: self.descriptor.id.clone(),
            major: self.descriptor.major,
            operation: operation.into(),
        };
        let request = worker::Invocation {
            caller: access.caller.into(),
            operation: operation.into(),
            payload,
        };
        let Some(index) = layers
            .iter()
            .position(|layer| layer.operations.contains(&request.operation))
        else {
            return match &self.endpoint {
                Backend::Signed(endpoint) => {
                    if chain.is_deferred()
                        && !endpoint
                            .activation
                            .as_ref()
                            .is_some_and(Activation::refresh)
                    {
                        return Err(InterfaceError::Denied);
                    }
                    let bound = endpoint
                        .channel
                        .as_ref()
                        .map(|channel| channel.bind(access.routes, chain, &entry, deadline, true))
                        .transpose()?;
                    let reply =
                        endpoint.exchange(&self.descriptor, operation, deadline, |stream| {
                            worker::exchange_scoped(
                                stream,
                                request,
                                bound.as_ref().map(|b| b.key()),
                            )
                            .map(Ok)
                        })?;
                    // Only a confirmed, fulfilled direct reply releases staged work.
                    // Dropping a failed, withdrawn or timed-out exchange cancels it.
                    if let Some(bound) = bound
                        && reply.result.is_ok()
                        && reply.decision.disposition()
                            == vibeshine_sdk::outcome::Disposition::Fulfilled
                        && chain.active()
                        && endpoint.active()
                    {
                        bound.complete();
                    }
                    Ok(reply)
                }
                Backend::Builtin(layer) => {
                    let bound = layer
                        .channel
                        .bind(access.routes, chain, &entry, deadline, true)?;
                    layer.invoke(request, Some(bound.key()), deadline)
                }
            };
        };
        let Some(endpoint) = layers[index].endpoint.as_ref() else {
            return Err(InterfaceError::Unavailable);
        };
        if chain.is_deferred()
            && !endpoint
                .activation
                .as_ref()
                .is_some_and(Activation::refresh)
        {
            return Err(InterfaceError::Denied);
        }
        // A layer without outbound RPC still constrains downstream effects.
        let unbound;
        let parent = endpoint
            .channel
            .as_ref()
            .map(|channel| channel.bind(access.routes, chain, &entry, deadline, false))
            .transpose()?;
        let path = if let Some(bound) = &parent {
            bound.chain()
        } else {
            unbound = chain.enter(
                &entry,
                authority::principal(&endpoint.owner, &[], endpoint.activation.as_ref()),
                Some(deadline),
            )?;
            unbound.chain()
        };
        endpoint.exchange(&self.descriptor, operation, deadline, |stream| {
            worker::layer::exchange_scoped(
                stream,
                request,
                parent.as_ref().map(|b| b.key()),
                |payload| {
                    trace::stage("continuation.start");
                    let result = if endpoint.active() {
                        self.dispatch(
                            &layers[index + 1..],
                            access,
                            path,
                            operation,
                            payload,
                            deadline,
                        )
                    } else {
                        Err(InterfaceError::Unavailable)
                    };
                    trace::stage("continuation.complete");
                    result
                },
            )
        })
    }
}

impl Endpoint {
    fn active(&self) -> bool {
        self.activation.as_ref().is_none_or(Activation::active)
    }
    fn exchange(
        &self,
        interface: &Descriptor,
        operation: &str,
        deadline: Instant,
        exchange: impl FnOnce(&mut TimedStream) -> io::Result<Result<worker::Reply, InterfaceError>>,
    ) -> Result<worker::Reply, InterfaceError> {
        let mut slot = match self.process.try_lock() {
            Ok(slot) => slot,
            Err(TryLockError::WouldBlock) => return Err(InterfaceError::Busy),
            Err(TryLockError::Poisoned(_)) => return Err(InterfaceError::Unavailable),
        };
        let Some(process) = slot.as_mut() else {
            return Err(InterfaceError::Unavailable);
        };
        if !self.active() || Instant::now() >= deadline {
            return Err(InterfaceError::Unavailable);
        }
        let activity = process.worker.trace.action(
            operation,
            deadline.saturating_duration_since(Instant::now()),
        );
        let _scope = activity.enter();
        process.transport.deadline = deadline;
        match exchange(&mut process.transport) {
            Ok(_) if !self.active() => {
                activity.finish(Outcome::Failed);
                Err(InterfaceError::Denied)
            }
            Ok(reply) => {
                activity.finish(if reply.as_ref().is_ok_and(|reply| reply.result.is_ok()) {
                    Outcome::Completed
                } else {
                    Outcome::Failed
                });
                reply
            }
            Err(error)
                if error
                    .get_ref()
                    .is_some_and(|e| e.is::<vibeshine_sdk::outcome::Violation>()) =>
            {
                drop(slot);
                let logger = worker_outcome_logger(&self.owner, &self.logger);
                vibeshine_sdk::outcome::report_violation(
                    &logger,
                    operation,
                    &error.to_string(),
                    "The host cannot confirm this call. Other calls may still use this worker.",
                );
                activity.finish(Outcome::Failed);
                Err(InterfaceError::ProviderFailed)
            }
            Err(error) => {
                let outcome = if error.kind() == io::ErrorKind::TimedOut {
                    Outcome::TimedOut
                } else {
                    Outcome::Failed
                };
                self.retire_failed_exchange(slot, interface, operation, &error);
                activity.finish(outcome);
                Err(InterfaceError::Unavailable)
            }
        }
    }

    fn retire_failed_exchange(
        &self,
        mut slot: MutexGuard<'_, Option<ProviderProcess>>,
        interface: &Descriptor,
        operation: &str,
        error: &io::Error,
    ) {
        let deadline = Instant::now() + vibeshine::plugin_cleanup::CLEANUP_GRACE;
        // A late reply must never be reused. Close intake and RPC before reporting
        // the transition so other callers can see the endpoint is unavailable.
        let ProviderProcess {
            transport,
            mut worker,
        } = slot.take().expect("the failed exchange owns this worker");
        drop(slot);
        drop(transport);
        let (name, outcome) = match self.role {
            Role::Provider => (
                "provider",
                "This provider is unavailable for the rest of the session. The host will not replay the call.",
            ),
            Role::Layer => (
                "layer",
                "This layer is unavailable for the rest of the session. The host will not bypass it or replay the call.",
            ),
        };
        let reason = match error.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => {
                format!("The {name} exchange timed out")
            }
            io::ErrorKind::UnexpectedEof => {
                format!("The {name} closed the channel before a complete reply arrived")
            }
            io::ErrorKind::InvalidData => format!("The {name} returned an invalid reply frame"),
            kind => format!("The {name} exchange failed ({kind})"),
        };
        let warning = format!(
            "Lost interface {} v{} during {operation}",
            interface.id, interface.major
        );
        let forward = INTERFACE_FORWARDER.clone();
        let logger = INTERFACE_LOG.logger(self.owner.clone(), self.logger.clone(), forward.clone());
        let _ = logger.record_warning(
            Warning::new(&warning, &reason, outcome)
                .for_operation("interface.retire", FailureAction::Degrade),
        );
        worker.retire_by(true, deadline);
        // Give a healthy sink time to finish before a short-lived host exits,
        // within the same budget as the worker retirement.
        if let Some(forward) = forward {
            let (done, flushed) = mpsc::channel();
            if forward.try_send(DiagnosticMessage::Flush(done)).is_ok() {
                let _ = flushed.recv_timeout(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(CAPTURE_DIAGNOSTIC_DRAIN),
                );
            }
        }
    }
}

#[cfg(test)]
mod peer_tests {
    use super::*;

    #[test]
    fn named_network_bindings_agree_across_participants_and_reject_ambiguous_lists() {
        use vibeshine_sdk::privileges::NetworkTransport;
        let mut bindings = PeerBindings::default();
        let mut media = WorkerMedia {
            peers: vec![PeerGrant {
                transport: NetworkTransport::Udp,
                name: "video".into(),
                peer: "127.0.0.1:4468".parse().unwrap(),
            }],
            ..Default::default()
        };
        bindings.bind(&media).unwrap();
        bindings.bind(&media).unwrap();
        media.peers[0].peer.set_port(4469);
        assert!(bindings.bind(&media).is_err());
        media.peers[0].transport = NetworkTransport::Tcp;
        bindings.bind(&media).unwrap();
        media.udp_peers.push("127.0.0.1:4468".parse().unwrap());
        assert!(bindings.bind(&media).is_err());
        media.peers.clear();
        #[cfg(target_os = "linux")]
        bindings.bind(&media).unwrap();
        #[cfg(windows)]
        {
            assert!(bindings.bind(&media).is_err());
            media.udp_peers.clear();
            media.tcp_peers.push("127.0.0.1:4468".parse().unwrap());
            assert!(bindings.bind(&media).is_err());
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn custom_capture_sinks_use_bounded_lanes_and_keep_owner_history() {
        let (entered, sink_entered) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let released = Arc::new(Mutex::new(released));
        let blocked = Logger::with_diagnostics(move |_| {
            let _ = entered.send(());
            let _ = released.lock().unwrap().recv();
            Ok(())
        });
        let first = CaptureDiagnostics::with_sink(blocked.clone());
        first
            .logger("capture-pool-blocked-first")
            .log_warning("Blocked", "Test cause", "Capture continues")
            .unwrap();
        sink_entered.recv_timeout(Duration::from_secs(1)).unwrap();

        // A different available lane can still deliver to its own sink.
        let (healthy_send, healthy_recv) = mpsc::channel();
        let healthy = CaptureDiagnostics::with_sink(Logger::with_diagnostics(move |event| {
            let _ = healthy_send.send(event.clone());
            Ok(())
        }));
        healthy
            .logger("capture-pool-healthy")
            .log_warning("Healthy", "Test cause", "Capture continues")
            .unwrap();
        let Diagnostic::Warning(warning) =
            healthy_recv.recv_timeout(Duration::from_secs(1)).unwrap()
        else {
            panic!("expected healthy warning");
        };
        assert_eq!(warning.warning, "Healthy");

        for index in 0..(CAPTURE_SINK_LANES * 2) {
            let owner = format!("capture-pool-repeat-{index}");
            CaptureDiagnostics::with_sink(blocked.clone())
                .logger(owner)
                .log_warning("Blocked", "Test cause", "Capture continues")
                .unwrap();
        }
        for _ in 1..CAPTURE_SINK_LANES {
            sink_entered.recv_timeout(Duration::from_secs(1)).unwrap();
        }
        assert!(
            sink_entered
                .recv_timeout(Duration::from_millis(50))
                .is_err(),
            "more than the bounded worker count entered the sink"
        );
        let records = recent_capture_observer_diagnostics();
        for index in 0..(CAPTURE_SINK_LANES * 2) {
            assert!(
                records
                    .iter()
                    .any(|record| record.owner == format!("capture-pool-repeat-{index}"))
            );
        }
        assert!(
            records
                .iter()
                .any(|record| record.owner == "capture-pool-healthy")
        );

        drop(release);
        for forward in CAPTURE_SINK_FORWARDERS.iter().flatten() {
            let (done, flushed) = mpsc::channel();
            assert!(forward.send(DiagnosticMessage::Flush(done)).is_ok());
            flushed.recv_timeout(Duration::from_secs(2)).unwrap();
        }
    }

    #[test]
    fn failed_interface_detaches_before_a_stalled_or_panicking_sink() {
        for panics in [false, true] {
            let (entered, sink_entered) = mpsc::channel();
            let (release, released) = mpsc::channel::<()>();
            let released = Mutex::new(released);
            let sink = Logger::with_diagnostics(move |_| {
                let _ = entered.send(());
                if panics {
                    panic!("test sink panic");
                }
                let _ = released.lock().unwrap().recv();
                Ok(())
            });
            let (socket, mut peer) = UnixStream::pair().unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            let transport = TimedStream::new(socket, deadline).unwrap();
            let child = std::process::Command::new("/bin/true").spawn().unwrap();
            let worker = crate::module::backend::WorkerProcess::test_child(child);
            let owner = format!("interface-retirement-test-{panics}");
            let endpoint = Arc::new(Endpoint {
                session_scope: None,
                channel: None,
                activation: None,
                role: Role::Provider,
                process: Mutex::new(Some(ProviderProcess { transport, worker })),
                owner: owner.clone(),
                logger: sink.clone(),
            });
            let caller = endpoint.clone();
            let (sent, returned) = mpsc::channel();
            let task = thread::spawn(move || {
                let descriptor = Descriptor {
                    id: "example.display".into(),
                    major: 1,
                    minor: 0,
                    client_crate: None,
                    operations: vec![],
                };
                let reply = caller.exchange(&descriptor, "create", deadline, |_| {
                    Err(io::ErrorKind::TimedOut.into())
                });
                sent.send(reply).unwrap();
            });
            sink_entered.recv_timeout(Duration::from_secs(1)).unwrap();
            peer.set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            assert_eq!(peer.read(&mut [0]).unwrap(), 0, "sink delayed RPC closure");
            assert!(
                endpoint.process.try_lock().unwrap().is_none(),
                "endpoint retained worker or was poisoned"
            );
            assert!(
                matches!(
                    returned.recv_timeout(Duration::from_millis(350)),
                    Ok(Err(InterfaceError::Unavailable))
                ),
                "sink delayed or replaced the interface result"
            );
            let record = INTERFACE_LOG
                .recent()
                .into_iter()
                .find(|record| record.owner == owner)
                .unwrap();
            let Diagnostic::Warning(warning) = record.diagnostic else {
                panic!("expected warning");
            };
            assert_eq!(warning.reason, "The provider exchange timed out");
            assert!(
                warning
                    .outcome
                    .contains("unavailable for the rest of the session")
            );
            if !panics {
                // A blocked sink must not start another forwarding thread for
                // each failed endpoint. Each retirement still records locally
                // and completes without waiting for the blocked sink.
                for index in 0..6 {
                    let (socket, _peer) = UnixStream::pair().unwrap();
                    let transport = TimedStream::new(socket, deadline).unwrap();
                    let child = std::process::Command::new("/bin/true").spawn().unwrap();
                    let worker = crate::module::backend::WorkerProcess::test_child(child);
                    let owner = format!("interface-retirement-repeat-{index}");
                    let endpoint = Endpoint {
                        session_scope: None,
                        channel: None,
                        activation: None,
                        role: Role::Provider,
                        process: Mutex::new(Some(ProviderProcess { transport, worker })),
                        owner: owner.clone(),
                        logger: sink.clone(),
                    };
                    let descriptor = Descriptor {
                        id: "example.display".into(),
                        major: 1,
                        minor: 0,
                        client_crate: None,
                        operations: vec![],
                    };
                    let started = Instant::now();
                    assert!(matches!(
                        endpoint.exchange(
                            &descriptor,
                            "create",
                            Instant::now() + Duration::from_secs(2),
                            |_| { Err(io::ErrorKind::TimedOut.into()) }
                        ),
                        Err(InterfaceError::Unavailable)
                    ));
                    assert!(started.elapsed() < Duration::from_millis(350));
                    assert!(endpoint.process.try_lock().unwrap().is_none());
                    assert!(
                        INTERFACE_LOG
                            .recent()
                            .iter()
                            .any(|record| record.owner == owner)
                    );
                }
                assert!(
                    sink_entered.try_recv().is_err(),
                    "a second sink thread was started"
                );
            }
            drop(release);
            task.join().unwrap();
            // Drain the shared worker before testing a panicking sink.
            if let Some(forward) = INTERFACE_FORWARDER.as_ref() {
                let (done, flushed) = mpsc::channel();
                assert!(forward.send(DiagnosticMessage::Flush(done)).is_ok());
                flushed.recv_timeout(Duration::from_secs(2)).unwrap();
            }
        }
    }

    #[test]
    fn observer_records_failure_before_retirement_with_a_stalled_sink() {
        let (socket, mut peer) = UnixStream::pair().unwrap();
        let (retire, closing) = mpsc::channel();
        let log = CaptureObserverLog::new();
        let peer_log = log.clone();
        let helper = thread::spawn(move || {
            let reason = "Fixture failure ⚠️ ".repeat(18);
            let mut length = [0; 4];
            peer.read_exact(&mut length).unwrap();
            let mut invocation = vec![0; u32::from_be_bytes(length) as usize];
            peer.read_exact(&mut invocation).unwrap();
            let reply = serde_json::to_vec(&worker::Reply {
                result: Err(InterfaceError::ProviderFailed),
                decision: vibeshine_sdk::outcome::Decision::explained(
                    &Logger::stderr("test observer"),
                    Warning::new("Observer failed", &reason, "The observation failed.")
                        .for_operation("observe", FailureAction::FailOperation)
                        .with_audit_id(19),
                ),
            })
            .unwrap();
            peer.write_all(&(reply.len() as u32).to_be_bytes()).unwrap();
            peer.write_all(&reply).unwrap();
            let mut byte = [0; 1];
            assert_eq!(peer.read(&mut byte).unwrap(), 0);
            let records = peer_log.recent();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].owner, "signed-test");
            let Diagnostic::Warning(warning) = &records[0].diagnostic else {
                panic!("expected a retirement warning");
            };
            assert!(warning.reason.starts_with("Fixture failure"));
            assert!(warning.reason.ends_with('…'));
            assert_eq!(warning.audit_id, Some(19));
            assert!(
                warning
                    .outcome
                    .contains("no more notifications for this session")
            );
            assert!(warning.outcome.contains("capture continues"));
            assert_eq!(warning.action, FailureAction::Degrade);
        });
        let (entered, sink_entered) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let released = Mutex::new(released);
        let downstream = Logger::with_diagnostics(move |_| {
            entered.send(()).unwrap();
            let _ = released.lock().unwrap().recv();
            Ok(())
        });
        let mut observer = CaptureObserver {
            connection: Some(ObserverConnection {
                call: None,
                trace: trace::Trace::default(),
                transport: TimedStream::new(socket, Instant::now() + Duration::from_secs(1))
                    .unwrap(),
                _retire: retire,
            }),
            logger: log.logger("signed-test".into(), downstream, diagnostic_forwarder()),
        };
        let observation = capture_observer::Observation {
            attempt: 1,
            source: capture_observer::Source {
                card: None,
                connector: 1,
            },
            event: capture_observer::Event::Before,
        };
        let (send, result) = mpsc::channel();
        let observe = thread::spawn(move || {
            let error = observer
                .observe(&observation, Instant::now() + Duration::from_secs(1))
                .unwrap_err();
            let subsequent = observer
                .observe(&observation, Instant::now() + Duration::from_secs(1))
                .unwrap_err();
            send.send((error, subsequent)).unwrap();
        });
        sink_entered.recv_timeout(Duration::from_secs(1)).unwrap();
        let returned = result.recv_timeout(Duration::from_secs(1));
        let retired = closing.try_recv();
        drop(release);
        let (error, subsequent) = returned.expect("a stalled sink held the observer channel");
        assert_eq!(
            error
                .get_ref()
                .and_then(|e| e.downcast_ref::<InterfaceError>()),
            Some(&InterfaceError::ProviderFailed)
        );
        assert!(matches!(retired, Err(mpsc::TryRecvError::Disconnected)));
        assert_eq!(subsequent.kind(), io::ErrorKind::NotConnected);
        observe.join().unwrap();
        helper.join().unwrap();
    }

    #[test]
    fn observer_diagnostics_remain_bounded_when_forwarding_stalls() {
        let log = CaptureObserverLog::new();
        let (entered, sink_entered) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let released = Mutex::new(released);
        let downstream = Logger::with_diagnostics(move |_| {
            let _ = entered.send(());
            let _ = released.lock().unwrap().recv();
            Ok(())
        });
        let logger = log.logger("observer-test".into(), downstream, diagnostic_forwarder());
        logger.log_warning("Warning 0", "Cause", "Outcome").unwrap();
        sink_entered.recv_timeout(Duration::from_secs(1)).unwrap();
        let (healthy_sent, healthy_received) = mpsc::channel();
        let healthy = log.logger(
            "healthy".into(),
            Logger::with_diagnostics(move |diagnostic| {
                healthy_sent.send(diagnostic.clone()).unwrap();
                Ok(())
            }),
            diagnostic_forwarder(),
        );
        healthy
            .log_warning("Healthy warning", "Cause", "Outcome")
            .unwrap();
        assert!(
            healthy_received
                .recv_timeout(Duration::from_secs(1))
                .is_ok()
        );
        for index in 1..=OBSERVER_DIAGNOSTIC_HISTORY {
            logger
                .log_warning(&format!("Warning {index}"), "Cause", "Outcome")
                .unwrap();
        }
        drop(release);
        let records = log.recent();
        assert_eq!(records.len(), OBSERVER_DIAGNOSTIC_HISTORY);
        assert_eq!(records[0].owner, "observer-test");
        let Diagnostic::Warning(first) = &records[0].diagnostic else {
            panic!("expected warning")
        };
        assert_eq!(first.warning, "Warning 1");
        let Diagnostic::Warning(last) = &records.last().unwrap().diagnostic else {
            panic!("expected warning")
        };
        assert_eq!(
            last.warning,
            format!("Warning {OBSERVER_DIAGNOSTIC_HISTORY}")
        );
    }

    fn display_session() -> (Requirement, SessionInterfaces) {
        let api = Requirement::new("example.display", 1, 0);
        let descriptor = Descriptor {
            id: api.id.clone(),
            major: 1,
            minor: 1,
            client_crate: Some("sample-client".into()),
            operations: vec!["create".into(), "release".into()],
        };
        let session = SessionInterfaces {
            settings: None,
            network: NetworkHost::new(
                Arc::new(MemoryAuditRecorder::new(32.try_into().unwrap())),
                Arc::new(StderrEmergencyLog),
            ),
            account: WorkerAccount {
                uid: 1000,
                gid: 1000,
            },
            published: Arc::default(),
            routes: Arc::new(Routes {
                providers: BTreeMap::from([(
                    api.id.clone(),
                    BTreeMap::from([(
                        1,
                        Provider {
                            settings: None,
                            requests: Default::default(),
                            descriptor,
                            owner: "test provider".into(),
                            layers: Vec::new(),
                            endpoint: Backend::Signed(Box::new(Endpoint {
                                session_scope: None,
                                channel: None,
                                activation: None,
                                role: Role::Provider,
                                process: Mutex::new(None),
                                owner: "test provider".into(),
                                logger: Logger::stderr("test provider"),
                            })),
                        },
                    )]),
                )]),
                ..Routes::default()
            }),
        };
        (api, session)
    }

    #[test]
    fn discovery_and_direct_calls_enforce_caller_grants_and_versions() {
        let (api, session) = display_session();
        let grant = |id: &str, major, operation: &str| Grant {
            interface: id.into(),
            major,
            operation: operation.into(),
        };
        let grants = &[
            grant(&api.id, 1, "create"),
            grant(&api.id, 1, "future"),
            grant(&api.id, 2, "create"),
            grant("example.missing", 1, "create"),
        ];
        let caller = Access {
            play: None,
            chain: CallChain::start(authority::principal("signed-caller", grants, None)),
            display: None,
            activation: None,
            request_deadline: None,
            routes: &session.routes,
            caller: "signed-caller",
            grants,
        };
        assert_eq!(caller.resolve(&api).unwrap().operations, ["create"]);
        assert_eq!(
            caller.invoke(&api, "release", "{}"),
            Err(InterfaceError::Denied)
        );
        assert_eq!(
            caller.invoke(&api, "future", "{}"),
            Err(InterfaceError::UnknownOperation)
        );
        assert_eq!(
            caller.invoke(&api, "create", "{}"),
            Err(InterfaceError::Unavailable)
        );
        for (id, major, minor, error) in [
            (&*api.id, 1, 2, InterfaceError::IncompatibleVersion),
            (&*api.id, 2, 0, InterfaceError::IncompatibleVersion),
            ("example.missing", 1, 0, InterfaceError::MissingProvider),
            ("example.private", 1, 0, InterfaceError::Denied),
        ] {
            let requirement = Requirement::new(id, major, minor);
            assert_eq!(caller.resolve(&requirement), Err(error));
            assert_eq!(caller.invoke(&requirement, "create", "null"), Err(error));
        }
        let Backend::Signed(endpoint) = &session.routes.providers[&api.id][&1].endpoint else {
            unreachable!()
        };
        let guard = endpoint.process.lock().unwrap();
        assert_eq!(
            caller.invoke(&api, "create", "{}"),
            Err(InterfaceError::Busy)
        );
        drop(guard);
    }

    #[test]
    fn embedded_driver_failure_reserves_only_the_required_route_on_retry() {
        use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
        use vibeshine_sdk::drivers::{DriverDependency, Requirement as DriverRequirement};

        let (api, mut session) = display_session();
        let key = SigningKey::from_bytes(&[17; 32]);
        let artifact = b"layer".to_vec();
        let signature = key.sign(&crate::signing_message("layer", &artifact).unwrap());
        let layer = VerifiedModule::verify(
            "layer",
            &key.verifying_key()
                .to_public_key_pem(Default::default())
                .unwrap(),
            artifact,
            &signature.to_bytes(),
        )
        .unwrap()
        .with_configured_drivers(vec![DriverDependency::new(
            "test.missing",
            DriverRequirement::Required,
        )])
        .unwrap();
        for _ in 0..2 {
            let error = session
                .register_layer(
                    &layer,
                    &api.id,
                    api.major,
                    &["create".into()],
                    &WorkerMedia::default(),
                )
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "worker has an unavailable required driver"
            );
        }
        let provider = &session.routes.providers[&api.id][&api.major];
        assert_eq!(provider.layers.len(), 1);
        let Backend::Signed(endpoint) = &provider.endpoint else {
            unreachable!()
        };
        let _busy = endpoint.process.lock().unwrap();
        let grants = ["create", "release"].map(|op| Grant {
            interface: api.id.clone(),
            major: api.major,
            operation: op.into(),
        });
        let caller = Access {
            play: None,
            chain: CallChain::start(authority::principal("test-consumer", &grants, None)),
            display: None,
            activation: None,
            request_deadline: None,
            routes: &session.routes,
            caller: "test-consumer",
            grants: &grants,
        };
        assert_eq!(caller.resolve(&api).unwrap().operations, ["release"]);
        assert_eq!(
            caller.invoke(&api, "create", "null"),
            Err(InterfaceError::Unavailable)
        );
        assert_eq!(
            caller.invoke(&api, "release", "null"),
            Err(InterfaceError::Busy)
        );
        let create_only = Access {
            grants: &grants[..1],
            ..caller
        };
        assert_eq!(create_only.resolve(&api), Err(InterfaceError::Unavailable));
        assert_eq!(
            create_only.invoke(&api, "release", "null"),
            Err(InterfaceError::Denied)
        );
    }

    #[test]
    fn slow_provider_writes_cannot_extend_a_call_deadline() {
        let (socket, mut peer) = UnixStream::pair().unwrap();
        let mut transport =
            TimedStream::new(socket, Instant::now() + Duration::from_millis(120)).unwrap();
        let producer = thread::spawn(move || {
            for _ in 0..50 {
                if peer.write_all(&[0]).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(15));
            }
        });
        let mut bytes = [0; 50];
        let error = transport.read_exact(&mut bytes).unwrap_err();
        assert!(matches!(
            error.kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        ));
        drop(transport);
        producer.join().unwrap();
    }
}
