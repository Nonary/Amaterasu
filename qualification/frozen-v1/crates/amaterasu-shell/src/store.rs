//! One commit record contains the selected generation, rollback target,
//! anti-replay floors and root chain. Payloads are immutable and installed
//! before the record is atomically replaced. A trial cannot erase its parent.
use crate::{
    Result, digest,
    trust::{Artifact, Graph, Root, Signed},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_METADATA: u64 = 4 * 1024 * 1024;
const MAX_RECORD: u64 = 32 * 1024 * 1024;

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.len() > limit {
        return Err("expected a bounded regular file".into());
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err("metadata too large".into());
    }
    Ok(bytes)
}

fn signed(path: &Path) -> Result<Signed> {
    Ok(serde_json::from_slice(&read(path, MAX_METADATA)?)?)
}

fn sync_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(path)?;
    let meta = path.symlink_metadata()?;
    if !meta.is_dir() {
        return Err("store must be a directory".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
            return Err("expected a private store owned by the service account".into());
        }
    }
    Ok(())
}

fn account_store() -> Result<PathBuf> {
    #[cfg(unix)]
    {
        if rustix::process::geteuid().is_root() {
            return Ok(PathBuf::from("/var/lib/amaterasu-generations"));
        }
        let absolute = |key| {
            env::var_os(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        let state = absolute("XDG_STATE_HOME")
            .or_else(|| absolute("HOME").map(|p| p.join(".local/state")))
            .ok_or("missing absolute account state directory")?;
        Ok(state.join("vibeshine2/generations"))
    }
    #[cfg(windows)]
    {
        // Inherit the installation's administrator ACL. Never take a privileged
        // library path from the caller's profile or the working directory.
        Ok(env::current_exe()?.with_file_name("generations"))
    }
}

fn check_file(file: &Path, module: &Artifact) -> Result<()> {
    let meta = file.symlink_metadata()?;
    if !meta.is_file() || meta.len() != module.size {
        return Err(format!("invalid file or size for {}", module.id).into());
    }
    let mut hash = Sha256::new();
    io::copy(&mut File::open(file)?.take(module.size + 1), &mut hash)?;
    if hex::encode(hash.finalize()) != module.sha256 {
        return Err(format!("digest mismatch for {}", module.id).into());
    }
    Ok(())
}

fn check_dir(dir: &Path, graph: &Graph) -> Result<()> {
    if !dir.symlink_metadata()?.is_dir() || fs::read_dir(dir)?.count() != graph.modules.len() {
        return Err("unexpected files in generation".into());
    }
    for module in graph.modules.values() {
        check_file(&dir.join(&module.file), module)?;
    }
    Ok(())
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub roots: Vec<Signed>,
    pub high: u64,
    versions: BTreeMap<String, (u64, String)>,
    // Retain state knowledge even across rollback, failed first use,
    // removal and re-addition. Deleting a provider does not erase its data.
    writes: BTreeMap<String, BTreeSet<u32>>,
    pub current: Signed,
    pub previous: Option<Signed>,
    pub pending: Option<Signed>,
    pub trial: Option<String>,
    pub failed: Option<u64>,
}

impl State {
    fn remember_writes(&mut self, graph: &Graph) {
        for (id, module) in &graph.modules {
            if let Some(version) = module.write_version() {
                self.writes.entry(id.clone()).or_default().insert(version);
            }
        }
    }

    fn record(&mut self, graph: &Graph, current: Option<&Graph>) -> Result<()> {
        if graph.sequence <= self.high {
            return Err("stale release sequence".into());
        }
        for (id, module) in &graph.modules {
            if self
                .writes
                .get(id)
                .is_some_and(|versions| versions.iter().any(|version| !module.reads(*version)))
            {
                return Err(format!("cannot read retained state of {id}").into());
            }
            if current.and_then(|g| g.modules.get(id)) == Some(module) {
                continue;
            }
            let fingerprint = digest(&serde_json::to_vec(module)?);
            if let Some((version, previous)) = self.versions.get(id)
                && (module.version < *version
                    || (module.version == *version && previous != &fingerprint))
            {
                return Err(format!("stale or conflicting version of {id}").into());
            }
            self.versions
                .insert(id.clone(), (module.version, fingerprint));
        }
        self.high = graph.sequence;
        Ok(())
    }
}

pub struct Store {
    seed: PathBuf,
    base: PathBuf,
    anchor: Vec<u8>,
}

pub struct Locked<'a> {
    pub store: &'a Store,
    pub root: Root,
    pub state: State,
    _lock: File,
}

impl Store {
    pub fn open() -> Result<Self> {
        let exe = env::current_exe()?;
        let name = exe.file_stem().ok_or("missing shell name")?;
        let seed = exe.with_file_name("signed").join(name);
        let anchor = read(&seed.join("root.json"), MAX_METADATA)?;
        let pin = option_env!("AMATERASU_ROOT_SHA256").ok_or("unprovisioned shell")?;
        if digest(&anchor) != pin {
            return Err("untrusted installation root".into());
        }
        let base = account_store()?.join(pin).join(name);
        private_dir(&base)?;
        Ok(Self { seed, base, anchor })
    }

    pub fn image(&self, graph: &Graph) -> PathBuf {
        self.base.join(&graph.id)
    }

    fn lease_file(&self, id: &str) -> Result<File> {
        Ok(File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.base.join(format!(".in-use-{id}")))?)
    }

    /// Hold through process exit. A running module may resolve another file
    /// from its pinned directory even after two subsequent selections.
    pub fn lease(&self, graph: &Graph) -> Result<File> {
        let lease = self.lease_file(&graph.id)?;
        lease.lock_shared()?;
        Ok(lease)
    }

    fn collect(&self, root: &Root, state: &State) -> Result<()> {
        let keep = std::iter::once(&state.current)
            .chain(state.previous.iter())
            .chain(state.pending.iter())
            .map(|release| root.verify(release, None).map(|g| g.id))
            .collect::<Result<Vec<_>>>()?;
        // This is called only with the selection lock. No stage or handoff is
        // in progress, and there is no race with acquiring the initial lease.
        for entry in fs::read_dir(&self.base)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if entry.file_type()?.is_file() && name.starts_with(".record-") {
                let _ = fs::remove_file(entry.path());
            } else if entry.file_type()?.is_dir() {
                if name.starts_with(".stage-") {
                    let _ = fs::remove_dir_all(entry.path());
                } else if name.len() == 64
                    && name.bytes().all(|byte| byte.is_ascii_hexdigit())
                    && !keep.iter().any(|id| name == id)
                {
                    let lease = self.lease_file(name)?;
                    if lease.try_lock().is_ok() && fs::remove_dir_all(entry.path()).is_ok() {
                        drop(lease);
                        let _ = fs::remove_file(self.base.join(format!(".in-use-{name}")));
                    }
                }
            }
        }
        Ok(())
    }

    /// If shared bytes suffered damage, restoring the previous generation
    /// alone may not help. Replace only damaged objects still endorsed by
    /// the current root and independently available in the read-only seed.
    fn restore_from_seed(&self, graph: &Graph) -> Result<()> {
        let lease = self.lease_file(&graph.id)?;
        lease.try_lock()?;
        let image = self.image(graph);
        private_dir(&image)?;
        for module in graph.modules.values() {
            let file = image.join(&module.file);
            if check_file(&file, module).is_ok() {
                continue;
            }
            let source = self.seed.join("objects").join(&module.sha256);
            check_file(&source, module)?;
            let mut draft = tempfile::Builder::new()
                .prefix(".record-")
                .tempfile_in(&self.base)?;
            io::copy(&mut File::open(source)?.take(module.size + 1), &mut draft)?;
            draft.as_file().sync_all()?;
            check_file(draft.path(), module)?;
            draft.persist(file)?;
        }
        check_dir(&image, graph)?;
        sync_dir(&image)
    }

    fn state_file(&self) -> PathBuf {
        self.base.join("selection.json")
    }

    fn read_state(&self) -> Result<(Root, State)> {
        let state: State = serde_json::from_slice(&read(&self.state_file(), MAX_RECORD)?)?;
        let mut root = Root::parse(&self.anchor)?;
        for envelope in &state.roots {
            root = root.rotate(envelope)?;
        }
        Ok((root, state))
    }

    /// A managed desktop account can consume the already provisioned,
    /// machine-owned selection. It can neither start a trial nor initialize,
    /// repair, update or roll back the machine store. Take the lease before
    /// releasing the read lock, exactly as on a privileged start.
    #[cfg(windows)]
    pub fn reader(&self) -> Result<Option<(Graph, File)>> {
        let path = self.base.join("selection.lock");
        match File::options().write(true).open(&path) {
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => (),
            Err(error) => return Err(error.into()),
        }
        let lock = File::open(path)?;
        lock.lock_shared()?;
        let (root, state) = self.read_state()?;
        let graph = self.checked(&root, &state.current)?;
        let lease = File::open(self.base.join(format!(".in-use-{}", graph.id)))?;
        lease.lock_shared()?;
        Ok(Some((graph, lease)))
    }

    pub fn lock(&self) -> Result<Locked<'_>> {
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.base.join("selection.lock"))?;
        lock.lock()?;
        if !self.state_file().try_exists()? {
            let mut root = Root::parse(&self.anchor)?;
            // Fresh installations may come with a chain signed by both
            // sides of every rotation. The executable keeps its original pin.
            let chain = self.seed.join("roots.json");
            let roots: Vec<Signed> = if chain.try_exists()? {
                serde_json::from_slice(&read(&chain, MAX_RECORD)?)?
            } else {
                Vec::new()
            };
            for envelope in &roots {
                root = root.rotate(envelope)?;
            }
            let current = signed(&self.seed.join("release.json"))?;
            let graph = root.verify(&current, Some(now()?))?;
            self.materialize(&graph, &self.seed, None)?;
            let mut state = State {
                roots,
                high: 0,
                versions: BTreeMap::new(),
                writes: BTreeMap::new(),
                current,
                previous: None,
                pending: None,
                trial: None,
                failed: None,
            };
            state.record(&graph, None)?;
            state.remember_writes(&graph);
            self.save(&state)?;
        }
        let (root, state) = self.read_state()?;
        let mut locked = Locked {
            store: self,
            root,
            state,
            _lock: lock,
        };
        // The trial supervisor owns this lock through readiness. Acquiring it
        // with a trial marker means that supervisor exited before committing.
        if locked.state.trial.is_some() {
            locked.reject()?;
        }
        // A failed cleanup must never prevent a verified start or rollback.
        if let Err(error) = self.collect(&locked.root, &locked.state) {
            eprintln!("Generation cleanup deferred ({error}).");
        }
        Ok(locked)
    }

    fn materialize(&self, graph: &Graph, source: &Path, old: Option<&Graph>) -> Result<()> {
        let destination = self.image(graph);
        #[cfg(windows)]
        drop(self.lease_file(&graph.id)?);
        if destination.try_exists()? {
            return check_dir(&destination, graph);
        }
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let draft = builder.prefix(".stage-").tempdir_in(&self.base)?;
        for module in graph.modules.values() {
            let path = draft.path().join(&module.file);
            if let Some(old) = old
                && let Some(existing) = old.modules.get(&module.id)
                && existing.sha256 == module.sha256
            {
                fs::hard_link(self.image(old).join(&existing.file), &path)?;
                continue;
            }
            let file = source.join("objects").join(&module.sha256);
            let meta = file.symlink_metadata()?;
            if !meta.is_file() || meta.len() != module.size {
                return Err(format!("missing or invalid payload for {}", module.id).into());
            }
            let mut out = File::create_new(&path)?;
            io::copy(&mut File::open(file)?.take(module.size + 1), &mut out)?;
            out.sync_all()?;
        }
        check_dir(draft.path(), graph)?;
        sync_dir(draft.path())?;
        fs::rename(draft.path(), destination)?;
        sync_dir(&self.base)
    }

    fn save(&self, state: &State) -> Result<()> {
        let bytes = serde_json::to_vec(state)?;
        if bytes.len() as u64 > MAX_RECORD {
            return Err("selection record too large".into());
        }
        let mut temp = tempfile::Builder::new()
            .prefix(".record-")
            .tempfile_in(&self.base)?;
        temp.write_all(&bytes)?;
        temp.as_file().sync_all()?;
        temp.persist(self.state_file())?;
        sync_dir(&self.base)
    }

    pub fn checked(&self, root: &Root, envelope: &Signed) -> Result<Graph> {
        let graph = root.verify(envelope, None)?;
        check_dir(&self.image(&graph), &graph)?;
        Ok(graph)
    }

    pub fn trial(&self, ticket: &str) -> Result<Graph> {
        let (root, state) = self.read_state()?;
        if state.trial.as_deref() != Some(ticket) {
            return Err("trial is no longer selected".into());
        }
        self.checked(&root, state.pending.as_ref().ok_or("no trial")?)
    }

    pub fn marker(&self, ticket: &str) -> PathBuf {
        self.base
            .join(format!("ready-{}", digest(ticket.as_bytes())))
    }
}

