use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;
use std::time::Duration;
use streaming_host_sdk::lifecycle::{CleanupFailure, CleanupResult};
use streaming_host_sdk::logging::{Diagnostic, Logger, Warning};
use streaming_host_sdk::stream::{InputEvent, InputProvider, ProviderResult};
use vibeshine::stream_layers::{InputLayer, LayerError};

const LIMIT: Duration = Duration::from_secs(3);

fn recording() -> (Logger, mpsc::Receiver<Warning>) {
    let (send, warnings) = mpsc::channel();
    (
        Logger::with_diagnostics(move |record| {
            if let Diagnostic::Warning(w) = record {
                let _ = send.send(w.clone());
            }
            Ok(())
        }),
        warnings,
    )
}

struct Input<F: FnMut() -> CleanupResult>(F);
impl<F: FnMut() -> CleanupResult> InputProvider for Input<F> {
    fn apply(
        &mut self,
        _: InputEvent,
        decision: &mut streaming_host_sdk::outcome::Decision,
    ) -> ProviderResult<()> {
        *decision = streaming_host_sdk::outcome::Decision::fulfilled();
        Ok(())
    }
    fn cleanup(&mut self) -> CleanupResult {
        (self.0)()
    }
}

fn verify_new_provider() {
    let fresh = InputLayer::start(|| Ok(Input(|| Ok(())))).unwrap();
    fresh
        .submit(InputEvent::PointerMove { dx: 1, dy: 0 })
        .unwrap()
        .wait()
        .unwrap();
}

#[test]
fn cancellation_expires_queued_work_before_owner_thread_cleanup_and_preserves_the_warning() {
    let (logger, warnings) = recording();
    let (handles, receive) = mpsc::channel();
    let (started, running) = mpsc::channel();
    let ended = Arc::new(AtomicBool::new(false));
    let layer = InputLayer::start_with_context(logger, move |ctx| {
        let owner = thread::current().id();
        let exited = ended.clone();
        let helper = ctx.spawn_helper(1.try_into().unwrap(), move |n: u8, cancel| {
            assert_eq!(n, 1);
            assert_ne!(thread::current().id(), owner);
            started.send(()).unwrap();
            while !cancel.is_cancelled() {
                thread::park_timeout(LIMIT);
            }
            exited.store(true, Ordering::Release);
        })?;
        handles.send(helper).unwrap();
        Ok(Input(move || {
            assert_eq!(thread::current().id(), owner);
            assert!(ctx.spawn_helper(1.try_into().unwrap(), |(), _| {}).is_err());
            assert!(ended.load(Ordering::Acquire));
            Err(CleanupFailure::new("Device release failed").with_audit_id(123))
        }))
    })
    .unwrap();
    let helper = receive.recv_timeout(LIMIT).unwrap();
    helper.try_send(1).unwrap();
    running.recv_timeout(LIMIT).unwrap();
    helper.try_send(2).unwrap();
    assert!(matches!(
        helper.try_send(3),
        Err(mpsc::TrySendError::Full(3))
    ));
    drop(layer);
    let warning = warnings.recv_timeout(LIMIT).unwrap();
    assert_eq!(warning.operation, "provider.cleanup");
    assert_eq!(warning.reason, "Device release failed");
    assert_eq!(warning.audit_id, Some(123));
    assert!(warnings.try_recv().is_err());
    assert!(matches!(
        helper.try_send(3),
        Err(mpsc::TrySendError::Disconnected(3))
    ));
    verify_new_provider();
}

#[test]
fn rollback_of_a_failed_start_preserves_the_error_and_retires_a_stalled_helper() {
    let (logger, warnings) = recording();
    let (started, running) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let (ended, finished) = mpsc::channel();
    let (send, result) = mpsc::channel();
    let startup = thread::spawn(move || {
        let failed = InputLayer::start_with_context(
            logger,
            move |ctx| -> ProviderResult<Input<fn() -> CleanupResult>> {
                let helper = ctx.spawn_helper(1.try_into().unwrap(), move |(), _| {
                    started.send(()).unwrap();
                    let _ = gate.recv();
                    ended.send(()).unwrap();
                })?;
                helper.try_send(()).unwrap();
                running.recv_timeout(LIMIT).unwrap();
                Err("original init error".into())
            },
        );
        send.send(failed).unwrap();
    });
    assert!(
        matches!(result.recv_timeout(LIMIT).unwrap(), Err(LayerError::Provider("input", e)) if e.to_string() == "original init error")
    );
    assert!(
        warnings
            .recv_timeout(LIMIT)
            .unwrap()
            .reason
            .contains("shutdown deadline")
    );
    verify_new_provider();
    release.send(()).unwrap();
    finished.recv_timeout(LIMIT).unwrap();
    startup.join().unwrap();
}

