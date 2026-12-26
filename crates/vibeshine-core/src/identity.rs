use data_encoding::HEXLOWER;
use std::sync::Arc;
use vibeshine_module_state::Database;
use vibeshine_sdk::state::{
    ProtectedStateStore, StateError, StateResult, StateStore, StateTransaction,
};

use aws_lc_rs::{
    rand::SystemRandom,
    signature::{RSA_PKCS1_SHA256, RsaKeyPair},
};
use rcgen::{CertificateParams, DnType, KeyPair, PKCS_RSA_SHA256};
use rusqlite::{OptionalExtension, Transaction};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use x509_cert::{
    Certificate,
    der::{Decode, EncodePem, pem::LineEnding},
};
use zeroize::Zeroizing;

use crate::Error;

pub(crate) struct Identity {
    pub(crate) database: Database,
    pub id: String,
    pub cert: CertificateDer<'static>,
    pub pem: String,
    pub signature: Vec<u8>,
    pub key: PrivatePkcs8KeyDer<'static>,
    signer: RsaKeyPair,
    pub(crate) records: Arc<dyn StateStore>,
}

impl Identity {
    pub fn open(db: &Database, protected: &dyn ProtectedStateStore) -> Result<Self, Error> {
        db.prepare_secret_migration()?;
        crate::catalog_store::initialize(db)?;
        // Commit the opaque locator first. A restart between the two database
        // commits must find the same protected record, including on first use.
        let (locator, _) = db.initialize_builtin("vibeshine-core", |_, records| {
            if let Some(saved) = records.get("identity/locator")? {
                return <[u8; 16]>::try_from(saved)
                    .map_err(|_| "invalid host identity locator".into());
            }
            if records.get("identity/fingerprint")?.is_some() {
                return Err("missing host identity locator".into());
            }
            let mut locator = [0; 16];
            aws_lc_rs::rand::fill(&mut locator)?;
            records.put("identity/locator", &locator)?;
            Ok(locator)
        })?;
        let key = format!("identities/{}", HEXLOWER.encode(&locator));
        let ((id, cert, private), devices) =
            db.initialize_builtin("vibeshine-core", |tx, records| {
                migrate_devices(tx, records)?;
                load_host_identity(tx, records, protected, &key)
            })?;
        Self::from_parts(db, devices, (id, cert, private))
    }

    #[cfg(any(windows, test))]
    pub(crate) fn temporary(db: &Database) -> Result<Self, Error> {
        crate::catalog_store::initialize(db)?;
        let (_, devices) = db.initialize_builtin("vibeshine-core", |_, _| Ok(()))?;
        Self::from_parts(db, devices, generate_identity()?)
    }

    fn from_parts(
        db: &Database,
        devices: Arc<dyn StateStore>,
        (id, cert, private): HostIdentityRow,
    ) -> Result<Self, Error> {
        let cert_data = Certificate::from_der(&cert)?;
        let signature = cert_data
            .signature
            .as_bytes()
            .ok_or("invalid host certificate signature")?
            .to_vec();
        let signer = RsaKeyPair::from_pkcs8(&private)?;
        Ok(Self {
            database: db.clone(),
            id,
            cert: cert.into(),
            pem: cert_data.to_pem(LineEnding::LF)?,
            signature,
            key: private.into(),
            signer,
            records: devices,
        })
    }

    pub fn signed_secret(&self, secret: &[u8; 16]) -> Result<Vec<u8>, Error> {
        let mut proof = Vec::from(*secret);
        proof.resize(16 + self.signer.public_modulus_len(), 0);
        self.signer.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            secret,
            &mut proof[16..],
        )?;
        Ok(proof)
    }

    pub fn trusted(&self, cert: &[u8]) -> StateResult<bool> {
        let id = device_key(cert);
        let profile = self
            .records
            .get(&id.replace("devices/", "client-settings/"))?;
        let enabled = profile
            .as_deref()
            .map(serde_json::from_slice::<serde_json::Value>)
            .transpose()
            .map_err(|_| StateError::InvalidValue)?
            .and_then(|p| p["enabled"].as_bool())
            .unwrap_or(true);
        Ok(enabled && self.records.get(&id)?.as_deref() == Some(cert))
    }

    #[cfg(test)]
    pub fn trust(&self, cert: &[u8], name: Option<&str>) -> StateResult<()> {
        self.trust_with_defaults(cert, name, Default::default())
    }

    pub fn trust_with_defaults(
        &self,
        cert: &[u8],
        name: Option<&str>,
        initial: vibeshine_sdk::settings::Values,
    ) -> StateResult<()> {
        use vibeshine_sdk::state::Change;
        let key = device_key(cert);
        let mut changes = vec![Change::Put {
            key: key.clone(),
            value: cert.to_vec(),
        }];
        // Re-pairing cannot replace a device's existing policy. The profile
        // and the new certificate become visible in one State SDK write.
        let initial = if !initial.is_empty() && self.records.get(&key)?.is_none() {
            initial
        } else {
            Default::default()
        };
        if name.is_some() || !initial.is_empty() {
            let profile_key = key.replace("devices/", "client-settings/");
            let existing = self.records.get(&profile_key)?;
            let mut profile = existing
                .as_deref()
                .map(serde_json::from_slice::<serde_json::Value>)
                .transpose()
                .map_err(|_| StateError::InvalidValue)?
                .unwrap_or(serde_json::json!({}));
            if let Some(name) = name {
                profile["name"] = serde_json::json!(name);
            }
            for (field, value) in initial {
                if profile.get(&field).is_none() {
                    profile[field] = value;
                }
            }
            if profile.get("enabled").is_none() {
                profile["enabled"] = true.into();
            }
            changes.push(Change::Put {
                key: profile_key.clone(),
                value: profile.to_string().into_bytes(),
            });
            return self.records.apply(
                &[vibeshine_sdk::state::Check {
                    key: profile_key,
                    expected: existing,
                }],
                &changes,
            );
        }
        self.records.apply(&[], &changes)
    }

    pub fn forget(&self, cert: &[u8]) -> StateResult<()> {
        use vibeshine_sdk::state::Change;
        let key = device_key(cert);
        self.records.apply(
            &[],
            &[
                Change::Delete {
                    key: key.replace("devices/", "client-settings/"),
                },
                Change::Delete {
                    key: key.replace("devices/", "client-provider/"),
                },
                Change::Delete { key },
            ],
        )
    }
}