impl Locked<'_> {
    pub fn inspect(
        &mut self,
        source: &Path,
        only: Option<&String>,
    ) -> Result<(Graph, Graph, Signed)> {
        let envelope = signed(&source.join("release.json"))?;
        let next = self.root.verify(&envelope, Some(now()?))?;
        let current = self.store.checked(&self.root, &self.state.current)?;
        let selected = self.state.pending.as_ref().unwrap_or(&self.state.current);
        if envelope.signed == selected.signed {
            // Polling a feed after an install is a successful no-op. Never
            // allow an equal sequence to enter staging via this path.
            let selected = self.store.checked(&self.root, selected)?;
            return Ok((selected, next, envelope));
        }
        if self.state.pending.is_some() {
            return Err("another generation is pending".into());
        }
        current.transition(&next)?;
        if only.is_some_and(|id| current.changes(&next) != [id.as_str()].into()) {
            return Err("selection would change other modules".into());
        }
        let mut preview = self.state.clone();
        preview.record(&next, Some(&current))?;
        Ok((current, next, envelope))
    }

    pub fn stage(&mut self, source: &Path, only: Option<&String>) -> Result<()> {
        let (current, next, envelope) = self.inspect(source, only)?;
        if self.state.pending.is_some() || current.id == next.id {
            return Err("no new generation to stage".into());
        }
        self.state.record(&next, Some(&current))?;
        self.store.materialize(&next, source, Some(&current))?;
        self.state.pending = Some(envelope);
        self.store.save(&self.state)
    }

    pub fn rotate(&mut self, source: &Path) -> Result<()> {
        if self.state.pending.is_some() {
            return Err("complete the pending trial before rotating trust".into());
        }
        let envelope = signed(&source.join("root.json"))?;
        let next = self.root.rotate(&envelope)?;
        let current = self.store.checked(&self.root, &self.state.current)?;
        let recovery = signed(&source.join("release.json"))?;
        let authorized = next.verify(&recovery, Some(now()?))?;
        if current.id != authorized.id || current.sequence != authorized.sequence {
            return Err("new root must reauthorize the exact working generation".into());
        }
        if self
            .state
            .previous
            .as_ref()
            .is_some_and(|prev| next.verify(prev, None).is_err())
        {
            self.state.previous = None;
        }
        self.state.roots.push(envelope);
        self.state.current = recovery;
        self.store.save(&self.state)?;
        self.root = next;
        Ok(())
    }

    pub fn rollback(&mut self, only: Option<&String>) -> Result<()> {
        if let Some(id) = only {
            let active = self.root.verify(&self.state.current, None)?;
            let other = self
                .state
                .pending
                .as_ref()
                .or(self.state.previous.as_ref())
                .ok_or("no rollback")?;
            let target = self.root.verify(other, None)?;
            if active.changes(&target) != [id.as_str()].into() {
                return Err("rollback would change other modules".into());
            }
        }
        if self.state.pending.take().is_some() {
            return self.store.save(&self.state);
        }
        let previous = self.state.previous.take().ok_or("no authorized rollback")?;
        if self.store.checked(&self.root, &previous).is_err() {
            let graph = self.root.verify(&previous, None)?;
            self.store.restore_from_seed(&graph)?;
        }
        self.state.current = previous;
        self.store.save(&self.state)
    }

    pub fn current(&mut self) -> Result<Graph> {
        match self.store.checked(&self.root, &self.state.current) {
            Ok(graph) => Ok(graph),
            Err(error) => {
                eprintln!(
                    "Selected generation failed verification ({error}). Checking prior generation."
                );
                if let Ok(active) = self.root.verify(&self.state.current, None)
                    && self.store.restore_from_seed(&active).is_ok()
                {
                    eprintln!("Restored selected bytes from the verified installation.");
                    return Ok(active);
                }
                self.state.pending = None;
                self.rollback(None)?;
                self.store.checked(&self.root, &self.state.current)
            }
        }
    }

    pub fn start_trial(&mut self) -> Result<String> {
        let random = tempfile::NamedTempFile::new_in(&self.store.base)?;
        let ticket = digest(random.path().as_os_str().as_encoded_bytes());
        let next = self.root.verify(
            self.state.pending.as_ref().ok_or("no pending generation")?,
            None,
        )?;
        self.state.remember_writes(&next);
        self.state.trial = Some(ticket.clone());
        self.store.save(&self.state)?;
        Ok(ticket)
    }

    pub fn accept(&mut self) -> Result<()> {
        let candidate = self.state.pending.take().ok_or("no pending generation")?;
        self.state.previous = Some(std::mem::replace(&mut self.state.current, candidate));
        self.clear_trial()
    }

    pub fn reject(&mut self) -> Result<()> {
        self.state.pending = None;
        self.state.failed = Some(self.state.high);
        self.clear_trial()
    }

    fn clear_trial(&mut self) -> Result<()> {
        let ticket = self.state.trial.take();
        self.store.save(&self.state)?;
        if let Some(ticket) = ticket {
            let _ = fs::remove_file(self.store.marker(&ticket));
        }
        Ok(())
    }
}
