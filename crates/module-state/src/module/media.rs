//! Worker-scoped outbound sockets. Retirement revokes only this worker's handles.
use crate::{Error, interfaces::Dependencies, permissions::Activation};
#[cfg(target_os = "linux")]
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    net::{self, AddressFamily, SocketFlags, SocketType, sockopt},
};
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpStream, UdpSocket},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use vibeshine::{NetworkHost, PluginNetwork, PluginNetworkGrants};
use vibeshine_sdk::{
    network::{Network, NetworkResult, Purpose, TcpConnection, UdpConnection},
    privileges::{NetworkTransport, Operation},
    rtsp::RtspServer,
};
use vibeshine_sdk_sandbox::{NetworkChannel, peers::PeerGrant};
use vibeshine_sdk_security::CallChain;

const TIMEOUT: Duration = Duration::from_secs(5);
const SLICE: Duration = Duration::from_millis(20);

#[derive(Default)]
struct State {
    activation: Option<Activation>,
    stopped: AtomicBool,
    sockets: Mutex<Vec<Socket>>,
}
enum Socket {
    Tcp(Weak<TcpStream>),
    Udp(Weak<UdpSocket>),
}
pub(super) struct Revocation(Arc<State>);
impl Revocation {
    pub(super) fn revoke(&self) -> Option<io::ErrorKind> {
        let sockets = {
            let mut sockets = self.0.sockets.lock().unwrap_or_else(|e| e.into_inner());
            self.0.stopped.store(true, Ordering::Release);
            std::mem::take(&mut *sockets)
        };
        let mut failure = None;
        for socket in sockets {
            let result = match socket {
                Socket::Tcp(socket) => socket
                    .upgrade()
                    .map(|socket| socket.shutdown(Shutdown::Both)),
                Socket::Udp(socket) => socket.upgrade().map(|socket| {
                    #[cfg(target_os = "linux")]
                    {
                        net::shutdown(&*socket, net::Shutdown::Both).map_err(io::Error::from)
                    }
                    #[cfg(windows)]
                    {
                        socket2::SockRef::from(&*socket).shutdown(Shutdown::Both)
                    }
                }),
            };
            if let Some(Err(error)) = result
                && error.kind() != io::ErrorKind::NotConnected
            {
                failure.get_or_insert(error.kind());
            }
        }
        failure
    }
}
impl State {
    fn check(&self) -> io::Result<()> {
        if self.stopped.load(Ordering::Acquire)
            || self
                .activation
                .as_ref()
                .is_some_and(|grant| !grant.active())
        {
            Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "worker media retired",
            ))
        } else {
            Ok(())
        }
    }
    fn register(&self, socket: Socket) -> io::Result<()> {
        let mut sockets = self.sockets.lock().unwrap_or_else(|e| e.into_inner());
        self.check()?;
        sockets.retain(|socket| match socket {
            Socket::Tcp(s) => s.strong_count() != 0,
            Socket::Udp(s) => s.strong_count() != 0,
        });
        sockets.push(socket);
        Ok(())
    }
}

// An immutable lease per socket, including the original invocation on
// serving connections. Checking it never consults the database on send.
struct Lease {
    state: Arc<State>,
    call: Option<CallChain>,
}

impl Lease {
    // Serving calls already refreshed the entire caller chain in
    // authorize_resource. Check standalone callers here before opening the
    // socket, leaving established send/receive paths entirely in memory.
    fn check_open(&self) -> io::Result<()> {
        self.check()?;
        if self.call.is_none() && self.state.activation.as_ref().is_some_and(|a| !a.refresh()) {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        self.check()
    }

    fn check(&self) -> io::Result<()> {
        self.state.check()?;
        if self.call.as_ref().is_some_and(|call| !call.active()) {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        Ok(())
    }

    // A single broker pipe serves all sockets. Never wait for a remote
    // response here. Recheck the original call before releasing any bytes.
    fn receive(&self, read: impl FnOnce() -> io::Result<usize>) -> io::Result<usize> {
        self.check()?;
        let result = read();
        self.check()?;
        result
    }

    #[cfg(target_os = "linux")]
    fn io<T>(&self, attempt: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        self.check()?;
        attempt()
    }

    // Winsock shutdown alone need not interrupt an outstanding blocking
    // operation. Never block in the socket, and renew neither the deadline
    // nor the original caller's authority while waiting for progress.
    #[cfg(windows)]
    fn io<T>(&self, mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.check()?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match attempt() {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(remaining.min(SLICE));
                }
                result => return result,
            }
        }
    }
}

