//! Compiled examples using the real private RPC channel and unmodified
//! continuation protocol. The role comes from the fixture's scoped settings.
use std::{io, ops::Deref};
use vibeshine_module_state::{
    Error, PluginSettings, VerifiedModule,
    interfaces::{
        Grant, HookConfig, Participant, SessionInterfaces, TopicConfig, WorkerAccess, WorkerMedia,
    },
};
use vibeshine_sdk::{
    Worker,
    interfaces::{
        InterfaceError, Method, Requirement, Services, catalog,
        extensions::{Cursor, EVENTS, HOOKS, Hook, Topic},
        worker::{Router, layer},
    },
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    state::{JsonState, ProtectedStateStore, StateError, StateStore, worker::private},
};

const WHO: Method<(), String> = Method::new("fixture.identity", 1, 0, "who");
const APPLY: Method<u32, u32> = Method::new("fixture.math", 1, 0, "apply");
const DOUBLE: Method<u32, u32> = Method::new("fixture.math", 1, 1, "double");
const PIPELINE: Hook<u32, u32> = Hook::new("fixture.adjust.v1");
const CHANGES: Topic<u32> = Topic::new("fixture.changes");

// The same handlers run in a signed provider or on a trusted owner thread.
fn math_router(
    host: impl Deref<Target = dyn Services> + 'static,
    records: impl Deref<Target = dyn StateStore> + 'static,
) -> Result<Router<'static>, InterfaceError> {
    let mut router = Router::new(APPLY.interface, 1, 1);
    router.add(APPLY, move |caller, n, decision| {
        assert!(caller.ends_with(":ext.client"));
        assert!(WHO.available(&*host)?);
        assert!(WHO.call(&*host, &())?.ends_with(":ext.provider"));
        assert_eq!(DOUBLE.call(&*host, &1), Err(InterfaceError::Busy));
        assert_eq!(APPLY.call(&*host, &1), Err(InterfaceError::Denied));
        let count = records
            .get_json::<u32>("count")
            .unwrap()
            .unwrap_or_default()
            + 1;
        records.put_json("count", &count).unwrap();
        assert_eq!(CHANGES.publish(&*host, &count)?, u64::from(count));
        if n == 7 {
            *decision = Decision::explained(
                &Logger::new(|_| Err(io::ErrorKind::BrokenPipe.into())),
                Warning::new(
                    "Adjustment unavailable",
                    "The fixture declined seven",
                    "The next hook receives the original number.",
                )
                .for_operation("apply", FailureAction::FailOperation)
                .with_audit_id(97),
            );
            return Err(InterfaceError::ProviderFailed);
        }
        if n == 8 {
            return Ok(8);
        } // Unanswered.
        Ok(decision.fulfill(n + 1))
    })?;
    router.add(DOUBLE, |_, n, decision| Ok(decision.fulfill(n * 2)))?;
    Ok(router)
}

pub fn serve(role: &str) -> Result<(), Error> {
    match role {
        "ext.identity" => {
            assert!(private().is_err());
            let mut router = Router::new(WHO.interface, 1, 0);
            router.add(WHO, |caller, (), decision| {
                Ok(decision.fulfill(caller.into()))
            })?;
            router.publish()?;
        }
        "ext.layer" => {
            let host = private()?;
            assert_eq!(host.get("count"), Err(StateError::Unavailable));
            assert_eq!(WHO.call(host, &()), Err(InterfaceError::Unavailable));
            layer::wrap_method(APPLY, 1, |caller, n, next, _, _| {
                assert!(caller.ends_with(":ext.client"));
                assert!(WHO.call(host, &())?.ends_with(":ext.layer"));
                assert_eq!(DOUBLE.call(host, &0), Err(InterfaceError::Denied));
                // A layer cannot acquire the consumer's right to publish.
                assert_eq!(CHANGES.publish(host, &100), Err(InterfaceError::Denied));
                if n == 2 {
                    let reply = next.call(n)?;
                    assert_eq!(*reply.value(), n + 1);
                    Ok(reply)
                } else {
                    next.original()
                }
            })?;
        }
        "ext.provider" => {
            let host = private()?;
            // Resolving before publication cannot enter a partially built stack.
            assert_eq!(WHO.available(host), Err(InterfaceError::Unavailable));
            assert!(host.get("count")?.is_none());
            assert_eq!(host.get_secret("key"), Err(StateError::Unavailable));
            let router = math_router(host as &dyn Services, host as &dyn StateStore)?;
            router.publish()?;
        }
        "ext.client" => Worker::run_with_context(|services, _, decision| -> Result<(), Error> {
            let visible = catalog::discover(services).collect::<Result<Vec<_>, _>>()?;
            let names: Vec<_> = visible
                .iter()
                .map(|descriptor| descriptor.id.as_str())
                .collect();
            assert_eq!(names, ["fixture.math", "streaming.catalog", EVENTS, HOOKS]);
            assert_eq!(visible[0].operations, ["apply", "double"]);
            assert!(APPLY.available(services)?);
            assert!(PIPELINE.available(services)?);
            assert_eq!(WHO.call(services, &()), Err(InterfaceError::Denied));
            let answers = PIPELINE.broadcast(services, &2)?;
            assert_eq!(answers[0].value(), Some(&3));
            assert_eq!(answers[1].value(), Some(&4));
            let answers = PIPELINE.chain(services, &2)?;
            assert_eq!(answers[0].value(), Some(&3));
            assert_eq!(answers[1].value(), Some(&6));
            let answers = PIPELINE.chain(services, &7)?;
            let failed = answers[0].reply.as_ref().unwrap();
            assert_eq!(failed.result, Err(InterfaceError::ProviderFailed));
            assert_eq!(failed.decision.explanation().unwrap().audit_id, Some(97));
            assert_eq!(answers[1].value(), Some(&14));
            let answers = PIPELINE.chain(services, &8)?;
            assert_eq!(answers[0].reply, Err(InterfaceError::ProviderFailed));
            assert_eq!(answers[1].value(), Some(&16));
            assert_eq!(APPLY.call(services, &2)?, 3);
            let latest = CHANGES.latest(services)?.unwrap();
            assert_eq!((latest.sequence, latest.payload), (5, 5));
            let mut cursor = Cursor::default();
            let delivery = CHANGES.next(services, &mut cursor)?.unwrap();
            assert_eq!((delivery.missed, delivery.event.payload), (3, 4));
            assert!(delivery.event.publisher.ends_with(":ext.provider"));
            assert_eq!(
                CHANGES.next(services, &mut cursor)?.unwrap().event.payload,
                5
            );
            assert!(CHANGES.next(services, &mut cursor)?.is_none());
            // A provider's store is not the caller's store.
            assert!(services.get("count")?.is_none());
            assert_eq!(CHANGES.publish(services, &6)?, 6);
            decision.fulfill(Ok(()))
        })?,
        _ => unreachable!(),
    }
    Ok(())
}

