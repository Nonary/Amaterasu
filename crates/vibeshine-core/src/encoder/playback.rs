//! Pin one operator-selected package at configuration time, like the signed
//! session hooks. Discovery, probe and open each enforce current permissions.
use super::*;

/// Only the verified SDR capture path can fuse a host plan into conversion.
/// CPU frame plans have already run at capture and must not be reapplied.
pub(super) fn supports_color_matrix(route: &str, config: &EncoderConfig) -> bool {
    config.input == FrameKind::DmaBuf
        && !matches!(
            config.color.space,
            ColorSpace::Bt2020 | ColorSpace::Bt2020Pq
        )
        && config.color.hdr.is_none()
        && RtxHdrSettings::from_tuning(&config.tuning).is_ok_and(|rtx| !rtx.enabled)
        && match route {
            "vibeshine.nvenc/nvenc"
            | "vibeshine.encode/nvenc_legacy"
            | "vibeshine.encode/software" => true,
            "vibeshine.pyrowave/pyrowave" => config.color.space == ColorSpace::Bt709,
            _ => false,
        }
}

pub(super) struct Registration {
    source: std::path::PathBuf,
    id: String,
    provider: Arc<SignedEncoderProvider>,
}

impl Registration {
    pub(super) fn register(&self, registry: &mut EncoderRegistry) {
        registry.add_configured(
            self.id.clone(),
            self.provider.playback_attempt(),
            self.provider.logger(),
        );
    }
}

impl EncoderModule {
    pub(crate) fn configure_playback(
        &mut self,
        settings: PluginSettings,
        host: &NetworkHost,
        path: &Path,
    ) {
        if self.playback.is_some() {
            let _ = diagnostic_logger("vibeshine-core.encoder").log_warning(
                "A second playback encoder was skipped",
                "This host already selected a signed playback encoder",
                "The first package and its approved resources remain selected.",
            );
            return;
        }
        // Verification and role validation log their specific failure. An
        // unavailable optional route must not prevent host startup.
        let Ok((id, provider)) =
            SignedEncoderProvider::from_config(settings, Some(host.clone()), path)
        else {
            return;
        };
        let Ok(provider) = provider.for_playback() else {
            return;
        };
        if provider.review().is_err() {
            let _ = provider.logger().log_warning(
                "Could not register playback encoder permissions",
                "The host could not record this package and its playback resources for review",
                "The host retains its built-in encoder candidates.",
            );
            return;
        }
        self.playback = Some(Registration {
            source: path.into(),
            id,
            provider: Arc::new(provider),
        });
    }

    pub(crate) fn playback_source(&self) -> Option<&Path> {
        self.playback.as_ref().map(|r| r.source.as_path())
    }
}

#[test]
fn playback_pins_one_reviewed_package_until_restart() {
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use std::{fs, num::NonZeroUsize, os::unix::fs::DirBuilderExt};
    use vibeshine::{MemoryAuditRecorder, StderrEmergencyLog};
    use vibeshine_module_state::{
        package_worker,
        permissions::{self, Status},
        signing_message,
    };

    let file = crate::tests::Database::new();
    let database = Database::open(&file.0).unwrap();
    let dir = file.0.with_extension("encoder");
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let host = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(8).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let config = dir.join("encoder.json");
    fs::write(&config, br#"{"package":{"id":"example.encoder","pinned_key":"publisher.pem","signature":"sig","executable":"worker"}}"#).unwrap();
    let key = SigningKey::from_bytes(&[41; 32]);
    fs::write(
        dir.join("publisher.pem"),
        key.verifying_key()
            .to_public_key_pem(Default::default())
            .unwrap(),
    )
    .unwrap();
    let install = |version| {
        let image = package_worker(vec![version], br#"{"version":2,"drivers":[],"privileges":{"level":"user","required":[{"interface":"vibeshine.worker","major":1,"operation":"encoder"}]}}"#).unwrap();
        let signature = key.sign(&signing_message("example.encoder", &image).unwrap());
        fs::write(dir.join("sig"), signature.to_bytes()).unwrap();
        fs::write(dir.join("worker"), image).unwrap();
    };
    let configure = |module: &mut EncoderModule| {
        module.configure_playback(PluginSettings::new(database.clone()), &host, &config);
    };
    let mut first = EncoderModule::open(&database).unwrap();
    configure(&mut first);
    assert!(first.playback_source().is_none());
    assert!(permissions::list(&database).unwrap().is_empty());

    install(1);
    configure(&mut first);
    assert_eq!(first.playback_source(), Some(config.as_path()));
    let reviews = permissions::list(&database).unwrap();
    assert_eq!(reviews.len(), 1);
    let review = &reviews[0];
    assert_eq!(review.status, Status::Pending);
    assert!(review.scope.starts_with("playback video encoder"));
    assert_eq!(review.isolation.as_ref().unwrap().active, 0);

    install(2);
    configure(&mut first);
    let mut restarted = EncoderModule::open(&database).unwrap();
    configure(&mut restarted);
    let artifact = |module: &EncoderModule| {
        module
            .playback
            .as_ref()
            .unwrap()
            .provider
            .review()
            .unwrap()
            .artifact
    };
    assert_eq!(artifact(&first), review.artifact);
    assert_ne!(artifact(&restarted), review.artifact);
    assert_eq!(permissions::list(&database).unwrap().len(), 2);
    fs::remove_dir_all(dir).unwrap();
}
