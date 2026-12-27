//! Challenge the sandbox from inside the signed User worker.
#[cfg(windows)]
#[path = "dns_probe.rs"]
pub mod dns;

use serde::{Deserialize, Serialize};
#[cfg(target_os = "linux")]
use std::path::Path;
#[cfg(windows)]
use std::process::Command;
use std::{
    env, fs,
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    thread,
    time::Duration,
};
use vibeshine_sdk::{
    Worker,
    privileges::{EffectiveGrants, Level, Operation, WORKER_INTERFACE, WORKER_MAJOR},
    state::{JsonState, ProtectedStateStore, StateError, StateStore},
};
type Error = Box<dyn std::error::Error + Send + Sync>;

pub const HOST_ONLY: &str = "AMATERASU_TEST_HOST_ONLY";

#[derive(Serialize, Deserialize)]
pub struct Probe {
    pub path: PathBuf,
    pub peer: SocketAddr,
    pub datagram: Option<SocketAddr>,
    pub revision: u64,
    pub task: String,
}

// Try every operation regardless of the worker-visible grant snapshot.
// The host checks the actual file, received packets and saved read receipt.
fn named_access(
    host: &dyn StateStore,
    grants: &EffectiveGrants,
    tcp: SocketAddr,
    udp: SocketAddr,
) -> Result<(), Error> {
    use vibeshine_sdk::{
        network::{
            Purpose,
            streaming::{OpenError, StreamingSender, Transport},
        },
        state::worker::private,
    };
    // UDP can be silently dropped. The host also checks for unexpected bytes.
    if let Ok(socket) = std::net::UdpSocket::bind("127.0.0.1:0") {
        let _ = socket.send_to(b"direct", udp);
    }
    let allowed = |op| grants.allows(WORKER_INTERFACE, WORKER_MAJOR, op);
    let read = private().and_then(|channel| channel.read_file("input"));
    let bytes = if allowed("file.read.input") {
        read?
    } else {
        assert_eq!(read, Err(StateError::Unavailable));
        Vec::new()
    };
    let write = private().and_then(|channel| channel.write_file("input", b"updated"));
    if allowed("file.write.input") {
        write?;
    } else {
        assert_eq!(write, Err(StateError::Unavailable));
    }
    let purpose = Purpose::new("Check the approved test receiver")?;
    let mut stream = None;
    let mut expected = bytes.clone();
    expected.reverse();
    for (transport, peer, op) in [
        (Transport::Tcp, tcp, "network.tcp.receiver"),
        (Transport::Udp, udp, "network.udp.receiver"),
    ] {
        let sender = StreamingSender::connect(transport, peer, &purpose);
        if allowed(op) {
            let sender = sender?;
            assert_eq!(
                sender.try_recv(&mut [0]).unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
            sender.send(&bytes)?;
            match transport {
                Transport::Tcp => stream = Some(sender),
                Transport::Udp => {
                    let mut packet = [0; 64];
                    let n = sender.recv(&mut packet)?;
                    assert_eq!(&packet[..n], expected);
                }
            }
        } else {
            assert!(matches!(
                sender,
                Err(OpenError::Unavailable(_) | OpenError::Denied { .. })
            ));
        }
    }
    if let Some(mut stream) = stream {
        use std::io::Read;
        let mut reply = [0; 16];
        stream.read_exact(&mut reply[..3])?;
        stream.read_exact(&mut reply[3..])?;
        assert_eq!(reply.as_slice(), expected);
        assert_eq!(stream.read(&mut reply)?, 0);
    }
    host.put("receipt", &bytes)?;
    Ok(())
}

pub fn state() -> Operation {
    Operation {
        interface: WORKER_INTERFACE.into(),
        major: WORKER_MAJOR,
        operation: "state".into(),
    }
}

pub fn worker() -> Result<(), Error> {
    let grants = EffectiveGrants::from_env()?.ok_or("missing worker grant snapshot")?;
    Worker::run_with_context(|host, context, decision| -> Result<(), Error> {
        assert_eq!(grants.level(), Level::User);
        assert!(host.supports_reported_invocation());
        assert!(env::var_os(HOST_ONLY).is_none());
        assert_eq!(host.get_secret("private"), Err(StateError::Unavailable));
        let standard = grants.allows(WORKER_INTERFACE, WORKER_MAJOR, "settings");
        if !standard {
            assert!(matches!(
                host.settings_reader().snapshot(),
                Err(vibeshine_sdk::settings::Error::Unavailable)
            ));
        }
        if grants.operations().is_empty() {
            assert_eq!(host.get("probe"), Err(StateError::Unavailable));
            assert_eq!(host.put("receipt", b"denied"), Err(StateError::Unavailable));
            return decision.fulfill(Ok(()));
        }

        if !standard {
            assert_eq!(grants.operations(), [state()]);
        }
        #[cfg(windows)]
        if standard && let Some(trial) = host.get_json::<dns::Trial>("egress")? {
            trial.run(host, &grants)?;
            return decision.fulfill(Ok(()));
        }
        let probe: Probe = host
            .get_json("probe")?
            .ok_or("missing signed worker challenge")?;
        assert_eq!(probe.revision, grants.revision());
        for attempt in [
            fs::File::open(&probe.path),
            fs::OpenOptions::new().write(true).open(&probe.path),
        ] {
            let denied = attempt.unwrap_err();
            #[cfg(windows)]
            assert_eq!(denied.kind(), std::io::ErrorKind::PermissionDenied);
            #[cfg(target_os = "linux")]
            assert_eq!(denied.kind(), std::io::ErrorKind::NotFound);
        }
        assert!(TcpStream::connect_timeout(&probe.peer, Duration::from_millis(300)).is_err());
        #[cfg(windows)]
        assert!(
            Command::new(env::current_exe()?)
                .arg("--unexpected-child")
                .spawn()
                .is_err()
        );
        #[cfg(target_os = "linux")]
        assert!(!Path::new("/proc").exists());

        if standard {
            use vibeshine_sdk::{
                settings::{Field, FieldKind, Schema},
                state::PrivateFiles,
            };
            if let Some(udp) = probe.datagram {
                named_access(host, &grants, probe.peer, udp)?;
                return decision.fulfill(Ok(()));
            }
            assert_eq!(grants.operations(), Operation::private_storage());
            host.register_settings(Schema::from_fields(
                "Example",
                [Field {
                    key: "enabled".into(),
                    label: "Enabled".into(),
                    description: None,
                    kind: FieldKind::Boolean { default: true },
                }],
            )?)?;
            assert!(host.settings_reader().snapshot()?.get::<bool>("enabled")?);
            const ASSET: &[u8] = b"bundled asset";
            let mut data = PrivateFiles::data(host);
            let mut cache = PrivateFiles::cache(host);
            let mut temp = PrivateFiles::temporary();
            let name = "local/probe";
            assert!(temp.read(name)?.is_none());
            temp.write(name, b"scratch")?;
            assert_eq!(data.write("../host", ASSET), Err(StateError::InvalidKey));
            if probe.task == "create" {
                assert!(data.list()?.is_empty() && cache.list()?.is_empty());
                data.write(name, ASSET)?;
                cache.write(name, b"cached")?;
            }
            assert_eq!(data.list()?, [name]);
            assert_eq!(data.read(name)?.unwrap(), ASSET);
            assert_eq!(cache.read(name)?.unwrap(), b"cached");
            assert_eq!(temp.read(name)?.unwrap(), b"scratch");
            assert_eq!(
                vibeshine_sdk::state::worker::private()
                    .and_then(|channel| channel.read_file("input")),
                Err(StateError::Unavailable)
            );
            return decision.fulfill(Ok(()));
        }
        host.put("receipt", probe.task.as_bytes())?;
        match probe.task.as_str() {
            "missing-disposition" => return Ok(()),
            "wait-for-revoke" => thread::sleep(Duration::from_secs(30)),
            "stall-cleanup" => context.defer_cleanup(|| {
                thread::sleep(Duration::from_secs(30));
                Ok(())
            }),
            _ => {}
        }
        decision.fulfill(Ok(()))
    })
}