pub fn verify(
    settings: &PluginSettings,
    module: impl Fn(&str) -> Result<VerifiedModule, Error>,
) -> Result<(), Error> {
    for builtin in [false, true] {
        verify_route(settings, &module, builtin)?;
    }
    Ok(())
}

fn verify_route(
    settings: &PluginSettings,
    module: impl Fn(&str) -> Result<VerifiedModule, Error>,
    builtin: bool,
) -> Result<(), Error> {
    let mut session = SessionInterfaces::new(None)?.with_settings(settings.clone());
    let topic = || TopicConfig {
        name: "fixture.changes".into(),
        capacity: 2,
    };
    session.register_topic(topic())?;
    assert!(session.register_topic(topic()).is_err());
    session.register_hook(HookConfig {
        name: "fixture.adjust.v1".into(),
        timeout_ms: 1000,
        participants: vec![Participant::method(APPLY), Participant::method(DOUBLE)],
    })?;
    let media = WorkerMedia::default();
    let outbound = vec![
        Grant::method(WHO),
        Grant::method(DOUBLE),
        Grant::publish(&CHANGES),
    ];
    if builtin {
        let (_, records) = settings
            .database()
            .initialize_builtin("ext.provider", |_, _| Ok(()))?;
        session.register_builtin(
            "ext.provider",
            APPLY.interface,
            1,
            &outbound,
            move |_, host| {
                assert_eq!(
                    WHO.available(host.as_ref()),
                    Err(InterfaceError::Unavailable)
                );
                assert!(records.get("count")?.is_none());
                Ok(math_router(host, records)?)
            },
        )?;
    } else {
        session.register_with_access(
            &module("ext.provider")?,
            APPLY.interface,
            1,
            &media,
            &WorkerAccess {
                grants: outbound,
                private_state: true,
            },
        )?;
    }
    session.register_layer_with_access(
        &module("ext.layer")?,
        APPLY.interface,
        1,
        &[APPLY.operation.into()],
        &media,
        &WorkerAccess {
            grants: vec![Grant::method(WHO)],
            private_state: false,
        },
    )?;
    // The dependency can be registered last.
    session.register(&module("ext.identity")?, WHO.interface, 1)?;
    let grants = [
        Grant::read(&CHANGES),
        Grant::hook(&PIPELINE),
        Grant::method(APPLY),
        Grant::method(DOUBLE),
        Grant::publish(&CHANGES),
        Grant::method(catalog::LIST),
    ];
    {
        let client = session.builtin("restricted", &grants[..3])?;
        assert_eq!(
            catalog::discover(&client).next().unwrap(),
            Err(InterfaceError::Denied)
        );
        assert_eq!(
            client.resolve(&Requirement::new(HOOKS, 1, 0)),
            Err(InterfaceError::Unavailable)
        );
        assert!(matches!(
            PIPELINE.chain(&client, &1),
            Err(InterfaceError::Denied)
        ));
        assert_eq!(CHANGES.publish(&client, &1), Err(InterfaceError::Denied));
        assert!(CHANGES.next(&client, &mut Cursor::default())?.is_none());
    }
    assert!(
        session
            .register_topic(TopicConfig {
                name: "later".into(),
                capacity: 1
            })
            .is_err()
    );
    session.run_consumer(settings.database(), &module("ext.client")?, &grants)?;
    // Continuations keep the wire caller, but the host sees every influence
    // on the provider's nested call and on the next hook transformation.
    let history = session.recent_calls();
    for effect in [Grant::method(WHO), Grant::method(DOUBLE)] {
        assert!(history.iter().any(|event| {
            event.effect == effect
                && event.chain.len() == 3
                && event.chain[0].owner.ends_with(":ext.client")
                && event.chain[1].owner.ends_with(":ext.layer")
                && event.chain[2].owner.ends_with(":ext.provider")
                && event.chain[2].owner.starts_with("builtin:") == builtin
                && event.decision == vibeshine_sdk_security::Decision::Granted
        }));
    }
    let reader = session.builtin("reader", &grants[..1])?;
    let mut cursor = Cursor::after(4);
    let source = CHANGES.next(&reader, &mut cursor)?.unwrap().event;
    assert_eq!(source.publisher.starts_with("builtin:"), builtin);
    assert_eq!(source.payload, 5);
    let event = CHANGES.next(&reader, &mut cursor)?.unwrap().event;
    assert!(event.publisher.ends_with(":ext.client"));
    assert_eq!((cursor.sequence(), event.payload), (6, 6));
    Ok(())
}
