//! Invoked only by the disposable user-namespace fixture in native_provider.py.
use super::*;
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use std::{fs, num::NonZeroUsize, path::PathBuf};
use vibeshine::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog};
use vibeshine_module_state::{
    VerifiedModule, package_worker,
    permissions::{self, Action, Decision as Choice, Review, RootTrust, Status},
    session_config, signing_message,
};

fn choice(review: &Review, action: Action) -> Choice {
    Choice {
        owner: review.owner.clone(),
        scope: review.scope.clone(),
        artifact: review.artifact.clone(),
        revision: review.revision,
        action,
        optional: vec![],
    }
}

#[test]
#[ignore = "use native_provider.py --namespace --host-test with the standalone SDK example"]
fn signed_native_provider_follows_host_pins_and_live_revocation() {
    exercise(false);
}

#[test]
#[ignore = "use native_provider.py --namespace --host-test with the standalone SDK example"]
fn signed_native_provider_respects_independent_layer_withdrawal() {
    exercise(true);
}

fn exercise(layer: bool) {
    let worker = PathBuf::from(std::env::var_os("VIBESHINE_TEST_NATIVE_PROVIDER").unwrap());
    let (db, pairing) = crate::tests::moonlight_pairing_fixture();
    let pairing = Arc::into_inner(pairing).unwrap();
    let root = db.0.with_extension("native");
    fs::create_dir(&root).unwrap();
    let key = SigningKey::from_bytes(&[63; 32]);
    let package = package_worker(
        VerifiedModule::read_artifact(&worker).unwrap(),
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../sdk/host/examples/native_provider.manifest.json"
        )),
    )
    .unwrap();
    fs::write(
        root.join("plugin.pem"),
        key.verifying_key()
            .to_public_key_pem(Default::default())
            .unwrap(),
    )
    .unwrap();
    fs::write(
        root.join("plugin.sig"),
        key.sign(&signing_message("example.native", &package).unwrap())
            .to_bytes(),
    )
    .unwrap();
    let path = root.join("session.json");
    let mut graph: serde_json::Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../sdk/host/examples/native_provider.json"
    )))
    .unwrap();
    if layer {
        fs::write(
            root.join("layer.sig"),
            key.sign(&signing_message("example.native.layer", &package).unwrap())
                .to_bytes(),
        )
        .unwrap();
        graph["providers"][0]["layers"] = serde_json::json!([{
            "execution": "root",
            "operations": ["prepare"],
            "package": {
                "id": "example.native.layer", "pinned_key": "plugin.pem",
                "signature": "layer.sig", "executable": "worker"
            }
        }]);
    }
    fs::write(root.join("worker"), package).unwrap();
    fs::write(&path, serde_json::to_vec(&graph).unwrap()).unwrap();
    let store = pairing.host.database.clone();
    let reviews = session_config::review(&store, &path).unwrap();
    let remaining = usize::from(layer);
    assert_eq!(reviews.len(), remaining + 1);
    let mut pins = vec![];
    let mut approvals = vec![];
    for pending in reviews {
        assert_eq!(pending.status, Status::Pending);
        assert!(permissions::decide(&store, choice(&pending, Action::Approve)).is_err());
        assert!(permissions::decide_local(&store, choice(&pending, Action::Approve)).is_err());
        let approved =
            permissions::approve_root(&store, choice(&pending, Action::Approve)).unwrap();
        pins.extend(["--trust-root-plugin".into(), approved.launch_pin.clone()]);
        approvals.push(approved);
    }
    let first = approvals.pop().unwrap();
    assert_eq!(first.review.owner.ends_with(".layer"), layer);
    let (trust, _) = RootTrust::parse_prefix(&pins).unwrap();
    let host = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let pairing = pairing
        .with_root_trust(trust)
        .with_session_workers(&path, host);
    let active = || {
        permissions::list(&store)
            .unwrap()
            .into_iter()
            .map(|review| {
                let evidence = review.isolation.unwrap();
                assert_eq!(evidence.backend, "native");
                evidence.active
            })
            .sum::<usize>()
    };
    let deadzone =
        |bindings: &Bindings| bindings.bound.as_ref().and_then(|b| b.plan.stick_deadzone);
    let (initial, mut watch) = bind(&pairing.extensions, None);
    assert_eq!(deadzone(&initial), Some(2400));
    assert_eq!(active(), remaining + 1);
    watch.activate();
    let revoked = permissions::decide(&store, choice(&first.review, Action::Revoke)).unwrap();
    assert_eq!(revoked.status, Status::Revoked);
    assert_eq!(active(), remaining);
    // The old PLAY keeps its frozen preference. A new PLAY must be usable
    // without the provider, even after the same bytes are approved again.
    assert_eq!(deadzone(&initial), Some(2400));
    assert_eq!(deadzone(&bind(&pairing.extensions, None).0), None);
    let next = permissions::approve_root(&store, choice(&revoked, Action::Approve)).unwrap();
    assert_ne!(first.launch_pin, next.launch_pin);
    assert_eq!(deadzone(&bind(&pairing.extensions, None).0), None);
    assert_eq!(active(), remaining);
    fs::remove_dir_all(root).unwrap();
}
