//! Signed local repository, real management HTTPS and a fresh runtime after install.
use super::{management::Client, *};
use ed25519_dalek::{
    SigningKey,
    pkcs8::{EncodePrivateKey, EncodePublicKey},
};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
use vibeshine_module_state::updates::{BUNDLE_ID, Package};

#[path = "permissions.rs"]
mod permissions;

const API: &str = "/api/plugins/updates";
const WORKER: &str = "example.observer";

struct Fixture {
    db: Database,
    root: PathBuf,
    vault: Arc<TestVault>,
    host: NetworkHost,
}

impl Fixture {
    fn new() -> Self {
        let db = Database::new();
        let root = db.0.with_extension("packages");
        fs::create_dir(&root).unwrap();
        let key = SigningKey::from_bytes(&[27; 32]);
        fs::write(
            root.join("publisher.key"),
            key.to_pkcs8_pem(Default::default()).unwrap().as_bytes(),
        )
        .unwrap();
        fs::write(
            root.join("publisher.pem"),
            key.verifying_key()
                .to_public_key_pem(Default::default())
                .unwrap(),
        )
        .unwrap();
        let config = json!({
            "pinned_key":"publisher.pem",
            "updates":{"version":"1.9.0", "directory":"store", "repository":root.join("repository")}
        });
        fs::write(root.join("bundle.json"), config.to_string()).unwrap();
        let mut worker = config;
        worker["id"] = json!(WORKER);
        worker["signature"] = json!("original.sig");
        worker["executable"] = json!("original.worker");
        fs::write(
            root.join("capture.json"),
            json!({"hooks":[worker]}).to_string(),
        )
        .unwrap();
        // Same identity in the session graph and in the observer configuration.
        fs::write(
            root.join("providers.json"),
            json!({"providers":[{
                "interface":"example", "major":1, "package":worker,
                "layers":[{"operations":["read"],"package":{
                    "id":"example.unmanaged", "pinned_key":"layer.pem",
                    "signature":"layer.sig","executable":"layer.worker"
                }}]
            }]})
            .to_string(),
        )
        .unwrap();
        fs::write(root.join("index.html"), "fixture").unwrap();
        let host = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(64).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        Self {
            db,
            root,
            vault: Arc::new(TestVault::default()),
            host,
        }
    }

    fn publish(&self, id: &str, version: &str, image: &[u8]) -> PathBuf {
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/publish_plugin_update.py");
        let target = format!("linux-{}", std::env::consts::ARCH);
        fs::write(self.root.join("image"), image).unwrap();
        assert!(
            Command::new("python3")
                .current_dir(&self.root)
                .arg(script)
                .args(["repository", id, &target, version, "image", "publisher.key"])
                .status()
                .unwrap()
                .success()
        );
        self.root.join("repository").join(id).join(target)
    }

    fn original(&self, image: &[u8]) {
        use ed25519_dalek::Signer;
        let input = vibeshine_module_state::signing_message(WORKER, image).unwrap();
        let signature = SigningKey::from_bytes(&[27; 32]).sign(&input);
        fs::write(self.root.join("original.worker"), image).unwrap();
        fs::write(self.root.join("original.sig"), signature.to_bytes()).unwrap();
    }

    fn login(&self, client: &mut Client) {
        client.csrf = client.json("GET", "/api/csrf-token", None)["csrf_token"]
            .as_str()
            .unwrap()
            .into();
        client.json("POST", "/api/password", Some(json!({
            "newUsername":"operator","newPassword":"integration-test-password","confirmNewPassword":"integration-test-password"
        })));
        client.login();
    }

