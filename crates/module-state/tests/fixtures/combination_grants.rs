//! The host witnesses the exact bytes delivered by a signed file reader.
use super::*;
use std::{fs, net::UdpSocket};
use vibeshine_module_state::session_config;
use vibeshine_sdk::privileges::{FileAction, NetworkTransport};
use vibeshine_sdk_security::CombinationAction;

const CONSENT: &str = "network-file-read";

pub(super) fn exercise(db: &Database, path: &Path) -> Result<(), Error> {
    let dir = path.with_extension("combinations");
    fs::create_dir(&dir)?;
    let result = configured(db, path, &dir);
    fs::remove_dir_all(&dir)?;
    result
}

fn configured(db: &Database, database: &Path, dir: &Path) -> Result<(), Error> {
    let sink = UdpSocket::bind("127.0.0.1:0")?;
    let peer = sink.local_addr()?;
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce)?;
    let bytes = serde_json::to_vec(&(peer, nonce))?;
    let report = dir.join("report");
    fs::write(&report, &bytes)?;
    let read = FileAction::Read.operation("report")?;
    let send = NetworkTransport::Udp.operation("report")?;
    let id = "fixture.report";
    let key = SigningKey::from_bytes(&[51; 32]);
    let image = package_worker(
        test_worker_image()?,
        &serde_json::to_vec(&json!({
            "version":2, "drivers":[], "privileges":{"required":[read],"optional":[send]}
        }))?,
    )?;
    fs::write(
        dir.join("pub"),
        key.verifying_key().to_public_key_pem(Default::default())?,
    )?;
    fs::write(
        dir.join("sig"),
        key.sign(&signing_message(id, &image)?).to_bytes(),
    )?;
    fs::write(dir.join("worker"), image)?;
    let graph = dir.join("graph.json");
    let mut config = json!({
        "providers":[],
        "files":[{"name":"report","path":report,"access":"read"}],
        "consumers":[{
            "package":{"id":id,"pinned_key":"pub","signature":"sig","executable":"worker"},
            "grants":[],
            "media":{"peers":[{"name":"report","transport":"udp","peer":peer}]}
        }]
    });
    fs::write(&graph, serde_json::to_vec(&config)?)?;
    let pending = session_config::review(db, &graph)?.remove(0);
    assert_eq!(pending.combinations.len(), 1);
    let rule = &pending.combinations[0];
    assert_eq!(rule.id, CONSENT);
    assert_eq!(rule.action, CombinationAction::Confirm);
    assert_eq!(rule.left, std::slice::from_ref(&read));
    assert_eq!(rule.right, std::slice::from_ref(&send));
    let approve_pair = |r: &Review| {
        permissions::decide(
            db,
            Decision {
                owner: r.owner.clone(),
                artifact: r.artifact.clone(),
                scope: r.scope.clone(),
                revision: r.revision,
                action: Action::Approve,
                optional: vec![send.clone()],
                confirm_combinations: vec![CONSENT.into()],
            },
        )
    };
    assert!(decide(db, &pending, Action::Approve, std::slice::from_ref(&send)).is_err());
    assert!(session_config::run(database, &graph).is_err());
    let permitted = approve_pair(&pending)?;
    assert_eq!(permitted.confirmed_combinations, [CONSENT]);
    session_config::run(database, &graph)?;
    sink.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut packet = [0; 256];
    let n = sink.recv(&mut packet)?;
    assert_eq!(&packet[..n], bytes);

    // Keep the old approval in force. The exact same worker and endpoints
    // now need a separate decision because the deployment policy changed.
    config["permission_combinations"] = json!([{
        "id":"forbid-export","action":"deny","left":[read],"right":[send]
    }]);
    fs::write(&graph, serde_json::to_vec(&config)?)?;
    let restricted = session_config::review(db, &graph)?.remove(0);
    assert_eq!(restricted.artifact, permitted.artifact);
    assert_ne!(restricted.scope, permitted.scope);
    assert_eq!(restricted.status, Status::Pending);
    assert!(
        restricted
            .combinations
            .iter()
            .any(|rule| { rule.id == "forbid-export" && rule.action == CombinationAction::Deny })
    );
    assert!(approve_pair(&restricted).is_err());
    assert!(session_config::run(database, &graph).is_err());
    let local = decide(db, &restricted, Action::Approve, &[])?;
    assert_eq!(local.approved, [read]);
    assert!(local.confirmed_combinations.is_empty());
    session_config::run(database, &graph)?;
    sink.set_nonblocking(true)?;
    assert_eq!(
        sink.recv(&mut packet).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );

    let revoked = decide(db, &permitted, Action::Revoke, &[])?;
    assert!(revoked.confirmed_combinations.is_empty());
    assert!(decide(db, &revoked, Action::Approve, &[send]).is_err());
    println!(
        "Signed file and network consent, delivery, deployment denial and read-only use passed."
    );
    Ok(())
}
