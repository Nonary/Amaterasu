//! Data-only trials reuse the frozen launcher's existing verification, journal,
//! readiness and rollback. A change to even one native descriptor takes the
//! ordinary process trial path. Never open an updated library in this process.
use super::{Error, Graph, Ready, Selection, deployment, probe_listener};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    process::Command,
    sync::atomic::{AtomicU16, AtomicU64, Ordering},
};
use streaming_host_runtime::HostData;

static PORT: AtomicU16 = AtomicU16::new(0);
static LIVE: AtomicU64 = AtomicU64::new(0);

pub(super) fn listener(port: u16) {
    PORT.store(port, Ordering::Release);
}

pub(super) fn running(selection: &Selection) -> u64 {
    match LIVE.load(Ordering::Acquire) {
        0 => selection.graph.sequence,
        sequence => sequence,
    }
}

fn hot(id: &str) -> bool {
    matches!(id, "host.ui" | "host.pairing-policy")
}

impl Graph {
    fn compatible(&self, other: &Self) -> bool {
        self.entry == other.entry
            && self
                .modules
                .iter()
                .filter(|(id, _)| !hot(id))
                .eq(other.modules.iter().filter(|(id, _)| !hot(id)))
    }
}

// Only compare descriptors here. Authority and the actual bytes always
// come from the launcher. During a trial its store lock excludes writers,
// including another generation command, until the ready callback returns.
fn fixed_descriptors(envelope: &Value) -> Result<BTreeMap<String, String>, Error> {
    let release: Value =
        serde_json::from_str(envelope["signed"].as_str().ok_or("missing release")?)?;
    let mut fixed = BTreeMap::new();
    for module in release["modules"]
        .as_array()
        .ok_or("missing release inventory")?
    {
        let signed = module["signed"].as_str().ok_or("missing descriptor")?;
        let desc: Value = serde_json::from_str(signed)?;
        let id = desc["id"].as_str().ok_or("missing identity")?;
        if !hot(id) && fixed.insert(id.to_owned(), signed.to_owned()).is_some() {
            return Err("duplicate descriptor".into());
        }
    }
    if !fixed.contains_key("host.entry") {
        return Err("missing native entry".into());
    }
    Ok(fixed)
}

pub(super) fn wait_for_commit() -> Result<(), Error> {
    let selected = deployment::registered()?;
    if deployment::status()?["active"]["id"] != selected.graph.id {
        return Err("host trial was not committed".into());
    }
    Ok(())
}

impl Selection {
    fn host_data(&self) -> Result<HostData, Error> {
        let policy = self.data("host.pairing-policy", "pairing", "pairing-capacity", 4096)?;
        let console = self.data("host.ui", "console", "web-console", 32 << 20)?;
        HostData::verified(&policy, console)
    }

    pub(super) fn data_trial(&self, id: &str, port: &str, ready: Ready) -> Result<(), Error> {
        // The supervisor runs the old entry with the same arguments on
        // rejection. That invocation must never start a second host.
        if !self.trial {
            return Ok(());
        }
        if self.graph.id != id {
            return Err("unexpected data trial".into());
        }
        let journal = self.directory.with_file_name("selection.json");
        let record: Value = serde_json::from_reader(File::open(journal)?.take(32 << 20))?;
        if !record["trial"].is_string()
            || fixed_descriptors(&record["current"])? != fixed_descriptors(&record["pending"])?
        {
            return Err("native changes require a full startup trial".into());
        }
        let _data = self.host_data()?;
        probe_listener(port.parse()?)?;
        if !ready() {
            return Err("data trial readiness failed".into());
        }
        // Wait for the launcher to finish its stability interval and commit.
        if deployment::status()?["active"]["id"] != id {
            return Err("data trial was not committed".into());
        }
        Ok(())
    }

    fn snapshot(&self, graph: &Value) -> Result<Selection, Error> {
        let graph: Graph = serde_json::from_value(graph.clone())?;
        if graph.id.len() != 64 || !graph.id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("invalid selection directory".into());
        }
        Ok(Selection {
            directory: self.directory.with_file_name(&graph.id),
            graph,
            arguments: Vec::new(),
            trial: false,
        })
    }

    pub(super) fn refresh(&self, state: &mut Value) -> Result<(), Error> {
        let port = PORT.load(Ordering::Acquire);
        if port == 0 {
            return Ok(());
        }
        if !state["pending"].is_null() {
            let next = self.snapshot(&state["pending"])?;
            if !self.graph.compatible(&next.graph)
                || !self
                    .graph
                    .compatible(&self.snapshot(&state["active"])?.graph)
            {
                return Ok(());
            }
            let outcome = Command::new(std::env::current_exe()?)
                .args([
                    "serve",
                    "--activate-data",
                    &next.graph.id,
                    &port.to_string(),
                ])
                .status()?;
            *state = deployment::status()?;
            if !outcome.success() || state["active"]["id"] != next.graph.id {
                return Err("data-only trial rejected".into());
            }
        }
        // Also handles an operator rollback, or a trial completed by a peer.
        let active = self.snapshot(&state["active"])?;
        if active.graph.sequence != running(self) && self.graph.compatible(&active.graph) {
            active.host_data()?.activate()?;
            LIVE.store(active.graph.sequence, Ordering::Release);
        }
        Ok(())
    }
}

pub(super) fn relaunch(args: &[String]) -> Result<i32, Error> {
    // Only re-enter the original verifier. Never replay a --generation-trial
    // ticket or resolve an executable from the update directory.
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        if std::env::var_os("VIBESHINE_USER_SERVICE").as_deref()
            == Some(std::ffi::OsStr::new("vibeshine2-core.service"))
            && std::env::var_os("INVOCATION_ID").is_some()
        {
            // Restart=on-failure re-enters the installed priority launcher.
            eprintln!("Host idle. Returning to the service launcher to apply updates.");
            return Ok(75);
        }
        Err(Command::new(std::env::current_exe()?)
            .args(args)
            .exec()
            .into())
    }
    #[cfg(not(target_os = "linux"))]
    {
        if args.iter().any(|arg| arg == "--supervised") {
            return Ok(0);
        }
        if !Command::new(std::env::current_exe()?)
            .args(args)
            .status()?
            .success()
        {
            return Err("replacement host exited unsuccessfully".into());
        }
        Ok(0)
    }
}
