//! The consumer never sees a ticket. The Admin worker stores it, then
//! starts a separate thread only when a later request signals readiness.
use super::{CLOSE, Error, Lease, Method, PREPARE, RELEASE, Router, Services, private};
use std::{
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use vibeshine_sdk::interfaces::{InterfaceError, ReportedCall};

pub const SUBMIT: Method<(), bool> = Method::new("fixture.seat", 1, 0, "submit");
pub const SIGNAL: Method<(), ()> = Method::new("fixture.seat", 1, 0, "signal");
pub const RESULT: Method<(), Option<Lease>> = Method::new("fixture.seat", 1, 0, "result");

pub fn register(router: &mut Router<'static>) -> Result<(), Error> {
    let host = private()?;
    let pending = Arc::new(Mutex::new(None));
    let slot = pending.clone();
    router.add(SUBMIT, move |_, (), decision| {
        // Separate permission: the submitting handler cannot perform the operation.
        assert_eq!(PREPARE.call(host, &()), Err(InterfaceError::Denied));
        assert!(matches!(
            RELEASE.defer(host, &Lease(1)),
            Err(InterfaceError::Denied)
        ));
        let id = match PREPARE.defer(host, &()) {
            Ok(id) => id,
            Err(InterfaceError::Denied) => return Ok(decision.fulfill(false)),
            Err(error) => return Err(error),
        };
        assert!(matches!(
            PREPARE.run_deferred(host, id),
            Err(InterfaceError::Busy)
        ));
        assert!(matches!(
            PREPARE.defer(host, &()),
            Err(InterfaceError::Busy)
        ));
        assert!(slot.lock().unwrap().replace(id).is_none());
        Ok(decision.fulfill(true))
    })?;
    let (tx, rx) = std::sync::mpsc::channel();
    router.add(SIGNAL, move |_, (), decision| {
        let id = pending.lock().unwrap().take().unwrap();
        let tx = tx.clone();
        thread::spawn(move || {
            assert_eq!(PREPARE.call(host, &()), Err(InterfaceError::Denied));
            let execute = || -> ReportedCall<Lease> {
                let deadline = Instant::now() + Duration::from_secs(3);
                loop {
                    match PREPARE.run_deferred(host, id) {
                        Err(InterfaceError::Busy) if Instant::now() < deadline => {
                            thread::sleep(Duration::from_millis(2))
                        }
                        result => return result,
                    }
                }
            };
            let result = match execute() {
                Ok(completion) => {
                    assert_eq!(
                        completion.decision,
                        vibeshine_sdk::outcome::Decision::fulfilled()
                    );
                    completion.result.unwrap()
                }
                Err(InterfaceError::Denied) => Lease(0),
                other => panic!("unexpected deferred display result: {other:?}"),
            };
            assert!(matches!(execute(), Err(InterfaceError::Denied)));
            tx.send(result).unwrap();
        });
        decision.fulfill(());
        Ok(())
    })?;
    router.add(RESULT, move |_, (), decision| {
        Ok(decision.fulfill(rx.try_recv().ok()))
    })?;
    Ok(())
}

pub fn run(host: &dyn Services) -> Result<Lease, Error> {
    SIGNAL.call(host, &())?;
    let until = Instant::now() + Duration::from_secs(4);
    loop {
        if let Some(lease) = RESULT.call(host, &())? {
            return Ok(lease);
        }
        assert!(Instant::now() < until, "missing deferred result");
        thread::sleep(Duration::from_millis(15));
    }
}

pub fn exercise(host: &dyn Services) -> Result<(), Error> {
    assert!(SUBMIT.call(host, &())?);
    let lease = run(host)?;
    assert_ne!(lease, Lease(0));
    assert!(CLOSE.call(host, &lease)?);
    // Retire this caller with another job still outstanding.
    assert!(SUBMIT.call(host, &())?);
    Ok(())
}
