//! Exercise a file-configured Admin method with an independent host witness.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    fs,
    num::NonZeroUsize,
    sync::{Arc, mpsc},
    thread,
};
use vibeshine::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog};
use vibeshine_module_state::session_config;
use vibeshine_sdk::{
    logging::{FailureAction, Warning},
    outcome::Decision as Outcome,
};

const SUBMIT: Method<(u32, bool), ()> = Method::new("job.proxy", 1, 0, "submit");
const DONE: Method<(), Option<bool>> = Method::new("job.proxy", 1, 0, "done");
const APPLY: Method<u32, u32> = Method::new("job.target", 1, 0, "apply");

pub(super) fn handles(grants: &EffectiveGrants) -> bool {
    grants.allows(APPLY.interface, 1, APPLY.operation)
}

pub(super) fn serve() -> Result<(), Error> {
    let mut router = Router::new(SUBMIT.interface, 1, 0);
    let host = private()?;
    let (tx, rx) = mpsc::channel();
    router.add_with_context(SUBMIT, move |_, (value, success), ctx, decision| {
        assert_eq!(APPLY.call(host, &value), Err(InterfaceError::Denied));
        let receipt = APPLY.defer(host, &value)?;
        let tx = tx.clone();
        thread::spawn(move || {
            let end = Instant::now() + Duration::from_secs(3);
            let committed = loop {
                match APPLY.run_deferred(host, receipt) {
                    Err(InterfaceError::Busy) if Instant::now() < end => {
                        thread::sleep(Duration::from_millis(2))
                    }
                    Err(InterfaceError::Denied) => break false,
                    Ok(reply) => {
                        assert_eq!(reply.result, Ok(value + 1));
                        assert_eq!(reply.decision, Outcome::fulfilled());
                        break true;
                    }
                    other => panic!("unexpected dispatch result: {other:?}"),
                }
            };
            tx.send(committed).unwrap();
        });
        if !success {
            *decision = Outcome::explained(
                ctx.logger(),
                Warning::new(
                    "Could not accept the queued request",
                    "The fixture cancelled submission",
                    "The host must abandon this request.",
                )
                .for_operation("job.submit", FailureAction::FailOperation),
            );
            return Err(InterfaceError::ProviderFailed);
        }
        decision.fulfill(Ok(()))
    })?;
    router.add(DONE, move |_, (), decision| {
        Ok(decision.fulfill(rx.try_recv().ok()))
    })?;
    router.publish()?;
    Ok(())
}

pub(super) fn exercise(db: &Database, path: &Path) -> Result<(), Error> {
    let dir = path.with_extension("deferred");
    fs::create_dir(&dir)?;
    let result = configured(db, &dir);
    fs::remove_dir_all(&dir)?;
    result
}

fn configured(db: &Database, directory: &Path) -> Result<(), Error> {
    let key = SigningKey::from_bytes(&[49; 32]);
    let id = "fixture.deferred";
    let fingerprint =
        data_encoding::HEXLOWER.encode(&Sha256::digest(key.verifying_key().as_bytes()));
    let owner = format!("publisher:{fingerprint}:{id}");
    let effect = Grant::method(APPLY);
    let package = package_worker(
        VerifiedModule::read_artifact(&std::env::current_exe()?)?,
        &serde_json::to_vec(
            &json!({"version":2,"drivers":[],"privileges":{"level":"admin","required":[effect]}}),
        )?,
    )?;
    fs::write(
        directory.join("public.pem"),
        key.verifying_key().to_public_key_pem(Default::default())?,
    )?;
    fs::write(
        directory.join("signature"),
        key.sign(&signing_message(id, &package)?).to_bytes(),
    )?;
    fs::write(directory.join("worker"), package)?;
    let file = directory.join("graph.json");
    let configure = |ttl_ms: u32| -> Result<(), Error> {
        fs::write(
            &file,
            serde_json::to_vec(&json!({
                "providers":[{"interface":SUBMIT.interface,"major":1,"access":{"grants":[effect]},
                    "package":{"id":id,"pinned_key":"public.pem","signature":"signature","executable":"worker"}}],
                "admin_operations":[effect],
                "deferred_delegations":[{"ttl_ms":ttl_ms, "rule":{
                    "origin":"builtin:controller","entry":Grant::method(SUBMIT),"provider":owner,"effect":effect
                }}]
            }))?,
        )?;
        Ok(())
    };
    for ttl in [0, 60_001] {
        configure(ttl)?;
        assert!(session_config::review(db, &file).is_err());
    }
    configure(10_000)?;
    let pending = session_config::review(db, &file)?.remove(0);
    assert_eq!(pending.owner, owner);
    permissions::decide_local(
        db,
        Decision {
            owner: pending.owner,
            artifact: pending.artifact,
            scope: pending.scope,
            revision: pending.revision,
            action: Action::Approve,
            confirm_combinations: vec![],
            optional: vec![],
        },
    )?;
    let network = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::MIN)),
        Arc::new(StderrEmergencyLog),
    );
    let mut graph = session_config::load(&file, PluginSettings::new(db.clone()), network)?;
    let (events, witness) = mpsc::channel();
    graph.register_builtin("target", APPLY.interface, 1, &[], move |_, _| {
        let mut router = Router::new(APPLY.interface, 1, 0);
        router.add(APPLY, move |actor, value, decision| {
            events.send((actor.to_owned(), value)).unwrap();
            Ok(decision.fulfill(value + 1))
        })?;
        Ok(router)
    })?;
    let grants = [Grant::method(SUBMIT), Grant::method(DONE)];
    let caller = graph.builtin("controller", &grants)?;
    for (value, success) in [(31, false), (57, true)] {
        assert_eq!(SUBMIT.call(&caller, &(value, success)).is_ok(), success);
        let end = Instant::now() + Duration::from_secs(4);
        let done = loop {
            if let Some(done) = DONE.call(&caller, &())? {
                break done;
            }
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(15));
        };
        assert_eq!(done, success);
    }
    configure(20_000)?;
    assert_eq!(witness.try_iter().collect::<Vec<_>>(), [(owner, 57)]);
    assert_eq!(
        session_config::review(db, &file)?.remove(0).status,
        Status::Pending
    );
    println!(
        "Deferred Admin method, frozen payload, failed submission and policy reapproval passed."
    );
    Ok(())
}