type HostIdentityRow = (String, Vec<u8>, Vec<u8>);

fn generate_identity() -> Result<HostIdentityRow, Error> {
    let key = KeyPair::generate_for(&PKCS_RSA_SHA256)?;
    let mut cert =
        CertificateParams::new(vec!["localhost".into(), "127.0.0.1".into(), "::1".into()])?;
    cert.distinguished_name
        .push(DnType::CommonName, crate::config::DEFAULT_NAME);
    let mut id = [0; 16];
    aws_lc_rs::rand::fill(&mut id)?;
    Ok((
        HEXLOWER.encode(&id),
        cert.self_signed(&key)?.der().to_vec(),
        key.serialize_der(),
    ))
}

fn validate_identity(row: &HostIdentityRow) -> Result<(), Error> {
    let (id, cert, key) = row;
    if id.len() != 32 || HEXLOWER.decode(id.as_bytes()).is_err() {
        return Err("invalid Moonlight host ID".into());
    }
    Certificate::from_der(cert)?;
    RsaKeyPair::from_pkcs8(key)?;
    let identity = rustls::sign::CertifiedKey::from_der(
        vec![cert.clone().into()],
        PrivatePkcs8KeyDer::from(key.clone()).into(),
        &rustls::crypto::aws_lc_rs::default_provider(),
    )?;
    identity.keys_match()?;
    Ok(())
}

fn load_host_identity(
    tx: &Transaction<'_>,
    records: &dyn StateTransaction,
    protected: &dyn ProtectedStateStore,
    key: &str,
) -> Result<HostIdentityRow, Error> {
    let fingerprint = records.get("identity/fingerprint")?;
    let has_host = table_exists(tx, "host")?;
    let legacy: Option<HostIdentityRow> = if has_host {
        tx.query_row(
            "SELECT id, cert, key FROM host WHERE singleton=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
    } else {
        None
    };

    let mut saved = protected.get_secret(key)?.map(Zeroizing::new);
    if saved.is_none() {
        if fingerprint.is_some() {
            return Err("committed host identity is missing from protected storage".into());
        }
        let generated;
        let source = match legacy.as_ref() {
            Some(row) => row,
            None => {
                generated = generate_identity()?;
                &generated
            }
        };
        validate_identity(source)?;
        let bytes = Zeroizing::new(serde_json::to_vec(source)?);
        match protected.compare_exchange_secret(key, None, Some(&bytes)) {
            Ok(()) | Err(StateError::Conflict) => (),
            Err(e) => return Err(e.into()),
        }
        saved = protected.get_secret(key)?.map(Zeroizing::new);
    }
    let saved = saved.ok_or("cannot read back protected host identity")?;
    let row: HostIdentityRow = serde_json::from_slice(&saved)?;
    validate_identity(&row)?;
    let digest = hash(&[row.0.as_bytes(), &row.1]);
    if fingerprint
        .as_ref()
        .is_some_and(|pin| pin.as_slice() != digest)
        || legacy.as_ref().is_some_and(|source| source != &row)
    {
        return Err("protected identity conflicts with the pairing database".into());
    }
    if fingerprint.is_none() {
        records.put("identity/fingerprint", &digest)?;
    }
    if has_host {
        tx.execute("DROP TABLE host", [])?;
    }
    Ok(row)
}

fn device_key(cert: &[u8]) -> String {
    format!("devices/{}", HEXLOWER.encode(&hash(&[cert])))
}

fn table_exists(tx: &Transaction<'_>, name: &str) -> rusqlite::Result<bool> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name],
        |r| r.get(0),
    )
}

fn migrate_devices(tx: &Transaction<'_>, records: &dyn StateTransaction) -> Result<(), Error> {
    if table_exists(tx, "devices")? {
        let mut statement = tx.prepare("SELECT cert FROM devices")?;
        for cert in statement.query_map([], |r| r.get::<_, Vec<u8>>(0))? {
            let cert = cert?;
            records.put(&device_key(&cert), &cert)?;
        }
        drop(statement);
        tx.execute("DROP TABLE devices", [])?;
    }
    Ok(())
}

pub(crate) fn pin_key(salt: &[u8; 16], pin: &[u8]) -> Zeroizing<[u8; 16]> {
    let digest = hash(&[salt, pin]);
    Zeroizing::new(digest[..16].try_into().unwrap())
}

pub(crate) fn hash(parts: &[&[u8]]) -> [u8; 32] {
    use aws_lc_rs::digest::{Context, SHA256};
    let mut hash = Context::new(&SHA256);
    for bytes in parts {
        hash.update(bytes);
    }
    hash.finish().as_ref().try_into().unwrap()
}