    fn serve(&self, assets: &Path) -> (AdminService, PackageUpdates, Client) {
        let pairing = Arc::new(
            Pairing::open_with_protected(&self.db.0, self.vault.as_ref(), |_| {}).unwrap(),
        );
        let queue = PackageUpdates::new(
            &pairing,
            self.host.clone(),
            Some(&self.root.join("bundle.json")),
            &[self.root.join("providers.json")],
            Some(&self.root.join("capture.json")),
        )
        .unwrap();
        let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let mut grants = PluginNetworkGrants::default();
        grants.allow_tcp_listen(bind, [Ipv4Addr::LOCALHOST.into()]);
        let network = self.host.plugin_network("package-test", grants);
        let admin = AdminService::start_managed(
            pairing.clone(),
            self.vault.clone(),
            &network,
            bind,
            assets,
            0,
            AdminRuntime {
                updates: Some(queue.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        let client = Client {
            addr: admin.local_addr(),
            pin: pairing.host.cert.clone(),
            cookie: String::new(),
            csrf: String::new(),
        };
        (admin, queue, client)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn settled(client: &Client) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = client.json("GET", API, None);
        if status["busy"].is_null() {
            return status;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn signed_updates_persist_reject_tampering_and_continue_independently() {
    let fixture = Fixture::new();
    let bundle = fixture.publish(BUNDLE_ID, "1.10.0", b"new distribution");
    let worker = fixture.publish(WORKER, "1.11.0", b"new worker");
    let (admin, updates, mut client) = fixture.serve(&fixture.root);
    assert!(client.call("GET", API, None).0.starts_with("HTTP/1.1 401"));
    fixture.login(&mut client);
    let policy = |mode: &str, revision: u64| Some(json!({"mode":mode,"revision":revision}));
    let install = Some(json!({"action":"install"}));
    let check = Some(json!({"action":"check"}));
    let token = std::mem::take(&mut client.csrf);
    assert!(
        client
            .call("POST", API, check.clone())
            .0
            .starts_with("HTTP/1.1 400")
    );
    client.csrf = token;
    assert!(
        client
            .call("PUT", API, policy("invalid", 0))
            .0
            .starts_with("HTTP/1.1 400")
    );
    assert!(
        client
            .call(
                "POST",
                API,
                Some(json!({"action":"check","repository":"/tmp"}))
            )
            .0
            .starts_with("HTTP/1.1 400")
    );
    assert!(
        client
            .call("POST", API, install.clone())
            .0
            .starts_with("HTTP/1.1 409")
    );
    let initial = settled(&client);
    assert_eq!(initial["mode"], "off");
    assert!(initial["progress"].is_null());
    assert_eq!(initial["packages"].as_array().unwrap().len(), 3);
    assert!(initial["packages"][0].get("settingsId").is_none());
    let settings_id = initial["packages"][1]["settingsId"].as_str().unwrap();
    assert!(settings_id.starts_with("publisher-") && settings_id.ends_with(".example.observer"));
    assert_eq!(initial["packages"][2]["id"], "example.unmanaged");
    assert_eq!(initial["packages"][2]["managed"], false);
    assert!(!initial.to_string().contains("publisher.pem"));
    assert!(!initial.to_string().contains(fixture.root.to_str().unwrap()));
    assert!(initial["nextCheck"].is_null());
    updates.tick_at(u64::MAX);
    assert!(settled(&client)["lastCheck"].is_null());
    let saved = client.json("PUT", API, policy("check", 0));
    assert!(
        client
            .call("PUT", API, policy("install", 0))
            .0
            .starts_with("HTTP/1.1 409")
    );
    let due = saved["nextCheck"].as_u64().unwrap();
    updates.tick_at(due - 1);
    assert!(settled(&client)["lastCheck"].is_null());
    updates.tick_at(due);
    let status = settled(&client);
    assert_eq!(status["packages"][0]["available"], "1.10.0");
    assert_eq!(status["packages"][1]["available"], "1.11.0");
    assert_eq!(status["packages"][0]["downloaded"], false);
    assert_eq!(
        status["nextCheck"].as_u64().unwrap() - status["lastCheck"].as_u64().unwrap(),
        21600
    );
    let notices = client.json("GET", "/api/metadata", None);
    assert_eq!(notices["pluginUpdates"], 2);
    assert_eq!(notices["pluginUpdateIssue"], false);
    assert_eq!(notices["pluginRestartRequired"], false);

    let index = bundle.join("latest.json");
    let mut forged: Value = serde_json::from_slice(&fs::read(&index).unwrap()).unwrap();
    forged["version"] = json!("99.0.0");
    fs::write(&index, forged.to_string()).unwrap();
    let queued = client.json("POST", API, check.clone());
    assert_eq!(queued["busy"], "check");
    assert_eq!(queued["processing"], BUNDLE_ID);
    assert_eq!(
        queued["progress"],
        json!({"phase":"check","position":1,"total":2})
    );
    assert_eq!(settled(&client)["packages"][0]["error"], "metadata");
    fixture.publish(BUNDLE_ID, "1.10.0", b"new distribution");
    fs::write(
        bundle.join(format!("{}.bin", forged["sha256"].as_str().unwrap())),
        b"tampered",
    )
    .unwrap();
    client.json("POST", API, check.clone());
    settled(&client);
    client.json("POST", API, install.clone());
    let mixed = settled(&client);
    assert_eq!(mixed["packages"][0]["error"], "stage");
    assert_eq!(mixed["packages"][0]["installed"], "1.9.0");
    assert_eq!(mixed["packages"][1]["installed"], "1.11.0");
    assert_eq!(mixed["packages"][1]["restartRequired"], true);
    assert!(mixed["progress"].is_null());
    let notices = client.json("GET", "/api/metadata", None);
    assert_eq!(notices["pluginUpdates"], 1);
    assert_eq!(notices["pluginUpdateIssue"], true);
    assert_eq!(notices["pluginRestartRequired"], true);
    let config = crate::capture_plugins::packages(&fixture.root.join("capture.json")).unwrap();
    // No original files exist. Only the verified update can satisfy this load.
    config[0].verify(&fixture.root).unwrap();

    fixture.publish(BUNDLE_ID, "1.10.0", b"new distribution");
    fixture.publish(WORKER, "1.2.0", b"older worker");
    client.json("PUT", API, policy("download", 1));
    updates.tick_at(u64::MAX);
    let status = settled(&client);
    assert_eq!(status["packages"][0]["downloaded"], true);
    assert!(status["packages"][1]["available"].is_null());
    assert_eq!(status["packages"][1]["installed"], "1.11.0");
    drop(admin);
    drop(updates);
    fs::remove_dir_all(bundle).unwrap();
    let (_admin, updates, mut client) = fixture.serve(&fixture.root);
    client.login();
    let status = settled(&client);
    assert_eq!(status["mode"], "download");
    assert_eq!(
        client.json("GET", "/api/metadata", None)["pluginRestartRequired"],
        false
    );
    assert_eq!(status["packages"][0]["downloaded"], true);
    client.json("POST", API, check);
    let offline = settled(&client);
    assert_eq!(offline["packages"][0]["error"], "repository");
    assert_eq!(offline["packages"][0]["downloaded"], true);
    let queued = client.json(
        "POST",
        API,
        Some(json!({"action":"install","id":BUNDLE_ID})),
    );
    assert_eq!(
        queued["progress"],
        json!({"phase":"verify","position":1,"total":1})
    );
    assert_eq!(queued["processing"], BUNDLE_ID);
    assert_eq!(settled(&client)["packages"][0]["installed"], "1.10.0");
    let notices = client.json("GET", "/api/metadata", None);
    assert_eq!(notices["pluginUpdates"], 0);
    assert_eq!(notices["pluginUpdateIssue"], false);
    assert_eq!(notices["pluginRestartRequired"], true);
    let package = Package::bundle(&fixture.root.join("bundle.json")).unwrap();
    let path = package.installed_bundle().unwrap().unwrap();
    assert_eq!(fs::read(path).unwrap(), b"new distribution");

    // The unavailable distribution repository does not prevent worker upgrades.
    fixture.publish(WORKER, "2.0.0", b"second worker");
    client.json("PUT", API, policy("install", 2));
    updates.tick_at(u64::MAX);
    let status = settled(&client);
    assert_eq!(status["packages"][0]["error"], "repository");
    assert_eq!(status["packages"][1]["installed"], "2.0.0");
    assert!(worker.join("latest.json").is_file());
    config[0].verify(&fixture.root).unwrap();
}

#[test]
#[ignore = "requires the built console, Chromium and Playwright"]
fn package_updates_in_browser() {
    let fixture = Fixture::new();
    fixture.publish(BUNDLE_ID, "1.10.0", b"new distribution");
    fixture.publish(WORKER, "2.0.0", b"new worker");
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web");
    let (admin, _updates, _client) = fixture.serve(&web.join("dist"));
    let result = Command::new(web.join("node_modules/.bin/playwright"))
        .args(["test", "packages.spec.ts", "--reporter=line", "--output"])
        .arg(fixture.root.join("playwright"))
        .current_dir(&web)
        .env(
            "VIBESHINE_PACKAGE_TEST_URL",
            format!("https://{}", admin.local_addr()),
        )
        .status()
        .unwrap();
    assert!(result.success());
}

#[test]
fn signed_download_is_bound_to_the_module_key_and_stored_bytes() {
    let fixture = Fixture::new();
    let directory = fixture.publish(WORKER, "2.0.0", b"worker");
    let metadata = fs::read(directory.join("latest.json")).unwrap();
    let mut configs = crate::capture_plugins::packages(&fixture.root.join("capture.json")).unwrap();
    let package = configs[0].update_package(&fixture.root).unwrap().unwrap();
    let release = package.verify_release(&metadata).unwrap();
    assert!(
        Package::bundle(&fixture.root.join("bundle.json"))
            .unwrap()
            .verify_release(&metadata)
            .is_err()
    );
    configs[0].id = "example.other".into();
    assert!(
        configs[0]
            .update_package(&fixture.root)
            .unwrap()
            .unwrap()
            .verify_release(&metadata)
            .is_err()
    );
    configs[0].id = WORKER.into();
    fs::write(
        fixture.root.join("publisher.pem"),
        SigningKey::from_bytes(&[12; 32])
            .verifying_key()
            .to_public_key_pem(Default::default())
            .unwrap(),
    )
    .unwrap();
    let different_publisher = configs[0].update_package(&fixture.root).unwrap().unwrap();
    assert_ne!(different_publisher.settings_id(), package.settings_id());
    assert!(different_publisher.verify_release(&metadata).is_err());
    package.stage(&release, b"worker".to_vec()).unwrap();
    let store = fs::read_dir(fixture.root.join("store"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(
        store.join(release.filename().trim_end_matches(".bin")),
        b"changed",
    )
    .unwrap();
    assert!(package.install(&release).is_err());
    assert_eq!(package.verified_version().unwrap(), "1.9.0");
    package.stage(&release, b"worker".to_vec()).unwrap();
    package.install(&release).unwrap();
    assert_eq!(package.verified_version().unwrap(), "2.0.0");
    assert!(package.installed_bundle().is_err());
    assert!(package.stage(&release, b"worker".to_vec()).is_err());
}

#[test]
fn staged_privileges_need_approval_before_manual_or_automatic_selection() {
    use vibeshine_module_state::{package_worker, updates::PermissionRequired};

    const PERMISSIONS: &str = "/api/plugins/permissions";
    let fixture = Fixture::new();
    let config = crate::capture_plugins::packages(&fixture.root.join("capture.json")).unwrap();
    let package = config[0].update_package(&fixture.root).unwrap().unwrap();
    let legacy = b"fixture legacy worker".as_slice();
    let path = fixture.publish(WORKER, "2.0.0", legacy);
    let old = package
        .verify_release(&fs::read(path.join("latest.json")).unwrap())
        .unwrap();
    package.stage(&old, legacy.to_vec()).unwrap();
    package.install(&old).unwrap();
    let store = fs::read_dir(fixture.root.join("store"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();

    let (_admin, queue, mut client) = fixture.serve(&fixture.root);
    fixture.login(&mut client);
    let db = vibeshine_module_state::Database::open(&fixture.db.0).unwrap();
    // Record the actual configured deployment, even when the test stub (not
    // an ELF executable) cannot start. No privileges are inferred from it.
    assert!(config[0].verify(&fixture.root).unwrap().run(&db).is_err());
    let image = package_worker(
        b"fixture declared worker".to_vec(),
        br#"{"version":2,"drivers":[],"privileges":{"level":"user"}}"#,
    )
    .unwrap();
    fixture.publish(WORKER, "2.1.0", &image);
    fixture.publish(BUNDLE_ID, "1.10.0", b"independent host bundle");
    client.json("PUT", API, Some(json!({"mode":"install","revision":0})));
    queue.tick_at(u64::MAX);
    let held = settled(&client);
    assert_eq!(held["packages"][0]["installed"], "1.10.0");
    let entry = &held["packages"][1];
    assert_eq!(entry["installed"], "2.0.0");
    assert_eq!(entry["error"], "permissions");
    assert_eq!(entry["downloaded"], true);
    assert_eq!(entry["restartRequired"], false);
    let staged = package.downloaded().unwrap().unwrap();
    assert!(
        package
            .install(&staged)
            .unwrap_err()
            .is::<PermissionRequired>()
    );
    let retry = || Some(json!({"action":"install","id":WORKER}));
    client.json("POST", API, retry());
    assert_eq!(settled(&client)["packages"][1]["error"], "permissions");
    assert_eq!(package.verified_version().unwrap(), "2.0.0");

    let catalog = client.json("GET", PERMISSIONS, None);
    let review = &catalog["reviews"][0];
    assert_eq!(review["status"], "pending");
    assert_eq!(review["request"]["level"], "user");
    let decision = |review: &Value, action: &str| {
        Some(json!({
            "owner":review["owner"], "artifact":review["artifact"], "scope":review["scope"],
            "revision":review["revision"], "action":action, "optional":[]
        }))
    };
    let approval = client.json("PUT", PERMISSIONS, decision(review, "approve"));
    let revoked = client.json("PUT", PERMISSIONS, decision(&approval, "revoke"));
    client.json("POST", API, retry());
    assert_eq!(settled(&client)["packages"][1]["error"], "permissions");
    assert_eq!(package.verified_version().unwrap(), "2.0.0");

    client.json("PUT", PERMISSIONS, decision(&revoked, "approve"));
    client.json("POST", API, retry());
    let selected = settled(&client);
    assert_eq!(selected["packages"][1]["installed"], "2.1.0");
    assert!(selected["packages"][1]["error"].is_null());
    let backup = package
        .verify_release(&fs::read(store.join("previous.json")).unwrap())
        .unwrap();
    assert_eq!(backup, old);
    assert_eq!(
        fs::read(store.join(old.filename().trim_end_matches(".bin"))).unwrap(),
        legacy
    );

    // A higher semver carrying an undeclared image cannot drop the policy.
    fixture.publish(WORKER, "2.2.0", b"legacy again");
    queue.tick_at(u64::MAX);
    assert_eq!(settled(&client)["packages"][1]["error"], "permissions");
    let downgrade = package.downloaded().unwrap().unwrap();
    assert!(
        package
            .install(&downgrade)
            .unwrap_err()
            .is::<PermissionRequired>()
    );
    assert_eq!(package.verified_version().unwrap(), "2.1.0");

    // Even a valid legacy original must not be substituted on a damaged update.
    fixture.original(legacy);
    fs::write(
        store.join(staged.filename().trim_end_matches(".bin")),
        b"changed",
    )
    .unwrap();
    assert!(config[0].verify(&fixture.root).is_err());
}

#[test]
fn direct_updates_cannot_remove_a_configured_request_before_first_launch() {
    let fixture = Fixture::new();
    let image = vibeshine_module_state::package_worker(
        b"configured worker".to_vec(),
        br#"{"version":2,"drivers":[],"privileges":{"level":"admin"}}"#,
    )
    .unwrap();
    fixture.original(&image);
    let config = crate::capture_plugins::packages(&fixture.root.join("capture.json")).unwrap();
    let package = config[0].update_package(&fixture.root).unwrap().unwrap();
    let path = fixture.publish(WORKER, "2.0.0", b"undeclared");
    let candidate = package
        .verify_release(&fs::read(path.join("latest.json")).unwrap())
        .unwrap();
    package.stage(&candidate, b"undeclared".to_vec()).unwrap();
    let error = package.install(&candidate).unwrap_err();
    assert!(error.is::<vibeshine_module_state::updates::PermissionRequired>());
    assert_eq!(package.verified_version().unwrap(), "1.9.0");
    assert_eq!(package.downloaded().unwrap(), Some(candidate));
}