// Poll in short slices so even an unresponsive route is cancelled promptly.
#[cfg(target_os = "linux")]
fn wait_connect(fd: &impl std::os::fd::AsFd, state: &Lease, deadline: Instant) -> io::Result<()> {
    loop {
        state.check()?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let wait = remaining.min(SLICE);
        let timeout = Timespec {
            tv_sec: wait.as_secs() as _,
            tv_nsec: wait.subsec_nanos() as _,
        };
        let mut fds = [PollFd::new(fd, PollFlags::OUT)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => continue,
            Ok(_) => return state.check(),
            Err(e) if e == rustix::io::Errno::INTR => continue,
            Err(e) => return Err(e.into()),
        }
    }
}

#[cfg(windows)]
fn wait_connect(poll: &mut mio::Poll, lease: &Lease, deadline: Instant) -> io::Result<()> {
    let mut events = mio::Events::with_capacity(1);
    loop {
        lease.check()?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match poll.poll(&mut events, Some(remaining.min(SLICE))) {
            Ok(()) if !events.is_empty() => return lease.check(),
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => (),
            Err(error) => return Err(error),
        }
    }
}

#[cfg(windows)]
fn connect(peer: SocketAddr, lease: &Lease) -> io::Result<TcpStream> {
    // Winsock can report a peer while the handshake is still pending. Wait
    // for completion before reading the socket error or issuing a sender.
    let mut poll = mio::Poll::new()?;
    let mut socket = mio::net::TcpStream::connect(peer)?;
    poll.registry()
        .register(&mut socket, mio::Token(0), mio::Interest::WRITABLE)?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        wait_connect(&mut poll, lease, deadline)?;
        if let Some(error) = socket.take_error()? {
            return Err(error);
        }
        match socket.peer_addr() {
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::NotConnected => continue,
            Err(error) => return Err(error),
        }
    }
    poll.registry().deregister(&mut socket)?;
    Ok(socket.into())
}

#[cfg(target_os = "linux")]
fn connect(peer: SocketAddr, lease: &Lease) -> io::Result<TcpStream> {
    let domain = if peer.is_ipv4() {
        AddressFamily::INET
    } else {
        AddressFamily::INET6
    };
    let fd = net::socket_with(
        domain,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )?;
    match net::connect(&fd, &peer) {
        Ok(()) => (),
        Err(e) if e == rustix::io::Errno::INPROGRESS => {
            wait_connect(&fd, lease, Instant::now() + TIMEOUT)?;
            lease.check()?;
            sockopt::socket_error(&fd)??;
        }
        Err(e) => return Err(e.into()),
    }
    let socket = TcpStream::from(fd);
    socket.set_nonblocking(false)?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    Ok(socket)
}

pub(super) struct WorkerNetwork {
    network: PluginNetwork,
    state: Arc<State>,
    scoped: Option<ScopedPeers>,
}

struct ScopedPeers {
    services: Arc<Dependencies>,
    peers: Vec<(NetworkTransport, SocketAddr, Operation)>,
    denied: PluginNetwork,
}
impl WorkerNetwork {
    pub(super) fn new(
        network: PluginNetwork,
        activation: Option<Activation>,
    ) -> (Self, Revocation) {
        let state = Arc::new(State {
            activation,
            ..State::default()
        });
        (
            Self {
                network,
                state: state.clone(),
                scoped: None,
            },
            Revocation(state),
        )
    }

