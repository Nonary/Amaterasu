//! The incoming worker and the Admin provider are separate signed processes.
//! The host reads the setting independently of both workers' replies.
use super::*;
use vibeshine_sdk::{
    interfaces::{Services, worker::CallId},
    settings::{
        Field, FieldKind, PeerEdits, Schema,
        peer::{Reply, Setting},
    },
};
use vibeshine_sdk_security::Decision as AccessDecision;

const SET: Setting<bool> = Setting::new("chain.target", 1, "enabled");
const VIEW: Method<(), ()> = Method::new("chain.target", 1, 0, "view");
const ASK: Method<(), bool> = Method::new("chain.proxy", 1, 0, "request");
const RELAY: Method<(), bool> = Method::new("chain.relay", 1, 0, "request");

pub(super) fn handles(grants: &EffectiveGrants) -> bool {
    grants
        .operations()
        .iter()
        .any(|op| op.interface.starts_with("chain."))
}

pub(super) fn serve(grants: &EffectiveGrants) -> Result<(), Error> {
    if grants.allows(ASK.interface, 1, ASK.operation) {
        return Worker::run_with_context(|host, _, decision| -> Result<(), Error> {
            let permitted =
                grants.level() == Level::Admin && grants.operations().contains(&SET.grant());
            if grants.allows(RELAY.interface, 1, RELAY.operation) {
                assert!(!RELAY.call(host, &())?);
            }
            assert_eq!(ASK.call(host, &())?, permitted);
            decision.fulfill(Ok(()))
        });
    }
    assert_eq!(grants.level(), Level::Admin);
    let host = private()?;
    let mut router = Router::new(ASK.interface, 1, 0);
    router.add(ASK, move |_, (), decision| {
        let id = CallId::current().unwrap();
        let result = std::thread::spawn(move || {
            id.run(|| match SET.revision(host) {
                Err(InterfaceError::Denied) => {
                    assert_eq!(
                        host.resolve(&VIEW.requirement()),
                        Err(InterfaceError::Denied)
                    );
                    assert_eq!(SET.set(host, 1, true), Err(InterfaceError::Denied));
                    false
                }
                Ok(rev) => {
                    assert_eq!(SET.set(host, rev, true), Ok(Reply::Revision(rev + 1)));
                    true
                }
                other => panic!("unexpected revision response: {other:?}"),
            })
        })
        .join()
        .unwrap();
        Ok(decision.fulfill(result))
    })?;
    router.publish()?;
    Ok(())
}

fn approve(db: &Database, suffix: &str) -> Result<(), Error> {
    let r = review(db, suffix)?;
    permissions::decide_local(
        db,
        Decision {
            owner: r.owner,
            artifact: r.artifact,
            scope: r.scope,
            revision: r.revision,
            action: Action::Approve,
            confirm_combinations: vec![],
            optional: vec![],
        },
    )?;
    Ok(())
}

pub(super) fn exercise(db: &Database) -> Result<(), Error> {
    let settings = PluginSettings::new(db.clone());
    let reader = settings.register_builtin_with_peer_edits(
        "chain.target",
        Schema::from_fields(
            "Target",
            [Field {
                key: "enabled".into(),
                label: "Enabled".into(),
                description: None,
                kind: FieldKind::Boolean { default: false },
            }],
        )?,
        PeerEdits::AdminOnly,
    )?;
    let mut graph = SessionInterfaces::new(None)?.with_settings(settings);
    graph.register_builtin("chain.target", VIEW.interface, 1, &[], |_, _| {
        let mut router = Router::new(VIEW.interface, 1, 0);
        router.add(VIEW, |_, (), decision| decision.fulfill(Ok(())))?;
        Ok(router)
    })?;
    let proxy = signed_at("chain.proxy", Level::Admin, &[SET.grant()], &[])?;
    let register = |graph: &mut SessionInterfaces| {
        graph.register_with_access(
            &proxy,
            ASK.interface,
            1,
            &WorkerMedia::default(),
            &WorkerAccess {
                grants: vec![SET.grant()],
                private_state: false,
            },
        )
    };
    assert!(register(&mut graph).is_err());
    approve(db, ":chain.proxy")?;
    register(&mut graph)?;
    graph.register_builtin(
        "chain.relay",
        RELAY.interface,
        1,
        &[Grant::method(ASK)],
        |_, services| {
            let mut router = Router::new(RELAY.interface, 1, 0);
            router.add(RELAY, move |_, (), decision| {
                Ok(decision.fulfill(ASK.call(services.as_ref(), &())?))
            })?;
            Ok(router)
        },
    )?;
    let initial = reader.snapshot()?.revision;
    for (id, level, field) in [
        ("chain.user", Level::User, true),
        ("chain.narrow", Level::Admin, false),
        ("chain.operator", Level::Admin, true),
    ] {
        let mut grants = vec![Grant::method(ASK), Grant::method(RELAY)];
        if field {
            grants.push(SET.grant());
        }
        let client = signed_at(id, level, &grants, &[])?;
        assert!(graph.run_consumer(db, &client, &grants).is_err());
        approve(db, &format!(":{id}"))?;
        graph.run_consumer(db, &client, &grants)?;
        let expected = level == Level::Admin && field;
        let snapshot = reader.snapshot()?;
        assert_eq!(snapshot.revision, initial + u64::from(expected));
        assert_eq!(snapshot.get::<bool>("enabled")?, expected);
        let calls = graph.recent_calls();
        assert!(calls.iter().any(|row| row.chain.len() == 3
            && row.chain[0].owner.ends_with(id)
            && row.chain[1].owner == "builtin:chain.relay"
            && row.chain[2].owner.ends_with(":chain.proxy")
            && row.effect == SET.grant()
            && row.decision == AccessDecision::Unapproved));
    }
    println!(
        "Signed User and Admin callers, nested callbacks and independent Admin setting readback passed."
    );
    Ok(())
}
