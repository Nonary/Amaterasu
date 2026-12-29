//! The same signed executable can be approved for diagnostics and still
//! have no authority to see live frames. Exercise both roles independently.
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use serde_json::json;
use std::{fs, io, os::unix::fs::DirBuilderExt, path::PathBuf, process::Command, sync::Arc};
use vibeshine_module_state::{
    Database, Error, PluginSettings, VerifiedModule,
    interfaces::{SignedEncoderProvider, WorkerMedia},
    package_worker,
    permissions::{self, Action, Decision, Review, Status},
    signing_message,
};
use vibeshine_sdk::{
    encoder::{
        EncoderConfig, EncoderErrorKind, EncoderFrame, EncoderProvider, SubmitResult, TuningValue,
    },
    lifecycle::ProviderContext,
};

struct Temporary(PathBuf);
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn exercise(
    context: &ProviderContext,
    config: &EncoderConfig,
    frame: impl Fn() -> io::Result<EncoderFrame>,
) -> Result<(), Error> {
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce)?;
    let root = std::env::temp_dir().join(data_encoding::HEXLOWER.encode(&nonce));
    fs::DirBuilder::new().mode(0o700).create(&root)?;
    let _temporary = Temporary(root.clone());
    let db = Database::open(&root.join("state.sqlite"))?;
    let settings = PluginSettings::new(db.clone());
    let key = SigningKey::from_bytes(&[33; 32]);
    let public = key.verifying_key().to_public_key_pem(Default::default())?;
    let id = "fixture.playback";
    let op = json!({"interface":"streaming.worker", "major":1, "operation":"encoder"});
    let manifest = |level: &str, section: &str| {
        serde_json::to_vec(&json!({
            "version":2, "drivers":[], "privileges":{"level":level, (section):[op]}
        }))
        .unwrap()
    };
    let sign = |bytes: &[u8]| -> Result<[u8; 64], Error> {
        Ok(key.sign(&signing_message(id, bytes)?).to_bytes())
    };
    for bytes in [
        b"legacy".to_vec(),
        package_worker(vec![1], &manifest("admin", "required"))?,
        package_worker(vec![1], &manifest("user", "optional"))?,
    ] {
        let signature = sign(&bytes)?;
        let module = VerifiedModule::verify(id, &public, bytes, &signature)?;
        assert!(
            SignedEncoderProvider::new(module, None, WorkerMedia::default())?
                .with_settings(settings.clone())
                .for_playback()
                .is_err()
        );
    }
    let image = package_worker(
        VerifiedModule::read_artifact(&std::env::current_exe()?)?,
        &manifest("user", "required"),
    )?;
    fs::write(root.join("publisher.pem"), public)?;
    fs::write(root.join("sig"), sign(&image)?)?;
    fs::write(root.join("worker"), image)?;
    let path = root.join("encoder.json");
    let write = |name: &str, media| -> Result<(), Error> {
        fs::write(
            &path,
            serde_json::to_vec(&json!({
                "package": {"id":name,"pinned_key":"publisher.pem","signature":"sig","executable":"worker"},
                "media":media
            }))?,
        )?;
        Ok(())
    };
    for invalid in [
        "streaming.encode",
        "streaming.amf",
        "streaming.nvenc",
        "streaming.pyrowave",
        "invalid/id",
    ] {
        write(invalid, json!({}))?;
        assert!(SignedEncoderProvider::configured_package(&path).is_err());
    }
    write(id, json!({}))?;
    let load = || -> Result<SignedEncoderProvider, Error> {
        let (name, provider) = SignedEncoderProvider::from_config(settings.clone(), None, &path)?;
        assert_eq!(name, id);
        Ok(provider)
    };
    let decide = |review: Review, action| {
        permissions::decide(
            &db,
            Decision {
                owner: review.owner,
                artifact: review.artifact,
                scope: review.scope,
                revision: review.revision,
                action,
                confirm_combinations: vec![],
                optional: vec![],
            },
        )
    };
    let diagnostic = load()?;
    let diagnostic_approval = decide(diagnostic.review()?, Action::Approve)?;
    assert!(Arc::new(diagnostic).playback_attempt().enumerate().is_err());
    let provider = Arc::new(load()?.for_playback()?);
    let preview = Command::new(env!("CARGO_BIN_EXE_vibeshine-module-state"))
        .args(["review-encoder", "state.sqlite", "encoder.json"])
        .current_dir(&root)
        .output()?;
    assert!(preview.status.success(), "{:?}", preview.stderr);
    let review: Review = serde_json::from_slice(&preview.stdout)?;
    let from_host = provider.review()?;
    assert_eq!(from_host.scope, review.scope);
    assert_eq!(from_host.owner, review.owner);
    assert_eq!(from_host.artifact, review.artifact);
    assert_eq!(from_host.revision, review.revision);
    assert_eq!(review.status, Status::Pending);
    assert_ne!(review.scope, diagnostic_approval.scope);
    assert!(provider.enumerate().is_err());
    assert!(provider.open("fixture", config, context).is_err());
    let denied = decide(review, Action::Deny)?;
    assert!(provider.probe("fixture", config, context).is_err());
    let approval = decide(denied, Action::Approve)?;
    let active = || -> Result<usize, Error> {
        Ok(permissions::list(&db)?
            .into_iter()
            .find(|r| r.scope == approval.scope)
            .unwrap()
            .isolation
            .unwrap()
            .active)
    };
    assert_eq!(active()?, 0);
    write(
        id,
        json!({"encoder":{"render_node":"/dev/dri/renderD9999"}}),
    )?;
    let different_device = load()?.for_playback()?;
    assert_eq!(different_device.review()?.status, Status::Pending);
    assert!(different_device.open("fixture", config, context).is_err());

    // The verified provider is pinned. Changing the config on disk affects
    // only the next read, not the approved worker's selected resources.
    let mut handoff = config.clone();
    handoff
        .tuning
        .insert("require_handoff".into(), TuningValue::Bool(true));
    let prepare = || -> Result<Arc<dyn EncoderProvider>, Error> {
        let attempt = provider.playback_attempt();
        assert_eq!(attempt.enumerate()?[0].id, "fixture");
        attempt.probe("fixture", &handoff, context)?;
        Ok(attempt)
    };
    // The fixture checks process-local state. A changed configuration must
    // retire the staged worker before starting an independent new one.
    let unused = prepare()?;
    assert_eq!(active()?, 1);
    unused.open("fixture", config, context)?.cleanup().unwrap();
    assert_eq!(active()?, 0);

    // A failed or stalled probe cleanup cannot retroactively turn a successful
    // probe into a failure. A fresh worker is available for the same open.
    for fault in ["failed_probe_cleanup", "slow_probe_cleanup"] {
        let mut faulted = config.clone();
        faulted.tuning.insert(fault.into(), TuningValue::Bool(true));
        let attempt = provider.playback_attempt();
        attempt.enumerate()?;
        attempt.probe("fixture", &faulted, context)?;
        assert_eq!(active()?, 0);
        attempt
            .open("fixture", &faulted, context)?
            .cleanup()
            .unwrap();
        assert_eq!(active()?, 0);
    }

    let attempt = prepare()?;
    assert_eq!(active()?, 1);
    let mut session = attempt.open("fixture", &handoff, context)?;
    for sequence in 10..16 {
        let EncoderFrame::DmaBuf(mut dma) = frame()? else {
            unreachable!()
        };
        dma.sequence = sequence;
        dma.timestamp_ns = 1_000_000 * sequence;
        assert!(matches!(
            session.submit(EncoderFrame::DmaBuf(dma))?,
            SubmitResult::Accepted
        ));
        let output = session.poll()?.unwrap();
        assert_eq!(output.bytes, b"planefence");
        assert_eq!(
            (output.sequence, output.timestamp_ns),
            (sequence, sequence * 1_000_000)
        );
        assert_eq!(active()?, 1);
    }
    let stale = prepare()?;
    assert_eq!(active()?, 2);
    assert!(matches!(session.submit(frame()?)?, SubmitResult::Accepted));
    let revoked = decide(approval.clone(), Action::Revoke)?;
    assert_eq!(active()?, 0);
    assert_eq!(
        session.poll().unwrap_err().kind(),
        EncoderErrorKind::Interrupted
    );
    assert!(provider.open("fixture", config, context).is_err());
    let _fresh = decide(revoked, Action::Approve)?;
    assert!(stale.open("fixture", &handoff, context).is_err());
    let mut next = provider.open("fixture", config, context)?;
    assert!(session.submit(frame()?).is_err());
    assert!(matches!(next.submit(frame()?)?, SubmitResult::Accepted));
    assert_eq!(next.poll()?.unwrap().bytes, b"planefence");
    assert_eq!(active()?, 1);
    next.cleanup().unwrap();
    assert_eq!(active()?, 0);
    println!(
        "Reviewed playback retained a signed User encoder across DMA-BUF submissions and retired stale grants."
    );
    Ok(())
}