    pub(super) fn named(
        host: &NetworkHost,
        owner: &str,
        activation: Activation,
        selected: Vec<PeerGrant>,
        services: Option<Arc<Dependencies>>,
    ) -> Result<NetworkChannel, Error> {
        let mut grants = PluginNetworkGrants::default();
        let mut peers = Vec::new();
        for grant in selected {
            let op = grant.transport.operation(&grant.name)?;
            match grant.transport {
                NetworkTransport::Udp => grants.allow_udp_connect(grant.peer),
                NetworkTransport::Tcp => grants.allow_tcp_connect(grant.peer),
            }
            peers.push((grant.transport, grant.peer, op));
        }
        let (mut network, revoke) = Self::new(host.plugin_network(owner, grants), Some(activation));
        network.scoped = services.map(|services| ScopedPeers {
            peers,
            services,
            denied: host.plugin_network(owner, PluginNetworkGrants::default()),
        });
        Ok(NetworkChannel {
            handler: Box::new(network),
            retire: Box::new(move || revoke.revoke()),
        })
    }

    fn authorize(&self, transport: NetworkTransport, peer: SocketAddr) -> (&PluginNetwork, Lease) {
        let mut lease = Lease {
            state: self.state.clone(),
            call: None,
        };
        if let Some(scoped) = &self.scoped {
            lease.call = scoped
                .peers
                .iter()
                .find(|(kind, address, _)| *kind == transport && *address == peer)
                .and_then(|(_, _, op)| scoped.services.authorize_resource(op));
            if lease.call.is_none() {
                // An empty capability lets the network authority produce the
                // ordinary denial and audit receipt, without opening a socket.
                return (&scoped.denied, lease);
            }
        }
        (&self.network, lease)
    }

    fn tcp(&self, peer: SocketAddr, lease: Lease) -> io::Result<Box<dyn TcpConnection>> {
        lease.check_open()?;
        let socket = Arc::new(connect(peer, &lease)?);
        self.state.register(Socket::Tcp(Arc::downgrade(&socket)))?;
        lease.check()?;
        Ok(Box::new(Tcp(socket, lease)))
    }
    fn udp(&self, peer: SocketAddr, lease: Lease) -> io::Result<Box<dyn UdpConnection>> {
        lease.check_open()?;
        let local = if peer.is_ipv4() {
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
        } else {
            SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
        };
        let socket = UdpSocket::bind(local)?;
        socket.connect(peer)?;
        #[cfg(target_os = "linux")]
        socket.set_write_timeout(Some(TIMEOUT))?;
        #[cfg(windows)]
        socket.set_nonblocking(true)?;
        let local = socket.local_addr()?;
        let socket = Arc::new(socket);
        self.state.register(Socket::Udp(Arc::downgrade(&socket)))?;
        lease.check()?;
        Ok(Box::new(Udp {
            socket,
            local,
            state: lease,
        }))
    }
}
impl Network for WorkerNetwork {
    fn connect_tcp(
        &self,
        peer: SocketAddr,
        purpose: &Purpose,
    ) -> NetworkResult<Box<dyn TcpConnection>> {
        let (network, lease) = self.authorize(NetworkTransport::Tcp, peer);
        network.connect_tcp_with(peer, purpose, || self.tcp(peer, lease))
    }
    fn connect_udp(
        &self,
        peer: SocketAddr,
        purpose: &Purpose,
    ) -> NetworkResult<Box<dyn UdpConnection>> {
        let (network, lease) = self.authorize(NetworkTransport::Udp, peer);
        network.connect_udp_with(peer, purpose, || self.udp(peer, lease))
    }
    fn serve_rtsp(
        &self,
        bind: SocketAddr,
        purpose: &Purpose,
    ) -> NetworkResult<Box<dyn RtspServer>> {
        self.network.serve_rtsp(bind, purpose)
    }
}
struct Tcp(Arc<TcpStream>, Lease);
impl Read for Tcp {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        #[cfg(target_os = "linux")]
        return self.1.receive(|| receive_now(&*self.0, b));
        #[cfg(windows)]
        self.1.receive(|| (&*self.0).read(b))
    }
}
impl Write for Tcp {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.1.io(|| (&*self.0).write(b))
    }
    fn flush(&mut self) -> io::Result<()> {
        self.1.io(|| (&*self.0).flush())
    }
}
struct Udp {
    state: Lease,
    socket: Arc<UdpSocket>,
    local: SocketAddr,
}
impl UdpConnection for Udp {
    fn local_addr(&self) -> SocketAddr {
        self.local
    }
    fn send(&self, bytes: &[u8]) -> io::Result<usize> {
        self.state.io(|| self.socket.send(bytes))
    }
    fn recv(&self, bytes: &mut [u8]) -> io::Result<usize> {
        #[cfg(target_os = "linux")]
        return self.state.receive(|| receive_now(&*self.socket, bytes));
        #[cfg(windows)]
        self.state.receive(|| self.socket.recv(bytes))
    }
}

