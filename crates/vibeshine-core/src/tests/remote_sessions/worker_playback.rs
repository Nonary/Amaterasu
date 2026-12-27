//! Run each path in a fresh test process so the host trace and the test
//! operator database belong to exactly one stream. See scripts/worker_playback.py.
use super::*;
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use std::{env, fs, os::unix::fs::DirBuilderExt, path::Path, process::Command, sync::Mutex};
use vibeshine_module_state::{
    Database as Store, VerifiedModule, package_worker,
    permissions::{self, Action, Review, Status},
    session_config, signing_message,
};
use vibeshine_sdk::{
    encoder::EncoderHooks,
    lifecycle::ProviderContext,
    privileges::Level,
    session::{StreamHooks, StreamInfo},
};

struct Packages(PathBuf);

impl Drop for Packages {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Packages {
    fn sign(&self, package: &serde_json::Value, worker: &Path, manifest: &[u8]) {
        let field = |name: &str| package[name].as_str().unwrap();
        let image =
            package_worker(VerifiedModule::read_artifact(worker).unwrap(), manifest).unwrap();
        let key = SigningKey::from_bytes(&[19; 32]);
        let signature = key.sign(&signing_message(field("id"), &image).unwrap());
        let pem = key
            .verifying_key()
            .to_public_key_pem(Default::default())
            .unwrap();
        fs::write(self.0.join(field("signature")), signature.to_bytes()).unwrap();
        fs::write(self.0.join(field("pinned_key")), pem).unwrap();
        fs::write(self.0.join(field("executable")), image).unwrap();
    }

    fn encoder(&self) -> PathBuf {
        let worker = PathBuf::from(env::var_os("VIBESHINE_TEST_FFMPEG_WORKER").unwrap());
        let package = json!({"id":"fixture.ffmpeg","executable":"encoder","signature":"encoder.sig","pinned_key":"encoder.pem"});
        self.sign(
            &package,
            &worker,
            br#"{"version":2,"drivers":[],"privileges":{"level":"user","required":[
            {"interface":"vibeshine.worker","major":1,"operation":"encoder"}
        ]}}"#,
        );
        let dynamic = Command::new("readelf")
            .env("LC_ALL", "C")
            .arg("-dW")
            .arg(worker)
            .output()
            .unwrap();
        assert!(dynamic.status.success());
        let text = String::from_utf8(dynamic.stdout).unwrap();
        let libraries = text
            .lines()
            .filter(|l| l.contains("(NEEDED)"))
            .filter_map(|l| l.split_once('[')?.1.strip_suffix(']'))
            .filter(|name| {
                ["libav", "libswscale", "libva"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
            })
            .collect::<Vec<_>>();
        assert!(libraries.iter().any(|name| name.starts_with("libavcodec.")));
        let path = self.0.join("encoder.json");
        fs::write(
            &path,
            json!({"package": package, "media":{"encoder":{"libraries":libraries}}}).to_string(),
        )
        .unwrap();
        path
    }

    fn effect(&self) -> PathBuf {
        let worker = PathBuf::from(env::var_os("VIBESHINE_TEST_FRAME_PLAN_WORKER").unwrap());
        let session = include_bytes!("../../../../../sdk/host/examples/frame_plan.json");
        let manifest =
            include_bytes!("../../../../../sdk/host/examples/frame_plan.manifest.json");
        let graph: serde_json::Value = serde_json::from_slice(session).unwrap();
        self.sign(&graph["providers"][0]["package"], &worker, manifest);
        let path = self.0.join("session.json");
        fs::write(&path, session).unwrap();
        path
    }
}

fn decide(store: &Store, review: Review, action: Action) -> Review {
    assert_eq!(review.request.level, Level::User);
    permissions::decide(
        store,
        permissions::Decision {
            owner: review.owner,
            scope: review.scope,
            artifact: review.artifact,
            revision: review.revision,
            action,
            confirm_combinations: vec![],
            optional: vec![],
        },
    )
    .unwrap()
}

fn encoder(store: &Store) -> Review {
    permissions::list(store)
        .unwrap()
        .into_iter()
        .find(|r| {
            r.owner.ends_with(":fixture.ffmpeg") && r.scope.starts_with("playback video encoder")
        })
        .expect("registration must enqueue the signed playback role")
}

// Time the same outer encoder hook on every route. Transport traces on this
// synthetic source start at output and cannot measure encoding work.
#[derive(Clone, Default)]
struct Timing(Arc<Mutex<Vec<u64>>>);

impl StreamHooks for Timing {
    fn encoder(&self, _: &StreamInfo, _: &ProviderContext, hooks: &mut EncoderHooks) {
        let samples = self.0.clone();
        hooks.push(move |frame, next, _| {
            let start = Instant::now();
            let reply = next.call(frame);
            let elapsed = start.elapsed();
            if let Ok(Some(units)) = &reply
                && !units.is_empty()
            {
                samples.lock().unwrap().push(elapsed.as_nanos() as u64);
            }
            reply
        });
    }
}

