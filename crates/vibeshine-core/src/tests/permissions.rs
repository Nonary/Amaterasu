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
        "required":[{"interface":"streaming.worker","major":1,"operation":"state"}],
        "optional":[{"interface":"streaming.worker","major":1,"operation":"settings"}]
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

fn optional_read(db: &Database, fixture: &Fixture) {
    use std::fs;
    let key = SigningKey::from_bytes(&[27; 32]);
    let manifest = json!({"version":3, "drivers":[], "privileges":{
        "level":"user","optional":[{"interface":"streaming.worker","major":1,"operation":"file.read.profile"}]
    }});
    let package = package_worker(
        b"review only".to_vec(),
        &serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let signature = key.sign(&signing_message("example.reader", &package).unwrap());
    fs::write(fixture.root.join("reader.worker"), package).unwrap();
    fs::write(fixture.root.join("reader.sig"), signature.to_bytes()).unwrap();
    let profile = fixture.root.join("profile.txt");
    fs::write(&profile, b"host chosen file").unwrap();
    let path = fixture.root.join("reader.json");
    fs::write(&path,json!({
        "worker_account":{"uid":65534,"gid":65534},
        "providers":[], "files":[{"name":"profile","path":profile,"access":"read"}],
        "consumers":[{"grants":[], "package":{"id":"example.reader","pinned_key":"publisher.pem",
                       "signature":"reader.sig","executable":"reader.worker"}}]
    }).to_string()).unwrap();
    let reviews = vibeshine_module_state::session_config::review(db, &path).unwrap();
    assert_eq!(reviews.len(), 1);
    assert!(reviews[0].private_defaults);
    assert_eq!(reviews[0].files["profile"], profile);
    assert_eq!(reviews[0].approved.len(), 2);
}

fn decision(review: &Value, action: &str) -> Value {
    json!({
        "owner":review["owner"],"artifact":review["artifact"],"scope":review["scope"],
        "revision":review["revision"],"action":action,"optional":[]
    })
}

fn pending_combination(fixture: &Fixture) -> (Value, Value, Value) {
    let state = json!({"interface":"streaming.worker","major":1,"operation":"state"});
    let settings = json!({"interface":"streaming.worker","major":1,"operation":"settings"});
    let manifest = json!({"version":2, "drivers":[], "privileges":{
        "level":"user", "required":[state], "optional":[settings]
    }});
    let worker = package_worker(
        b"review only".to_vec(),
        &serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fixture.original(&worker);
    let rules = json!([{
        "id":"review-both", "action":"confirm", "left":[state], "right":[settings]
    }]);
    let graph = fixture.root.join("combinations.json");
    std::fs::write(
        &graph,
        json!({
            "worker_account":{"uid":65534,"gid":65534},
            "permission_combinations":rules,
            "providers":[{
                "interface":"example.session", "major":1, "access":{"private_state":true},
                "package":{"id":super::WORKER,"pinned_key":"publisher.pem",
                           "signature":"original.sig","executable":"original.worker"}
            }]
        })
        .to_string(),
    )
    .unwrap();
    let db = Database::open(&fixture.db.0).unwrap();
    vibeshine_module_state::session_config::review(&db, &graph).unwrap();
    (rules, state, settings)
}

#[test]
fn permission_combinations_require_fresh_consent_over_https() {
    let fixture = Fixture::new();
    let (_admin, _updates, mut client) = fixture.serve(&fixture.root);
    fixture.login(&mut client);
    let (rules, state, settings) = pending_combination(&fixture);
    let catalog = client.json("GET", API, None);
    let review = &catalog["reviews"][0];
    assert_eq!(review["combinations"], rules);
    let mut both = decision(review, "approve");
    both["optional"] = json!([settings]);
    assert!(
        client
            .call("PUT", API, Some(both.clone()))
            .0
            .starts_with("HTTP/1.1 400")
    );
    assert_eq!(client.json("GET", API, None), catalog);
    both["confirm_combinations"] = json!(["review-both"]);
    let approved = client.json("PUT", API, Some(both));
    assert_eq!(approved["status"], "approved");
    assert_eq!(approved["revision"], 2);
    assert_eq!(approved["approved"], review["available"]);
    assert_eq!(approved["confirmed_combinations"], json!(["review-both"]));
    assert_eq!(client.json("GET", API, None)["reviews"][0], approved);

    let revoked = client.json("PUT", API, Some(decision(&approved, "revoke")));
    assert_eq!(revoked["status"], "revoked");
    assert!(revoked.get("confirmed_combinations").is_none());
    let mut retry = decision(&revoked, "approve");
    retry["optional"] = json!([settings]);
    assert!(
        client
            .call("PUT", API, Some(retry))
            .0
            .starts_with("HTTP/1.1 400")
    );
    let single = client.json("PUT", API, Some(decision(&revoked, "approve")));
    assert_eq!(single["status"], "approved");
    assert_eq!(single["approved"], json!([state]));
    assert!(single.get("confirmed_combinations").is_none());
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

fn pending_expansion(db: &Database) {
    use vibeshine_module_state::permissions::{Action, Decision, decide};
    let key = SigningKey::from_bytes(&[37; 32]);
    let publisher = key
        .verifying_key()
        .to_public_key_pem(Default::default())
        .unwrap();
    let id = "example.updated";
    let review = |required: Value| {
        let manifest = json!({"version":2, "drivers":[], "privileges":{
            "level":"user","required":required,
            "optional":[{"interface":"streaming.worker","major":1,"operation":"settings"}]
        }});
        let bytes = package_worker(vec![1], &serde_json::to_vec(&manifest).unwrap()).unwrap();
        let signature = key.sign(&signing_message(id, &bytes).unwrap());
        VerifiedModule::verify(id, &publisher, bytes, &signature.to_bytes())
            .unwrap()
            .review_standalone(db, false)
            .unwrap()
            .unwrap()
    };
    let v1 = review(json!([]));
    decide(
        db,
        Decision {
            owner: v1.owner,
            artifact: v1.artifact,
            scope: v1.scope,
            revision: v1.revision,
            action: Action::Approve,
            optional: v1.request.optional,
            confirm_combinations: vec![],
        },
    )
    .unwrap();
    review(json!([{"interface":"streaming.worker","major":1,"operation":"state"}]));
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
    pending_combination(&fixture);
    pending_expansion(&db);
    optional_read(&db, &fixture);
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
    let reader = reviews
        .iter()
        .find(|r| r.owner.ends_with(":example.reader"))
        .unwrap();
    assert_eq!(reader.status, Status::Approved);
    assert_eq!(reader.approved.len(), 3);
    assert!(
        reader
            .approved
            .iter()
            .any(|op| op.operation == "file.read.profile")
    );
    let combined = reviews
        .iter()
        .find(|r| r.owner.ends_with(":example.observer"))
        .unwrap();
    assert_eq!(combined.status, Status::Approved);
    assert_eq!(combined.confirmed_combinations, ["review-both"]);
    assert_eq!(status(":example.admin"), Status::Denied);
    assert_eq!(status(":example.root"), Status::Unsupported);
    assert_eq!(status(":example.native"), Status::Denied);
    let updates = reviews
        .iter()
        .filter(|r| r.owner.ends_with(":example.updated"))
        .collect::<Vec<_>>();
    assert_eq!(updates.len(), 2);
    assert!(updates.iter().all(|r| r.status == Status::Approved));
    assert!(updates.iter().any(|r| r.approved.len() == 2));
}