// Keep Linux writes blocking with their existing timeout. DONTWAIT applies
// only to this read. Winsock connections are already nonblocking.
#[cfg(target_os = "linux")]
fn receive_now(socket: impl std::os::fd::AsFd, bytes: &mut [u8]) -> io::Result<usize> {
    Ok(net::recv(socket, bytes, net::RecvFlags::DONTWAIT)?.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, num::NonZeroUsize, sync::mpsc, thread};
    #[cfg(target_os = "linux")]
    use std::{os::unix::net::UnixStream, process::Command};
    use vibeshine::{MemoryAuditRecorder, NetworkHost, PluginNetworkGrants, StderrEmergencyLog};
    use vibeshine_sdk::network::NetworkError;

    fn harness(peer: SocketAddr, grant: bool) -> (WorkerNetwork, Revocation) {
        let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap()));
        let host = NetworkHost::new(audit, Arc::new(StderrEmergencyLog));
        let mut grants = PluginNetworkGrants::default();
        if grant {
            grants.allow_tcp_connect(peer);
        }
        WorkerNetwork::new(host.plugin_network("worker", grants), None)
    }

    #[test]
    fn new_socket_checks_cross_process_withdrawal_before_supervisor_tick() -> Result<(), Error> {
        use crate::{
            Database, VerifiedModule,
            interfaces::WorkerAccount,
            package_worker,
            permissions::{Action, Decision, Deployment, decide},
            signing_message,
        };
        use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};

        // The approval reader can leave SQLite sidecars after the writer exits.
        let dir = std::env::temp_dir().join(format!("peer-{}", getrandom::u64()?));
        std::fs::create_dir(&dir)?;
        let path = dir.join("peer.sqlite");
        let db = Database::open(&path)?;
        let key = SigningKey::from_bytes(&[55; 32]);
        let id = "example.network";
        let image = package_worker(
            vec![1],
            br#"{"version":2,"drivers":[],"privileges":{
            "required":[{"interface":"vibeshine.worker","major":1,"operation":"network"}]}}"#,
        )?;
        let sig = key.sign(&signing_message(id, &image)?);
        let module = VerifiedModule::verify(
            id,
            &key.verifying_key().to_public_key_pem(Default::default())?,
            image,
            &sig.to_bytes(),
        )?;
        let deployment = Deployment::new(
            "consumer",
            WorkerAccount::select(WorkerAccount::for_test())?,
        )
        .channel("network", true);
        let review = deployment.preview(&module, &db)?.unwrap();
        decide(
            &db,
            Decision {
                owner: review.owner,
                scope: review.scope,
                artifact: review.artifact,
                revision: review.revision,
                action: Action::Approve,
                optional: vec![],
                confirm_combinations: vec![],
            },
        )?;
        let activation = deployment.authorize(&module, Some(&db))?.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let peer = listener.local_addr()?;
        let (network, guard) =
            WorkerNetwork::new(harness(peer, true).0.network, Some(activation.clone()));
        let purpose = Purpose::new("stream video").unwrap();
        drop(network.connect_tcp(peer, &purpose)?);
        drop(listener.accept()?);
        // A different broker has replaced this generation. The local
        // process has not yet received an invalidation notification.
        rusqlite::Connection::open(&path)?
            .execute("UPDATE worker_permissions SET generation='replacement'", [])?;
        assert!(activation.active());
        assert!(
            matches!(network.connect_tcp(peer,&purpose),Err(NetworkError::Io {audit_id,..}) if audit_id != 0)
        );
        assert!(!activation.active());
        listener.set_nonblocking(true)?;
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        drop((network, guard, activation, db));
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn retirement_unblocks_tcp_write_without_affecting_another_worker() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        #[cfg(windows)]
        socket2::SockRef::from(&listener)
            .set_recv_buffer_size(8192)
            .unwrap();
        let peer = listener.local_addr().unwrap();
        let (network, revoke) = harness(peer, true);
        let (other, _other_revoke) = harness(peer, true);
        let purpose = Purpose::new("stream video").unwrap();
        let mut socket = network.connect_tcp(peer, &purpose).unwrap();
        let (_blocked_peer, _) = listener.accept().unwrap();
        let mut other_socket = other.connect_tcp(peer, &purpose).unwrap();
        let (mut other_peer, _) = listener.accept().unwrap();
        let (done, result) = mpsc::channel();
        let writer = thread::spawn(move || {
            // Match the bounded packets used by the SDK. A single oversized
            // write can be accepted into the Windows loopback queue at once.
            let chunk = [7; 32 * 1024];
            let _ = done.send((0..1024).try_for_each(|_| socket.write_all(&chunk)));
        });
        #[cfg(target_os = "linux")]
        let (mut worker, _worker_ipc) = {
            let mut worker =
                super::super::WorkerProcess::test_child(Command::new("/bin/true").spawn().unwrap());
            let (ipc, worker_ipc) = UnixStream::pair().unwrap();
            worker.test_media(ipc, writer, move || revoke.revoke());
            (worker, worker_ipc)
        };
        let early = result.recv_timeout(Duration::from_millis(150));
        assert!(
            matches!(early, Err(mpsc::RecvTimeoutError::Timeout)),
            "write must be blocked before retirement: {early:?}"
        );
        let started = Instant::now();
        #[cfg(target_os = "linux")]
        assert!(worker.retire(false).unwrap().success());
        #[cfg(windows)]
        assert_eq!(revoke.revoke(), None);
        assert!(
            result
                .recv_timeout(Duration::from_millis(250))
                .unwrap()
                .is_err()
        );
        assert!(started.elapsed() < Duration::from_millis(350));
        #[cfg(windows)]
        writer.join().unwrap();
        other_socket.write_all(b"ok").unwrap();
        let mut bytes = [0; 2];
        other_peer.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"ok");
    }

    #[test]
    fn pending_connect_wait_observes_retirement() {
        #[cfg(target_os = "linux")]
        let (full, _unread) = {
            let (mut full, unread) = UnixStream::pair().unwrap();
            full.set_nonblocking(true).unwrap();
            while full.write(&[0; 8192]).is_ok() {}
            (full, unread)
        };
        #[cfg(windows)]
        let mut pending = mio::Poll::new().unwrap();
        let state = Arc::new(State::default());
        let revoke = Revocation(state.clone());
        let (done, result) = mpsc::channel();
        thread::spawn(move || {
            let lease = Lease { state, call: None };
            #[cfg(target_os = "linux")]
            let waiting = wait_connect(&full, &lease, Instant::now() + TIMEOUT);
            #[cfg(windows)]
            let waiting = wait_connect(&mut pending, &lease, Instant::now() + TIMEOUT);
            let _ = done.send(waiting);
        });
        assert!(result.recv_timeout(Duration::from_millis(50)).is_err());
        assert_eq!(revoke.revoke(), None);
        assert_eq!(
            result
                .recv_timeout(Duration::from_millis(250))
                .unwrap()
                .unwrap_err()
                .kind(),
            io::ErrorKind::ConnectionAborted
        );
    }

    #[cfg(windows)]
    fn bound_socket() -> socket2::Socket {
        let socket =
            socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).unwrap();
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        socket.bind(&addr.into()).unwrap();
        socket.set_nonblocking(true).unwrap();
        socket
    }

    #[test]
    fn failed_connect_returns_audited_io_error() {
        #[cfg(target_os = "linux")]
        let (_fd, peer) = {
            let fd = net::socket(AddressFamily::INET, SocketType::STREAM, None).unwrap();
            net::bind(&fd, &SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
            let peer = SocketAddr::try_from(net::getsockname(&fd).unwrap()).unwrap();
            (fd, peer)
        };
        #[cfg(windows)]
        let reserved = bound_socket();
        #[cfg(windows)]
        let peer = reserved.local_addr().unwrap().as_socket().unwrap();
        let (network, _) = harness(peer, true);
        match network.connect_tcp(peer, &Purpose::new("stream video").unwrap()) {
            Err(NetworkError::Io { source, audit_id }) => {
                assert_eq!(source.kind(), io::ErrorKind::ConnectionRefused);
                assert_ne!(audit_id, 0);
            }
            _ => panic!("connection failure must retain its I/O audit ID"),
        }
    }

    #[test]
    fn udp_retirement_stops_a_sender_without_a_second_datagram() {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        receiver
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let peer = receiver.local_addr().unwrap();
        let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap()));
        let host = NetworkHost::new(audit, Arc::new(StderrEmergencyLog));
        let mut grants = PluginNetworkGrants::default();
        grants.allow_udp_connect(peer);
        let (network, revoke) = WorkerNetwork::new(host.plugin_network("worker", grants), None);
        let socket = network
            .connect_udp(peer, &Purpose::new("stream video").unwrap())
            .unwrap();
        assert_eq!(socket.send(b"ok").unwrap(), 2);
        let mut bytes = [0; 8];
        let (len, from) = receiver.recv_from(&mut bytes).unwrap();
        assert_eq!(&bytes[..len], b"ok");
        UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .send_to(b"other", from)
            .unwrap();
        assert_eq!(
            socket.recv(&mut bytes).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        receiver.send_to(b"reply", from).unwrap();
        assert_eq!(revoke.revoke(), None);
        assert_eq!(
            socket.recv(&mut bytes).unwrap_err().kind(),
            io::ErrorKind::ConnectionAborted
        );
        assert_eq!(
            socket.send(b"late").unwrap_err().kind(),
            io::ErrorKind::ConnectionAborted
        );
        receiver.set_nonblocking(true).unwrap();
        assert_eq!(
            receiver.recv(&mut bytes).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn retirement_preserves_accepted_bytes_and_grant_denial() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let peer = listener.local_addr().unwrap();
        let purpose = Purpose::new("stream video").unwrap();
        let (denied, _) = harness(peer, false);
        match denied.connect_tcp(peer, &purpose) {
            Err(NetworkError::Denied { reason, audit_id }) => {
                assert_eq!(reason, "AUTHORIZATION_DENIED");
                assert_ne!(audit_id, 0);
            }
            _ => panic!("grant denial must preserve its reason and audit ID"),
        }
        let (network, revoke) = harness(peer, true);
        let mut socket = network.connect_tcp(peer, &purpose).unwrap();
        let (mut receiver, _) = listener.accept().unwrap();
        assert_eq!(
            socket.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        socket.write_all(b"acknowledged").unwrap();
        assert_eq!(revoke.revoke(), None);
        assert_eq!(
            socket.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::ConnectionAborted
        );
        let mut bytes = [0; 12];
        receiver.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"acknowledged");
        assert_eq!(
            socket.write(b"late").unwrap_err().kind(),
            io::ErrorKind::ConnectionAborted
        );
    }
}