#[test]
#[ignore = "requires FFmpeg, Moonlight Common C, Bubblewrap and the SDK worker examples"]
fn decoded_video() {
    let route = env::var("VIBESHINE_TEST_PLAYBACK_ROUTE").unwrap();
    let (signed, plan, tint) = match route.as_str() {
        "builtin" => (false, false, false),
        "effect" => (false, true, true),
        "worker" | "withdrawn" | "revoke" => (true, false, false),
        "both" | "revoke-both" => (true, true, true),
        "remote-input" => (true, true, false),
        _ => panic!("unexpected playback fixture"),
    };
    if let Some(dir) = env::var_os("VIBESHINE_TEST_VIDEO_TRACE_DIR") {
        crate::logging::diagnostics::Diagnostics::start(Path::new(&dir)).unwrap();
    }
    let db = Database::new();
    let files = Packages(db.0.with_extension("packages"));
    fs::DirBuilder::new().mode(0o700).create(&files.0).unwrap();
    let timing = Timing::default();
    let selected = Arc::new(std::sync::OnceLock::new());
    let s = configure_receiver(&db, false, |mut pairing| {
        let host = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(128).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        if signed {
            pairing = pairing.with_signed_encoder(&files.encoder(), &host);
            let store = &pairing.host.database;
            let pending = encoder(store);
            assert_eq!(pending.status, Status::Pending);
            let approved = decide(store, pending, Action::Approve);
            assert_eq!(approved.status, Status::Approved);
            if route == "withdrawn" {
                assert_eq!(
                    decide(store, approved, Action::Revoke).status,
                    Status::Revoked
                );
            }
        }
        if plan {
            let path = files.effect();
            let store = &pairing.host.database;
            let [pending]: [Review; 1] = session_config::review(store, &path)
                .unwrap()
                .try_into()
                .unwrap();
            assert_eq!(pending.status, Status::Pending);
            assert_eq!(
                decide(store, pending, Action::Approve).status,
                Status::Approved
            );
            pairing = pairing.with_session_workers(&path, host);
        }
        // Only this synthetic qualification source opts into tint. Real
        // Remote Input must stay black, even with the signed plan installed.
        pairing
            .with_test_playback(tint, selected.clone())
            .with_stream_hooks(timing.clone())
    });
    let mut startup = Duration::ZERO;
    let mut encoded_at_revocation = None;
    let pixels = receive_input_video(&s, &db, false, |first| {
        startup = first;
        if !signed {
            return;
        }
        let store = &s.pairing.host.database;
        let live = || encoder(store).isolation.unwrap().active;
        let expected = usize::from(route != "withdrawn");
        assert_eq!(live(), expected, "unexpected encoder at first picture");
        let revoke = matches!(route.as_str(), "revoke" | "revoke-both");
        thread::sleep(Duration::from_millis(if revoke { 250 } else { 750 }));
        assert_eq!(live(), expected, "unexpected encoder during playback");
        if revoke {
            assert_eq!(
                decide(store, encoder(store), Action::Revoke).status,
                Status::Revoked
            );
            assert_eq!(live(), 0);
            encoded_at_revocation = Some(timing.0.lock().unwrap().len());
        }
    });
    // An unused staged worker can be alive briefly. Verify the actual route.
    let backend = selected.get().expect("missing handshake encoder");
    assert_eq!(
        backend,
        if signed && route != "withdrawn" {
            "fixture.ffmpeg/software"
        } else {
            "vibeshine.encode/software"
        }
    );
    // Check all channels of every picture, including the startup IDR.
    let frames = pixels.len() / (640 * 480 * 3);
    assert!(
        frames >= 45,
        "short video after startup or recovery ({frames})"
    );
    if let Some(before) = encoded_at_revocation {
        assert!(
            frames >= before + 15,
            "insufficient decoded pictures after revocation"
        );
    }
    let expected = if tint { [128u8, 0, 0] } else { [0, 0, 0] };
    for (i, rgb) in pixels.as_chunks::<3>().0.iter().enumerate() {
        assert!(
            rgb.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 3),
            "incorrect RGB {rgb:?} at picture {} pixel {}",
            i / (640 * 480),
            i % (640 * 480)
        );
    }
    let measured = timing.0.lock().unwrap();
    assert!(measured.len() >= frames);
    println!(
        "PLAYBACK {}",
        json!({"route":route,"backend":backend,"frames":frames,"first_picture_us":startup.as_micros(),
        "encoded_at_revocation":encoded_at_revocation,
        "first_rgb":&pixels[..3],"encoder_ns":*measured})
    );
}
