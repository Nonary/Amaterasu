//! Real provider and consuming workers, with host-side readback and revocation.
use super::*;
use vibeshine_sdk::{
    interfaces::Services,
    settings::{
        Field, FieldKind, PeerEdits, Schema,
        peer::{Reply, Setting},
        worker,
    },
};

const ENABLED: Setting<bool> = Setting::new("fixture.preferences", 1, "enabled");
const OTHER: Setting<bool> = Setting::new("fixture.preferences", 1, "other");
const GET: Method<(), bool> = Method::new("fixture.preferences", 1, 0, "enabled");
const POLICY: Method<PeerEdits, ()> = Method::new("fixture.preferences", 1, 0, "policy");

fn schema() -> Schema {
    Schema::from_fields(
        "Preferences",
        ["enabled", "other"].map(|key| Field {
            key: key.into(),
            label: key.into(),
            description: None,
            kind: FieldKind::Boolean { default: false },
        }),
    )
    .unwrap()
}

pub(super) fn handles(grants: &EffectiveGrants) -> bool {
    grants.allows(WORKER_INTERFACE, WORKER_MAJOR, "settings")
        || grants.allows(GET.interface, 1, &ENABLED.grant().operation)
}

pub(super) fn serve(grants: &EffectiveGrants) -> Result<(), Error> {
    if grants.allows(WORKER_INTERFACE, WORKER_MAJOR, "settings") {
        worker::register(schema())?;
        let mut router = Router::new(GET.interface, 1, 0);
        router.add(GET, |_, (), decision| {
            let snapshot = worker::reader().snapshot().unwrap();
            assert!(!snapshot.get::<bool>("other").unwrap());
            Ok(decision.fulfill(snapshot.get("enabled").unwrap()))
        })?;
        router.add(POLICY, |caller, edits, decision| {
            assert_eq!(caller, "builtin:preferences.test");
            worker::register_with_peer_edits(schema(), edits).unwrap();
            decision.fulfill(Ok(()))
        })?;
        router.publish()?;
    } else {
        Worker::run_with_context(|host, _, decision| -> Result<(), Error> {
            let grant = ENABLED.grant();
            assert!(grants.allows(GET.interface, 1, &grant.operation));
            if !grants.allows(GET.interface, 1, GET.operation) {
                // A field grant alone never overrides an owner or level restriction.
                assert_eq!(ENABLED.revision(host), Err(InterfaceError::Denied));
                assert_eq!(ENABLED.set(host, 1, false), Err(InterfaceError::Denied));
                return decision.fulfill(Ok(()));
            }
            let visible = host.resolve(&GET.requirement())?;
            assert!(visible.operations.contains(&grant.operation));
            assert!(!visible.operations.contains(&OTHER.grant().operation));
            assert_eq!(OTHER.revision(host), Err(InterfaceError::Denied));
            let revision = ENABLED.revision(host)?;
            assert_eq!(
                Setting::new(GET.interface, 1, "enabled").set(host, revision, "yes"),
                Err(InterfaceError::InvalidPayload)
            );
            let value = grants.level() == Level::User;
            assert_eq!(
                ENABLED.set(host, revision, value)?,
                Reply::Revision(revision + 1)
            );
            assert_eq!(ENABLED.set(host, revision, !value)?, Reply::Conflict);
            assert_eq!(GET.call(host, &())?, value);
            decision.fulfill(Ok(()))
        })?;
    }
    Ok(())
}

pub(super) fn exercise(db: &Database) -> Result<(), Error> {
    let mut registry = session(db)?;
    let settings = Operation {
        interface: WORKER_INTERFACE.into(),
        major: WORKER_MAJOR,
        operation: "settings".into(),
    };
    // A host service called as a result of a callback also needs approval.
    const IMPORT: Method<(), ()> = Method::new("fixture.resource", 1, 0, "read");
    let provider = signed("peer.target", &[settings, Operation::method(IMPORT)], &[])?;
    let access = WorkerAccess {
        grants: vec![Operation::method(IMPORT)],
        ..Default::default()
    };
    let register = |registry: &mut SessionInterfaces| {
        registry.register_with_access(
            &provider,
            GET.interface,
            1,
            &WorkerMedia::default(),
            &access,
        )
    };
    assert!(register(&mut registry).is_err());
    let approved = decide(db, &review(db, ":peer.target")?, Action::Approve, &[])?;
    register(&mut registry)?;
    let authorized = |op| {
        registry.permits_callback_service(
            "builtin:preferences.test",
            GET,
            &approved.owner,
            &IMPORT.requirement(),
            op,
        )
    };
    assert!(authorized("read"));
    assert!(!authorized("write"));
    let grants = [Operation::method(GET), ENABLED.grant()];
    let caller = signed("peer.caller", &grants, &[])?;
    assert!(registry.run_consumer(db, &caller, &grants).is_err());
    decide(db, &review(db, ":peer.caller")?, Action::Approve, &[])?;
    registry.run_consumer(db, &caller, &grants)?;
    let admin = [Operation::method(POLICY), Operation::method(GET)];
    let control = registry.builtin("preferences.test", &admin)?;
    assert!(GET.call(&control, &())?);
    assert_eq!(ENABLED.revision(&control), Err(InterfaceError::Denied));
    let client = registry.builtin("peer.viewer", &grants)?;
    let old = ENABLED.revision(&client)?;
    let field = [ENABLED.grant()];
    let restricted = signed("peer.restricted", &field, &[])?;
    assert!(registry.run_consumer(db, &restricted, &field).is_err());
    decide(db, &review(db, ":peer.restricted")?, Action::Approve, &[])?;
    for policy in [PeerEdits::Deny, PeerEdits::AdminOnly] {
        POLICY.call(&control, &policy)?;
        registry.run_consumer(db, &restricted, &field)?;
        assert_eq!(client.resolve(&GET.requirement())?.operations, ["enabled"]);
        assert_eq!(
            ENABLED.set(&client, old, false),
            Err(InterfaceError::Denied)
        );
        assert!(GET.call(&client, &())?);
    }
    let elevated = signed_at("peer.admin", Level::Admin, &grants, &[])?;
    assert!(registry.run_consumer(db, &elevated, &grants).is_err());
    let review = review(db, ":peer.admin")?;
    assert!(decide(db, &review, Action::Approve, &[]).is_err());
    permissions::decide_local(
        db,
        Decision {
            owner: review.owner,
            artifact: review.artifact,
            scope: review.scope,
            revision: review.revision,
            action: Action::Approve,
            confirm_combinations: vec![],
            optional: vec![],
        },
    )?;
    registry.run_consumer(db, &elevated, &grants)?;
    assert!(!GET.call(&control, &())?);
    POLICY.call(&control, &PeerEdits::Allow)?;
    assert_eq!(ENABLED.set(&client, old, false)?, Reply::Conflict);
    let current = ENABLED.revision(&client)?;
    assert_eq!(
        ENABLED.set(&client, current, true)?,
        Reply::Revision(current + 1)
    );
    assert!(GET.call(&control, &())?);
    decide(db, &approved, Action::Revoke, &[])?;
    assert!(!authorized("read"));
    assert!(ENABLED.set(&client, current + 1, true).is_err());
    println!(
        "Signed peer settings, opt-out, validation, stale edits, target revocation and live readback passed."
    );
    Ok(())
}
