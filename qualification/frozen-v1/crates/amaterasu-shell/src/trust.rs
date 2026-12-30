//! Versioned, offline-verifiable graph. Signatures cover the exact UTF-8
//! document, with a distinct prefix for each type. Neither JSON reformatting
//! nor an application's interpretation of a contract is part of verification.
use crate::{Result, digest};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_KEYS: usize = 16;
const MAX_MODULES: usize = 256;
const PROTOCOL: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Signed {
    pub signed: String,
    pub signatures: Vec<String>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Quorum {
    keys: Vec<String>,
    threshold: usize,
}

impl Quorum {
    fn keys(&self) -> Result<Vec<VerifyingKey>> {
        if self.threshold == 0 || self.keys.len() < self.threshold || self.keys.len() > MAX_KEYS {
            return Err("invalid signature threshold".into());
        }
        let mut seen = BTreeSet::new();
        self.keys
            .iter()
            .map(|s| {
                let bytes: [u8; 32] = hex::decode(s)?
                    .try_into()
                    .map_err(|_| "invalid key length")?;
                let key = VerifyingKey::from_bytes(&bytes)?;
                if key.is_weak() || !seen.insert(bytes) {
                    return Err("invalid or repeated public key".into());
                }
                Ok(key)
            })
            .collect()
    }

    fn verify(&self, domain: &str, envelope: &Signed) -> Result<()> {
        if envelope.signatures.is_empty() || envelope.signatures.len() > MAX_KEYS * 2 {
            return Err("missing or excessive signatures".into());
        }
        let message = format!("amaterasu/v1/{domain}\0{}", envelope.signed);
        let signatures = envelope
            .signatures
            .iter()
            .map(|s| Ok(Signature::from_slice(&hex::decode(s)?)?))
            .collect::<Result<Vec<_>>>()?;
        let votes = self
            .keys()?
            .iter()
            .filter(|key| {
                signatures
                    .iter()
                    .any(|sig| key.verify_strict(message.as_bytes(), sig).is_ok())
            })
            .count();
        if votes < self.threshold {
            return Err(format!("{domain} signature threshold not met").into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Entry,
    Library,
    Data,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delegation {
    ids: Vec<String>,
    kinds: Vec<Kind>,
    grants: Vec<String>,
    quorum: Quorum,
}

impl Delegation {
    fn allows(&self, module: &Artifact) -> bool {
        self.kinds.contains(&module.kind)
            && self.ids.iter().any(|id| {
                id == &module.id
                    || id.strip_suffix('*').is_some_and(|prefix| {
                        prefix.ends_with('.') && module.id.starts_with(prefix)
                    })
            })
            && module.grants.iter().all(|g| self.grants.contains(g))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Root {
    protocol: u32,
    pub project: String,
    pub version: u64,
    pub expires: u64,
    root: Quorum,
    releases: Quorum,
    publishers: BTreeMap<String, Delegation>,
}

impl Root {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let root: Self = serde_json::from_slice(bytes)?;
        if root.protocol != PROTOCOL
            || !identifier(&root.project)
            || root.version == 0
            || root.publishers.is_empty()
            || root.publishers.len() > MAX_MODULES
        {
            return Err("unsupported trust root".into());
        }
        // The artifact and release endorsements must be independent.
        // A delegated data key cannot also authorize code or a root change.
        let mut used = BTreeSet::new();
        let mut unique = |role: &Quorum| -> Result<()> {
            for key in role.keys()? {
                if !used.insert(key.to_bytes()) {
                    return Err("key reused across signing roles".into());
                }
            }
            Ok(())
        };
        unique(&root.root)?;
        unique(&root.releases)?;
        for (name, delegation) in &root.publishers {
            if !identifier(name) || delegation.ids.is_empty() || delegation.kinds.is_empty() {
                return Err("invalid publisher delegation".into());
            }
            unique(&delegation.quorum)?;
        }
        Ok(root)
    }

    pub fn rotate(&self, envelope: &Signed) -> Result<Self> {
        self.root.verify("root", envelope)?;
        let next = Self::parse(envelope.signed.as_bytes())?;
        if next.project != self.project || Some(next.version) != self.version.checked_add(1) {
            return Err("root must advance exactly one version in this project".into());
        }
        next.root.verify("root", envelope)?;
        Ok(next)
    }

    /// Existing authorized installations can boot offline. Expiry is checked
    /// for new selections, never used as permission to bypass a signature.
    pub fn verify(&self, envelope: &Signed, installing_at: Option<u64>) -> Result<Graph> {
        self.releases.verify("release", envelope)?;
        let release: Release = serde_json::from_str(&envelope.signed)?;
        let platform = format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS);
        if release.project != self.project
            || release.platform != platform
            || release.protocol != PROTOCOL
            || release.sequence == 0
            || release.modules.is_empty()
            || release.modules.len() > MAX_MODULES
        {
            return Err("incompatible release".into());
        }
        if installing_at.is_some_and(|now| now >= self.expires || now >= release.expires) {
            return Err("expired release or root".into());
        }
        let mut modules = BTreeMap::new();
        let mut files = BTreeSet::new();
        let mut entry = None;
        let mut abi = None;
        for signed in &release.modules {
            let module: Artifact = serde_json::from_str(&signed.signed)?;
            let role = self
                .publishers
                .get(&module.publisher)
                .ok_or("unknown publisher")?;
            if !role.allows(&module)
                || module.project != self.project
                || module.platform != platform
            {
                return Err("publisher, platform or privilege mismatch".into());
            }
            role.quorum.verify("artifact", signed)?;
            module.validate()?;
            if module.kind == Kind::Entry && entry.replace(module.id.clone()).is_some() {
                return Err("more than one entry".into());
            }
            if let Some(group) = &module.link
                && abi
                    .replace(group.clone())
                    .is_some_and(|previous| previous != *group)
            {
                return Err("incompatible native linkage contracts".into());
            }
            if !files.insert(module.file.to_ascii_lowercase())
                || modules.insert(module.id.clone(), module).is_some()
            {
                return Err("duplicate artifact id or path".into());
            }
        }
        for module in modules.values() {
            for need in &module.requires {
                let provider = modules.get(&need.from).ok_or("missing provider")?;
                if !provider
                    .provides
                    .iter()
                    .any(|v| v.name == need.name && v.major == need.major && v.minor >= need.minor)
                {
                    return Err(
                        format!("incompatible interface {} from {}", need.name, need.from).into(),
                    );
                }
            }
            if module.conflicts.iter().any(|id| modules.contains_key(id)) {
                return Err("conflicting selection".into());
            }
        }
        let entry = entry.ok_or("missing entry")?;
        let id = digest(&serde_json::to_vec(&modules)?);
        Ok(Graph {
            id,
            sequence: release.sequence,
            modules,
            entry,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    project: String,
    platform: String,
    protocol: u32,
    sequence: u64,
    expires: u64,
    modules: Vec<Signed>,
}

#[derive(Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Export {
    name: String,
    major: u32,
    minor: u32,
}

#[derive(Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Import {
    from: String,
    name: String,
    major: u32,
    minor: u32,
}

#[derive(Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Schema {
    min: u32,
    max: u32,
    write: u32,
}

impl Schema {
    fn accepts(&self, version: u32) -> bool {
        (self.min..=self.max).contains(&version)
    }
}

#[derive(Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    project: String,
    platform: String,
    pub id: String,
    pub version: u64,
    publisher: String,
    pub kind: Kind,
    pub file: String,
    pub sha256: String,
    pub size: u64,
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    pub ready_on: Option<String>,
    /// Required for OS dispatchers that bind the original process ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attached: Option<bool>,
    #[serde(default)]
    grants: Vec<String>,
    #[serde(default)]
    provides: Vec<Export>,
    #[serde(default)]
    requires: Vec<Import>,
    #[serde(default)]
    conflicts: Vec<String>,
    #[serde(default)]
    schema: Option<Schema>,
}

fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && !s.ends_with('.')
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

impl Artifact {
    pub fn write_version(&self) -> Option<u32> {
        self.schema.as_ref().map(|s| s.write)
    }

    pub fn reads(&self, version: u32) -> bool {
        self.schema.as_ref().is_some_and(|s| s.accepts(version))
    }

    pub fn activates(&self, args: &[String]) -> bool {
        match (self.ready_on.as_deref(), args.first()) {
            (Some(""), None) => true,
            (Some(verb), Some(first)) => verb == first,
            _ => false,
        }
    }

    fn validate(&self) -> Result<()> {
        let name = self.file.to_ascii_lowercase();
        let stem = name.split('.').next().unwrap_or("");
        let device = matches!(stem, "aux" | "con" | "nul" | "prn")
            || (stem.len() == 4
                && (stem.starts_with("com") || stem.starts_with("lpt"))
                && stem.as_bytes()[3].is_ascii_digit());
        let valid_type = match self.kind {
            Kind::Data => [".json", ".zip", ".bin"]
                .iter()
                .any(|ext| name.ends_with(ext)),
            _ if cfg!(windows) => name.ends_with(".dll"),
            _ if cfg!(target_os = "macos") => name.ends_with(".dylib"),
            _ => {
                name.ends_with(".so")
                    || name.split_once(".so.").is_some_and(|(_, version)| {
                        version.bytes().all(|c| c == b'.' || c.is_ascii_digit())
                    })
            }
        };
        if !identifier(&self.id)
            // Platform runtimes can include plus signs in a library basename.
            || !identifier(&self.file.replace('+', "_"))
            || device
            || !valid_type
            || self.version == 0
            || !(1..=536_870_912).contains(&self.size)
            || self.sha256.len() != 64
            || !self
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self
                .link
                .as_deref()
                .is_some_and(|g| !identifier(g) || self.kind == Kind::Data)
            || (self.kind == Kind::Entry) != self.ready_on.is_some()
            || self
                .ready_on
                .as_deref()
                .is_some_and(|verb| !verb.is_empty() && !identifier(verb))
            || self.attached.is_some() && self.kind != Kind::Entry
            || self
                .schema
                .as_ref()
                .is_some_and(|s| s.min == 0 || !s.accepts(s.write))
            || self.grants.iter().any(|g| !identifier(g))
            || (self.kind != Kind::Data) != self.grants.iter().any(|g| g == "native")
            || self
                .requires
                .iter()
                .any(|i| !identifier(&i.from) || !identifier(&i.name) || i.major == 0)
            || self
                .provides
                .iter()
                .any(|i| !identifier(&i.name) || i.major == 0)
        {
            return Err(format!("invalid module descriptor for {}", self.id).into());
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct Graph {
    pub id: String,
    pub sequence: u64,
    pub entry: String,
    pub modules: BTreeMap<String, Artifact>,
}

impl Graph {
    pub fn entry(&self) -> &Artifact {
        &self.modules[&self.entry]
    }

    pub fn changes<'a>(&'a self, next: &'a Self) -> BTreeSet<&'a str> {
        self.modules
            .keys()
            .chain(next.modules.keys())
            .filter(|id| self.modules.get(*id) != next.modules.get(*id))
            .map(String::as_str)
            .collect()
    }

    pub fn transition(&self, next: &Self) -> Result<()> {
        if self.entry().ready_on != next.entry().ready_on
            || self.entry().attached != next.entry().attached
        {
            return Err("cannot change activation protocol during a trial".into());
        }
        for (id, current) in &self.modules {
            if let Some(candidate) = next.modules.get(id) {
                match (&current.schema, &candidate.schema) {
                    (None, None) => (),
                    (Some(old), Some(new)) if old.accepts(new.write) && new.accepts(old.write) => {}
                    _ => return Err(format!("state is not reversible for {id}").into()),
                }
            }
        }
        Ok(())
    }
}
