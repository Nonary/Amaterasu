//! Signed local repository, real management HTTPS and a fresh runtime after install.
use super::{management::Client, *};
use ed25519_dalek::{
    SigningKey,
    pkcs8::{EncodePrivateKey, EncodePublicKey},
};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
use vibeshine_module_state::updates::{BUNDLE_ID, Package};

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

    fn serve(&self, assets: &Path) -> (AdminService, PackageUpdates, Client) {
        let (admin, queue, client, _) = self.serve_with_manager(assets);
        (admin, queue, client)
    }

    fn serve_with_manager(
        &self,
        assets: &Path,
    ) -> (AdminService, PackageUpdates, Client, crate::PluginManager) {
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
        (admin, queue, client, pairing.plugin_manager().clone())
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

fn onboard(client: &mut Client) {
    client.csrf = client.json("GET", "/api/csrf-token", None)["csrf_token"]
        .as_str()
        .unwrap()
        .into();
    client.json("POST", "/api/password", Some(json!({
        "newUsername":"operator","newPassword":"integration-test-password","confirmNewPassword":"integration-test-password"
    })));
    client.login();
}

#[test]
fn console_and_the_sdk_share_a_live_catalog_and_freeze_each_stream() {
    use vibeshine_sdk::{outcome::Decision, settings::Field};

    let fixture = Fixture::new();
    let (_admin, _queue, mut client, manager) = fixture.serve_with_manager(&fixture.root);
    let mut stage = manager.stage::<[u8]>();
    let id = "example.brightness";
    stage
        .register(
            id,
            "Brightness",
            [Field::integer("gain", "Gain", 1, 1..=8)],
            |snapshot, _| {
                let gain = snapshot.get::<u8>("gain")?;
                Ok(move |frame: &mut [u8], decision: &mut Decision| {
                    for byte in frame {
                        *byte = byte.saturating_add(gain);
                    }
                    decision.fulfill(Ok(()))
                })
            },
        )
        .unwrap();
    let mut original = stage.open();
    let path = "/api/plugins/settings";
    assert!(client.call("GET", path, None).0.starts_with("HTTP/1.1 401"));
    onboard(&mut client);
    let catalog = client.json("GET", path, None);
    let plugin = catalog["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == id)
        .unwrap();
    assert_eq!(plugin["values"], json!({"enabled":false, "gain":1}));
    let uri = format!("{path}/{id}");
    let edit = Some(json!({"revision":plugin["revision"],"values":{"enabled":true,"gain":7}}));
    let saved = client.json("PUT", &uri, edit.clone());
    assert!(client.call("PUT", &uri, edit).0.starts_with("HTTP/1.1 409"));
    assert_eq!(saved["revision"], manager.snapshot(id).unwrap().revision);
    let mut active = stage.open();
    manager
        .set_enabled(id, saved["revision"].as_u64().unwrap(), false)
        .unwrap();
    let catalog = client.json("GET", path, None);
    let plugin = catalog["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == id)
        .unwrap();
    assert_eq!(plugin["values"], json!({"enabled":false, "gain":7}));
    let mut frame = [10, 252];
    original.process(&mut frame).unwrap();
    assert_eq!(frame, [10, 252]);
    active.process(&mut frame).unwrap();
    assert_eq!(frame, [17, 255]);
    stage.open().process(&mut frame).unwrap();
    assert_eq!(frame, [17, 255]);
}

#[test]
fn console_selects_wrapped_application_or_alternate_for_the_next_stream() {
    use vibeshine_module_state::operation::Next;
    use vibeshine_sdk::outcome::Decision;
    let fixture = Fixture::new();
    let (_admin, _updates, mut client, manager) = fixture.serve_with_manager(&fixture.root);
    let mut builder = manager.operation::<u32, u32>("example.rate", "Rate");
    builder
        .decorate("example.limit", "Limit", [], |_, _| {
            Ok(
                |rate: &mut u32, next: Next<'_, u32, u32>, _: &mut Decision| {
                    Ok(next.call(rate)?.min(35_000))
                },
            )
        })
        .unwrap();
    builder
        .replace("example.economy", "Economy", [], |_, _| {
            Ok(|rate: &mut u32, decision: &mut Decision| decision.fulfill(Ok(*rate / 2)))
        })
        .unwrap();
    let rate = builder.register().unwrap();
    let start = || rate.bind(|value| Ok(*value)).unwrap();
    let mut original = start();
    onboard(&mut client);
    let path = "/api/plugins/settings";
    let catalog = client.json("GET", path, None);
    let page = |id: &str| {
        catalog["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == id)
            .unwrap()
    };
    assert_eq!(page("example.rate")["values"]["provider"], "example.rate");
    let limiter =
        Some(json!({"revision":page("example.limit")["revision"],"values":{"enabled":true}}));
    client.json("PUT", &format!("{path}/example.limit"), limiter);
    let mut wrapped = start();
    let uri = format!("{path}/example.rate");
    let edit = Some(
        json!({"revision":page("example.rate")["revision"],"values":{"provider":"example.economy"}}),
    );
    let new = client.json("PUT", &uri, edit.clone());
    assert!(client.call("PUT", &uri, edit).0.starts_with("HTTP/1.1 409"));
    let mut alternate = start();
    client.json(
        "PUT",
        &uri,
        Some(json!({"revision":new["revision"],"values":{"provider":"example.rate"}})),
    );
    let mut restored = start();
    for (stream, expected) in [
        (&mut original, 40_000),
        (&mut wrapped, 35_000),
        (&mut alternate, 20_000),
        (&mut restored, 35_000),
    ] {
        assert_eq!(stream.call(&mut 40_000).unwrap().result, expected);
    }
}

#[test]
fn signed_updates_persist_reject_tampering_and_continue_independently() {
    let fixture = Fixture::new();
    let bundle = fixture.publish(BUNDLE_ID, "1.10.0", b"new distribution");
    let worker = fixture.publish(WORKER, "1.11.0", b"new worker");
    let (admin, updates, mut client) = fixture.serve(&fixture.root);
    assert!(client.call("GET", API, None).0.starts_with("HTTP/1.1 401"));
    onboard(&mut client);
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
