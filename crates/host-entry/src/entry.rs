//! Product-side implementation of the frozen v1 C contract. Only the trusted
//! launcher owns verification, generation control and the readiness marker.
mod activation;
#[path = "../../vibeshine-host/src/application.rs"]
mod application;
mod deployment;
mod release_source;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::Read,
    net::SocketAddr,
    path::{Component, Path, PathBuf},
    sync::OnceLock,
};
use streaming_host_runtime::Error;

type Ready = extern "C" fn() -> bool;
static READY: OnceLock<Ready> = OnceLock::new();
// The selected host receives authenticated console bytes, never a checkout path.
const WEB_ROOT: &str = "";

#[derive(Deserialize)]
struct Selection {
    graph: Graph,
    directory: PathBuf,
    arguments: Vec<String>,
    trial: bool,
}

#[derive(Deserialize)]
struct Graph {
    id: String,
    sequence: u64,
    entry: String,
    modules: BTreeMap<String, Module>,
}

#[derive(Deserialize, PartialEq)]
struct Module {
    #[serde(flatten)]
    metadata: BTreeMap<String, serde_json::Value>,
    id: String,
    version: u64,
    publisher: String,
    kind: String,
    grants: Vec<String>,
    file: String,
    sha256: String,
    size: u64,
    provides: Vec<Interface>,
}

#[derive(Deserialize, PartialEq)]
struct Interface {
    name: String,
    major: u32,
    minor: u32,
}

