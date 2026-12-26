//! Exercise operator decisions through the loopback management TLS boundary.
use super::Fixture;
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use serde_json::{Value, json};
use vibeshine_module_state::{Database, VerifiedModule, package_worker, signing_message};

const API: &str = "/api/plugins/permissions";

fn pending(db: &Database, level: &str) {
    let key = SigningKey::from_bytes(&[37; 32]);
    let publisher = key
        .verifying_key()
        .to_public_key_pem(Default::default())
        .unwrap();
    let manifest = json!({"version":2, "drivers":[], "privileges":{
        "level":level,
        "required":[{"interface":"vibeshine.worker","major":1,"operation":"state"}],
        "optional":[{"interface":"vibeshine.worker","major":1,"operation":"settings"}]
    }});
    let bytes = package_worker(
        b"review fixture".to_vec(),
        &serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let id = format!("example.{level}");
    let signature = key.sign(&signing_message(&id, &bytes).unwrap());
    let worker = VerifiedModule::verify(&id, &publisher, bytes, &signature.to_bytes()).unwrap();
    assert!(worker.run(db).is_err());
}

// The HTTPS fixture only queues a signed package. It never requests real
// elevation or executes the image.
fn pending_native(db: &Database, fixture: &Fixture) {
    use std::fs;
    let key = SigningKey::from_bytes(&[27; 32]);
    let package = package_worker(
        b"review only".to_vec(),
        br#"{"version":2,"drivers":[],"privileges":{"level":"root"}}"#,
    )
    .unwrap();
    let signature = key.sign(&signing_message("example.native", &package).unwrap());
    fs::write(fixture.root.join("worker"), package).unwrap();
    fs::write(fixture.root.join("plugin.sig"), signature.to_bytes()).unwrap();
    let path = fixture.root.join("native.json");
    fs::write(
        &path,
        json!({"providers":[{
            "execution":"root", "interface":"example.native", "major":1,
            "package":{"id":"example.native","pinned_key":"publisher.pem",
                       "signature":"plugin.sig","executable":"worker"}
        }]})
        .to_string(),
    )
    .unwrap();
    vibeshine_module_state::session_config::review(db, &path).unwrap();
}

fn decision(review: &Value, action: &str) -> Value {
    json!({
        "owner":review["owner"],"artifact":review["artifact"],"scope":review["scope"],
        "revision":review["revision"],"action":action,"optional":[]
    })
}

#[test]
fn permission_reviews_require_an_operator_and_the_current_revision() {
    let fixture = Fixture::new();
    let (_admin, _updates, mut client) = fixture.serve(&fixture.root);
    assert!(client.call("GET", API, None).0.starts_with("HTTP/1.1 401"));
    fixture.login(&mut client);
    assert_eq!(client.json("GET", API, None), json!({"reviews":[]}));
    let routes = client.json("GET", "/api/token/routes", None);
    assert!(
        !routes["routes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["path"] == API)
    );

    let db = Database::open(&fixture.db.0).unwrap();
    pending(&db, "user");
    let catalog = client.json("GET", API, None);
    let review = &catalog["reviews"][0];
    assert_eq!(review["status"], "pending");
    assert_eq!(review["request"]["level"], "user");
    let approval = decision(review, "approve");
    let csrf = std::mem::take(&mut client.csrf);
    assert!(
        client
            .call("PUT", API, Some(approval.clone()))
            .0
            .starts_with("HTTP/1.1 400")
    );
    client.csrf = csrf;
    let mut forged = approval.clone();
    forged["level"] = json!("admin");
    assert!(
        client
            .call("PUT", API, Some(forged))
            .0
            .starts_with("HTTP/1.1 400")
    );
    let denied = client.json("PUT", API, Some(decision(review, "deny")));
    assert_eq!(denied["status"], "denied");
    assert!(
        client
            .call("PUT", API, Some(approval))
            .0
            .starts_with("HTTP/1.1 409")
    );
    let mut select = decision(&denied, "approve");
    select["optional"] = denied["request"]["optional"].clone();
    let approved = client.json("PUT", API, Some(select));
    assert_eq!(approved["status"], "approved");
    assert_eq!(approved["approved"].as_array().unwrap().len(), 2);
    assert_eq!(approved["approved"], approved["available"]);
    let revoked = client.json("PUT", API, Some(decision(&approved, "revoke")));
    assert_eq!(revoked["status"], "revoked");
    assert_eq!(revoked["approved"], json!([]));
    assert_eq!(client.json("GET", API, None)["reviews"][0], revoked);

    pending(&db, "admin");
    let catalog = client.json("GET", API, None);
    let admin = catalog["reviews"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["request"]["level"] == "admin")
        .unwrap();
    assert!(
        client
            .call("PUT", API, Some(decision(admin, "approve")))
            .0
            .starts_with("HTTP/1.1 400")
    );
    assert_eq!(client.json("GET", API, None), catalog);
    // Local approval still allows the operator to revoke in the console.
    let local = vibeshine_module_state::permissions::decide_local(
        &db,
        serde_json::from_value(decision(admin, "approve")).unwrap(),
    )
    .unwrap();
    let revoke = decision(&serde_json::to_value(local).unwrap(), "revoke");
    assert_eq!(client.json("PUT", API, Some(revoke))["status"], "revoked");

    pending(&db, "root");
    let catalog = client.json("GET", API, None);
    let root = catalog["reviews"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["request"]["level"] == "root")
        .unwrap();
    assert_eq!(root["status"], "unsupported");
    assert!(
        client
            .call("PUT", API, Some(decision(root, "approve")))
            .0
            .starts_with("HTTP/1.1 400")
    );

    pending_native(&db, &fixture);
    let catalog = client.json("GET", API, None);
    let native = catalog["reviews"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["isolation"]["backend"] == "native")
        .unwrap();
    assert_eq!(native["status"], "pending");
    assert_eq!(native["isolation"]["active"], 0);
    assert!(native.get("launch_pin").is_none());
    assert!(
        client
            .call("PUT", API, Some(decision(native, "approve")))
            .0
            .starts_with("HTTP/1.1 400")
    );
    assert_eq!(client.json("GET", API, None), catalog);
    let denied = client.json("PUT", API, Some(decision(native, "deny")));
    assert_eq!(denied["status"], "denied");
}

#[test]
#[ignore = "requires the built web console, Playwright and Chromium"]
fn permissions_in_browser() {
    use std::{
        path::{Path, PathBuf},
        process::Command,
    };
    use vibeshine_module_state::permissions::{Status, list};
    let fixture = Fixture::new();
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web");
    let assets = std::env::var_os("VIBESHINE_PERMISSIONS_WEB")
        .map(PathBuf::from)
        .unwrap_or_else(|| web.join("dist"));
    let (admin, _updates, _client) = fixture.serve(&assets);
    let db = Database::open(&fixture.db.0).unwrap();
    for level in ["user", "admin", "root"] {
        pending(&db, level);
    }
    pending_native(&db, &fixture);
    let result = Command::new(web.join("node_modules/.bin/playwright"))
        .args(["test", "permissions.spec.ts", "--reporter=line", "--output"])
        .arg(fixture.root.join("playwright"))
        .current_dir(&web)
        .env(
            "VIBESHINE_PERMISSION_TEST_URL",
            format!("https://{}", admin.local_addr()),
        )
        .status()
        .unwrap();
    assert!(result.success());
    let reviews = list(&db).unwrap();
    let status = |module: &str| {
        reviews
            .iter()
            .find(|r| r.owner.ends_with(module))
            .unwrap()
            .status
            .clone()
    };
    assert_eq!(status(":example.user"), Status::Revoked);
    assert_eq!(status(":example.admin"), Status::Denied);
    assert_eq!(status(":example.root"), Status::Unsupported);
    assert_eq!(status(":example.native"), Status::Denied);
}
