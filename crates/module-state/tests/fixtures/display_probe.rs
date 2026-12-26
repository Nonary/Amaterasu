//! Exercise the signed Admin worker with a host-assigned display.
use vibeshine_sdk::{
    Worker,
    interfaces::{
        InterfaceError, Method, Services,
        display::{ID, Lease, PREPARE, RELEASE},
        worker::Router,
    },
    privileges::{EffectiveGrants, Level},
    state::worker::private,
};
type Error = Box<dyn std::error::Error + Send + Sync>;

pub const OPEN: Method<(), Lease> = Method::new("fixture.seat", 1, 0, "open");
pub const CLOSE: Method<Lease, bool> = Method::new("fixture.seat", 1, 0, "close");

pub const EXIT_IDLE: Method<(), ()> = Method::new("fixture.seat", 1, 0, "exit_idle");

pub fn worker(grants: EffectiveGrants) -> Result<(), Error> {
    assert_eq!(grants.level(), Level::Admin);
    if !grants.allows(ID, 1, RELEASE.operation) {
        Worker::run_with_context(|host, _, decision| -> Result<(), Error> {
            let lease = PREPARE.call(host, &())?;
            assert!(!RELEASE.available(host)?);
            assert_eq!(RELEASE.call(host, &lease), Err(InterfaceError::Denied));
            // The broker must retire this lease on consumer completion.
            decision.fulfill(Ok(()))
        })?;
        return Ok(());
    }
    let host = private()?;
    let mut router = Router::new(OPEN.interface, 1, 0);
    router.add(OPEN, move |_, (), decision| {
        assert!(PREPARE.available(host)?);
        assert_eq!(
            host.invoke(
                &PREPARE.requirement(),
                PREPARE.operation,
                r#"{"connector":2}"#
            ),
            Err(InterfaceError::InvalidPayload)
        );
        let reply = PREPARE.call_reported(host, &())?;
        *decision = reply.decision;
        let lease = reply.result?;
        assert_eq!(PREPARE.call(host, &()), Err(InterfaceError::Busy));
        Ok(lease)
    })?;
    router.add(CLOSE, move |_, lease, decision| {
        let ok = match RELEASE.call(host, &lease) {
            Ok(()) => true,
            Err(InterfaceError::Denied) => false,
            Err(error) => return Err(error),
        };
        Ok(decision.fulfill(ok))
    })?;
    // Leave the graph published and a lease open. The host must notice
    // process death even when there is no later RPC, revoke or graph drop.
    router.add(EXIT_IDLE, |_, (), decision| {
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(250));
            std::process::exit(0);
        });
        decision.fulfill(Ok(()))
    })?;
    router.publish()?;
    Ok(())
}
