//! With no calls, fail a simulated release after cooperative helper exit.
//! A create call stalls and exercises the host's isolated retirement deadline.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use vibeshine_sdk::interfaces::{Descriptor, worker::publish_with_context};
use vibeshine_sdk::lifecycle::CleanupFailure;

struct Display(Arc<AtomicBool>);
impl Drop for Display {
    fn drop(&mut self) {
        let reason = if self.0.load(Ordering::Acquire) {
            "The simulated release failed after the helper exited"
        } else {
            "The display was released before its helper exited"
        };
        CleanupFailure::new(reason).warn(
            &vibeshine_sdk::logging::worker::logger(),
            "Could not release the test display",
            "The worker exits and the host continues teardown.",
        );
    }
}

fn main() -> std::io::Result<()> {
    publish_with_context(
        Descriptor {
            id: "example.virtual-display".into(),
            major: 1,
            minor: 0,
            client_crate: None,
            operations: vec!["create".into()],
        },
        |ctx| {
            let finished = Arc::new(AtomicBool::new(false));
            let display = Display(finished.clone());
            let (running, ready) = mpsc::channel();
            let helper = ctx.spawn_helper(1.try_into().unwrap(), move |(), cancel| {
                running.send(()).unwrap();
                while !cancel.is_cancelled() {
                    std::thread::park();
                }
                finished.store(true, Ordering::Release);
            })?;
            helper.try_send(()).unwrap();
            ready.recv().unwrap();
            Ok(move |_, _: &mut vibeshine_sdk::outcome::Decision| {
                let _resources = (&helper, &display);
                loop {
                    std::thread::park();
                }
            })
        },
    )
}