#[test]
fn a_stuck_cleanup_hook_can_finish_after_a_replacement_has_started() {
    let (logger, warnings) = recording();
    let (entered, hook) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let (closed, done) = mpsc::channel();
    let layer = InputLayer::start_with_context(logger, move |_| {
        Ok(Input(move || {
            entered.send(()).unwrap();
            let _ = gate.recv();
            Err(CleanupFailure::new("Late release failed"))
        }))
    })
    .unwrap();
    let close = thread::spawn(move || {
        drop(layer);
        closed.send(()).unwrap();
    });
    hook.recv_timeout(LIMIT).unwrap();
    done.recv_timeout(LIMIT).unwrap();
    assert!(
        warnings
            .recv_timeout(LIMIT)
            .unwrap()
            .reason
            .contains("shutdown deadline")
    );
    verify_new_provider();
    release.send(()).unwrap();
    assert_eq!(
        warnings.recv_timeout(LIMIT).unwrap().reason,
        "Late release failed"
    );
    close.join().unwrap();
}

#[test]
fn cleanup_panics_and_destructor_panics_are_independent_warnings() {
    struct Panics;
    impl InputProvider for Panics {
        fn apply(
            &mut self,
            _: InputEvent,
            decision: &mut streaming_host_sdk::outcome::Decision,
        ) -> ProviderResult<()> {
            *decision = streaming_host_sdk::outcome::Decision::fulfilled();
            Ok(())
        }
        fn cleanup(&mut self) -> CleanupResult {
            panic!("hook")
        }
    }
    impl Drop for Panics {
        fn drop(&mut self) {
            panic!("destructor");
        }
    }
    let (logger, warnings) = recording();
    drop(InputLayer::start_with_context(logger, |_| Ok(Panics)).unwrap());
    assert!(
        warnings
            .recv_timeout(LIMIT)
            .unwrap()
            .reason
            .contains("hook panicked")
    );
    assert!(
        warnings
            .recv_timeout(LIMIT)
            .unwrap()
            .reason
            .contains("destructor panicked")
    );
    verify_new_provider();
}

#[test]
fn failed_start_releases_partial_acquisitions_without_masking_the_init_error() {
    let (logger, warnings) = recording();
    let (steps, released) = mpsc::channel();
    let attempt = InputLayer::start_with_context(
        logger,
        move |ctx| -> ProviderResult<Input<fn() -> CleanupResult>> {
            for index in 1..=3 {
                let steps = steps.clone();
                ctx.defer_cleanup(move || {
                    steps.send(index).unwrap();
                    if index == 2 {
                        return Err(CleanupFailure::new("Partial acquisition release failed"));
                    }
                    Ok(())
                });
            }
            Err("device initialization failed".into())
        },
    );
    assert!(
        matches!(attempt, Err(LayerError::Provider("input", e)) if e.to_string() == "device initialization failed")
    );
    assert_eq!(released.try_iter().collect::<Vec<_>>(), [3, 2, 1]);
    assert_eq!(
        warnings.try_recv().unwrap().reason,
        "Partial acquisition release failed"
    );
}

#[test]
fn a_stalled_warning_sink_cannot_hold_the_lifecycle_caller() {
    let (release, gate) = mpsc::channel();
    let (inside, started) = mpsc::channel();
    let (finished, delivered) = mpsc::channel();
    let gate = std::sync::Mutex::new(gate);
    let logger = Logger::with_diagnostics(move |warning| {
        if let Diagnostic::Warning(w) = warning
            && w.reason == "Device release failed"
        {
            inside.send(()).unwrap();
            let _ = gate.lock().unwrap().recv();
            finished.send(()).unwrap();
        }
        Ok(())
    });
    let layer = InputLayer::start_with_context(logger, |_| {
        Ok(Input(|| Err(CleanupFailure::new("Device release failed"))))
    })
    .unwrap();
    let (closed, done) = mpsc::channel();
    let closer = thread::spawn(move || {
        drop(layer);
        closed.send(()).unwrap();
    });
    started.recv_timeout(LIMIT).unwrap();
    done.recv_timeout(LIMIT).unwrap();
    verify_new_provider();
    release.send(()).unwrap();
    delivered.recv_timeout(LIMIT).unwrap();
    closer.join().unwrap();
}