impl Selection {
    fn data(
        &self,
        id: &str,
        publisher: &str,
        contract: &str,
        limit: u64,
    ) -> Result<Vec<u8>, Error> {
        let module = self
            .graph
            .modules
            .get(id)
            .ok_or("missing deployment data")?;
        let path = Path::new(&module.file);
        if module.id != id
            || module.kind != "data"
            || module.publisher != publisher
            || !module.grants.is_empty()
            || module.size > limit
            || !self.directory.is_absolute()
            || !matches!(
                path.components().collect::<Vec<_>>().as_slice(),
                [Component::Normal(_)]
            )
            || !module
                .provides
                .iter()
                .any(|i| i.name == contract && i.major == 1)
        {
            return Err(format!("invalid data contract for {id}").into());
        }
        let file = self.directory.join(path);
        if !file.symlink_metadata()?.is_file() {
            return Err("unexpected link in selected data".into());
        }
        let mut bytes = Vec::new();
        std::fs::File::open(file)?
            .take(module.size + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 != module.size || hex::encode(Sha256::digest(&bytes)) != module.sha256
        {
            return Err(format!("selected data changed for {id}").into());
        }
        Ok(bytes)
    }

    // Keep the SDK's existing channel CLI for independent SDK workers. Project
    // graph operations must go through the same installed verifier as startup.
    fn generation(&self, args: &[String]) -> Result<bool, Error> {
        match args {
            [action] if action == "status" => {
                println!("{}", deployment::status()?);
                return Ok(true);
            }
            [action] if action == "list" => {
                for (id, module) in &self.graph.modules {
                    let contracts = module
                        .provides
                        .iter()
                        .map(|i| format!("{}/{}.{}", i.name, i.major, i.minor))
                        .collect::<Vec<_>>()
                        .join(",");
                    println!(
                        "{id}\t{contracts}\t{}\t{}\t{}",
                        module.kind, module.version, module.sha256
                    );
                }
                return Ok(true);
            }
            [action, tail @ ..]
                if tail.len() <= 1
                    && matches!(action.as_str(), "check" | "update" | "rollback") =>
            {
                if let Some(id) = tail.first()
                    && !self.graph.modules.contains_key(id)
                {
                    return Ok(false);
                }
                println!(
                    "{}",
                    self.operation(action, tail.first().map(String::as_str))?
                );
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }

    fn run(mut self, ready: Ready) -> Result<i32, Error> {
        let entry = self
            .graph
            .modules
            .get("host.entry")
            .ok_or("missing host entry")?;
        if self.graph.entry != "host.entry"
            || entry.kind != "entry"
            || entry.publisher != "native"
            || !entry.grants.iter().any(|g| g == "native")
        {
            return Err("wrong host entry descriptor".into());
        }
        if let [command, args @ ..] = self.arguments.as_slice()
            && command == "modules"
            && self.generation(args)?
        {
            return Ok(0);
        }
        if let [verb, mode, id, port] = self.arguments.as_slice()
            && verb == "serve"
            && mode == "--activate-data"
        {
            return self.data_trial(id, port, ready).map(|()| 0);
        }
        let policy = self.data("host.pairing-policy", "pairing", "pairing-capacity", 4096)?;
        let console = self.data("host.ui", "console", "web-console", 32 << 20)?;
        if self.trial {
            READY.set(ready).map_err(|_| "duplicate trial callback")?;
        }
        let trial = self.trial;
        let original = std::mem::take(&mut self.arguments);
        let args = service_args(original.clone())?;
        let app = application::host();
        deployment::register(self)?;
        if app.run_managed(
            args,
            &policy,
            console,
            confirm,
            deployment::run,
            deployment::restart,
            trial,
        )? {
            return activation::relaunch(&original);
        }
        Ok(0)
    }
}

fn service_args(args: Vec<String>) -> Result<Vec<String>, Error> {
    #[cfg(target_os = "linux")]
    if let [verb, mode, directory] = args.as_slice()
        && verb == "serve"
        && mode == "--service"
    {
        if !Path::new(directory).is_absolute() {
            return Err("service state directory must be absolute".into());
        }
        return Ok(vec![
            verb.clone(),
            Path::new(directory)
                .join("core.sqlite")
                .into_os_string()
                .into_string()
                .map_err(|_| "invalid service path")?,
            "--init-port".into(),
            "48989".into(),
            "--lan".into(),
        ]);
    }
    Ok(args)
}

fn confirm(address: SocketAddr) -> Result<(), Error> {
    activation::listener(address.port());
    if let Some(ready) = READY.get() {
        probe_listener(address.port())?;
        if !ready() {
            return Err("the supervisor did not acknowledge this generation".into());
        }
        // The supervisor keeps the selection locked through its stability
        // interval. Keep admission closed until the commit is visible.
        activation::wait_for_commit()?;
    }
    Ok(())
}
// The trial is ready only after the actual granted listener, XML handler
// and identity store jointly answer a read-only operation.
fn probe_listener(port: u16) -> Result<(), Error> {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, TcpStream};
    use std::time::Duration;

    let deadline = Duration::from_secs(4);
    let mut stream =
        TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), deadline)?;
    stream.set_read_timeout(Some(deadline))?;
    stream.set_write_timeout(Some(deadline))?;
    stream
        .write_all(b"GET /serverinfo HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    let mut response = String::new();
    stream.take(256 * 1024).read_to_string(&mut response)?;
    if !response.contains("status_code=\"200\"") || !response.contains("<uniqueid>") {
        return Err("selected discovery handler did not return the host identity".into());
    }
    Ok(())
}

/// # Safety
/// The v1 launcher supplies a readable buffer for this call, an authenticated
/// selection, and a non-unwinding callback valid for the lifetime of the call.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn amaterasu_start_v1(data: *const u8, len: usize, ready: Ready) -> i32 {
    let result = std::panic::catch_unwind(|| -> Result<i32, Error> {
        if data.is_null() || len == 0 || len > 16 * 1024 * 1024 {
            return Err("invalid selection buffer".into());
        }
        // SAFETY: the shell guarantees the input slice for this call.
        let bytes = unsafe { std::slice::from_raw_parts(data, len) };
        let selection: Selection = serde_json::from_slice(bytes)?;
        selection.run(ready)
    });
    match result {
        Ok(Ok(code)) => code,
        Ok(Err(err)) => {
            eprintln!("Host entry failed: {err}");
            1
        }
        Err(_) => {
            eprintln!("Host entry stopped unexpectedly");
            1
        }
    }
}
