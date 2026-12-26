//! Challenge the sandbox from inside the signed User worker.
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
    pub revision: u64,
    pub task: String,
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
        assert!(matches!(
            host.settings_reader().snapshot(),
            Err(vibeshine_sdk::settings::Error::Unavailable)
        ));
        if grants.operations().is_empty() {
            assert_eq!(host.get("probe"), Err(StateError::Unavailable));
            assert_eq!(host.put("receipt", b"denied"), Err(StateError::Unavailable));
            return decision.fulfill(Ok(()));
        }

        assert_eq!(grants.operations(), [state()]);
        let probe: Probe = host
            .get_json("probe")?
            .ok_or("missing signed worker challenge")?;
        assert_eq!(probe.revision, grants.revision());
        assert!(fs::File::open(&probe.path).is_err());
        assert!(
            fs::OpenOptions::new()
                .write(true)
                .open(&probe.path)
                .is_err()
        );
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