#[test]
fn repeating_worker_warnings_share_one_bounded_queue_while_the_sink_stalls() {
    let (seen, records) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let gate = std::sync::Mutex::new(gate);
    let sink = Logger::new(move |failure| {
        let _ = seen.send((thread::current().id(), failure.audit_id));
        if failure.audit_id == Some(1) {
            let _ = gate.lock().unwrap().recv_timeout(LIMIT);
        }
        Ok(())
    });
    let logger = vibeshine::plugin_cleanup::worker_logger(&sink.with_owner("fixture"));
    assert_eq!(logger.owner(), Some("fixture"));
    let warn = |id| {
        logger.record_warning(
            Warning::new("Status unavailable", "No reply", "The host retries").with_audit_id(id),
        )
    };
    warn(1).unwrap();
    let (worker, id) = records.recv_timeout(LIMIT).unwrap();
    assert_eq!(id, Some(1));
    for id in 2..=65 {
        warn(id).unwrap();
    }
    assert_eq!(warn(66).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    assert!(records.try_recv().is_err());
    release.send(()).unwrap();
    for id in 2..=65 {
        assert_eq!(records.recv_timeout(LIMIT).unwrap(), (worker, Some(id)));
    }
    warn(67).unwrap();
    assert_eq!(records.recv_timeout(LIMIT).unwrap(), (worker, Some(67)));
}

#[test]
fn stalled_panic_diagnostics_cannot_prevent_cleanup_or_reuse() {
    use streaming_host_sdk::{lifecycle::ResourceReuse, stream::InputHooks};

    for draining in [false, true] {
        let (release, gate) = mpsc::channel();
        let gate = std::sync::Mutex::new(gate);
        let (inside, warnings) = mpsc::channel();
        let logger = Logger::with_diagnostics(move |record| {
            if let Diagnostic::Warning(w) = record
                && w.reason.contains("panicked")
            {
                inside.send(w.clone()).unwrap();
                let _ = gate.lock().unwrap().recv();
            }
            Ok(())
        });
        let key = ResourceReuse::AfterRelease(format!("input panic draining={draining}"));
        let original = key.clone();
        let (steps, released) = mpsc::channel();
        let (started, running) = mpsc::channel();
        let layer = InputLayer::start_with_context(logger, move |ctx| {
            ctx.reserve(original)?;
            let deferred = steps.clone();
            ctx.defer_cleanup(move || {
                deferred.send("deferred").unwrap();
                Ok(())
            });
            let cancel = ctx.cancellation();
            let mut hooks = InputHooks::default();
            hooks.push(move |_, _, _| {
                started.send(()).unwrap();
                while draining && !cancel.is_cancelled() {
                    thread::park_timeout(Duration::from_millis(1));
                }
                panic!("input operation");
            });
            Ok(hooks.wrap(Input(move || {
                steps.send("hook").unwrap();
                Ok(())
            })))
        })
        .unwrap();
        let event = InputEvent::PointerMove { dx: 1, dy: 0 };
        let pending = layer.submit(event).unwrap();
        running.recv_timeout(LIMIT).unwrap();
        let warning = if draining {
            drop(layer);
            warnings.recv_timeout(LIMIT).unwrap()
        } else {
            let warning = warnings.recv_timeout(LIMIT).unwrap();
            drop(layer);
            warning
        };
        assert_eq!(
            warning.operation,
            if draining {
                "provider.cleanup"
            } else {
                "feature.warning"
            }
        );
        assert!(warning.outcome.contains("interrupted"));
        assert!(matches!(
            pending.wait_timeout(LIMIT),
            Err(LayerError::Interrupted)
        ));
        assert_eq!(
            released.try_iter().collect::<Vec<_>>(),
            ["hook", "deferred"]
        );

        let fresh = InputLayer::start_with_context(Logger::stderr("replacement"), move |ctx| {
            ctx.reserve(key)?;
            Ok(Input(|| Ok(())))
        })
        .unwrap();
        fresh.submit(event).unwrap().wait_timeout(LIMIT).unwrap();
        release.send(()).unwrap();
    }
}

#[test]
fn a_helpers_late_thread_local_destructor_cannot_hold_start_or_outlive_backend_release() {
    struct ThreadResource(mpsc::Sender<()>, mpsc::Receiver<()>);
    impl Drop for ThreadResource {
        fn drop(&mut self) {
            self.0.send(()).unwrap();
            let _ = self.1.recv();
        }
    }
    thread_local! {
        static RESOURCE: std::cell::RefCell<Option<ThreadResource>> = const { std::cell::RefCell::new(None) };
    }
    let (entered, dropping) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let (backend, cleaned) = mpsc::channel();
    let (logger, warnings) = recording();
    let (ready, started) = mpsc::channel();
    let startup = thread::spawn(move || {
        let result = InputLayer::start_with_context(logger, move |ctx| {
            let first =
                ctx.spawn_helper(1.try_into().unwrap(), |res, _| RESOURCE.set(Some(res)))?;
            first.try_send(ThreadResource(entered, gate)).unwrap();
            drop(first);
            dropping.recv_timeout(LIMIT).unwrap();
            let (executed, ran) = mpsc::channel();
            let replacement = ctx.spawn_helper(1.try_into().unwrap(), move |(), _| {
                let _ = executed.send(());
            })?;
            replacement.try_send(()).unwrap();
            // Windows serializes new thread entry with thread-local destruction.
            // Registration and enqueue must still finish while the first helper
            // is held. The replacement can execute only after the gate opens.
            if !cfg!(windows) {
                ran.recv_timeout(LIMIT).unwrap();
            }
            Ok(Input(move || {
                backend.send(()).unwrap();
                Ok(())
            }))
        });
        ready.send(result).unwrap();
    });
    let layer = started.recv_timeout(LIMIT).unwrap().unwrap();
    let retiring = std::time::Instant::now();
    drop(layer);
    assert!(retiring.elapsed() < LIMIT);
    assert!(matches!(cleaned.try_recv(), Err(mpsc::TryRecvError::Empty)));
    // A diagnostic thread may also be waiting to enter on Windows.
    release.send(()).unwrap();
    assert!(
        warnings
            .recv_timeout(LIMIT)
            .unwrap()
            .reason
            .contains("shutdown deadline")
    );
    cleaned.recv_timeout(LIMIT).unwrap();
    startup.join().unwrap();
}
