//! Keep the driver file on one bounded SDK worker across pause and resume.
//! Each stream gets its own gate. Parking closes it before releasing input,
//! so a late operation cannot touch the next stream's devices.
use super::{Driver, GamepadFeedback, InputEvent, Pads, Preference};
use std::{
    cell::RefCell,
    io,
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use vibeshine::{plugin_cleanup::worker_logger, stream_layers::ServiceLayer};
use vibeshine_sdk::{
    logging::{FailureAction, Logger, Warning},
    outcome::{Completion, Decision},
};

enum Request {
    Attach,
    Apply(InputEvent),
    Feedback,
    Park,
}

type Reply = Completion<Vec<GamepadFeedback>>;
type Worker = ServiceLayer<Request, Reply>;
const BUDGET: Duration = Duration::from_millis(100);

#[derive(Clone)]
pub(crate) struct PlayerOne {
    preference: Preference,
    worker: Option<Arc<Worker>>,
}

impl PlayerOne {
    pub(crate) fn new(preference: Preference) -> Self {
        Self {
            preference,
            worker: None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct PlayerOneRoute(Arc<Route>);

struct Route {
    state: Mutex<RouteState>,
    logger: Logger,
}

struct RouteState {
    pad: Option<PlayerOne>,
    // A stalled driver can otherwise generate a warning on every poll.
    skipped: Option<Decision>,
}

impl PlayerOneRoute {
    #[cfg(windows)]
    pub(crate) fn open(pad: PlayerOne, logger: &Logger) -> Option<Self> {
        let diagnostics = logger.clone();
        Self::open_with(pad, logger, move || super::native::connect(&diagnostics))
    }

    pub(super) fn open_with(
        mut pad: PlayerOne,
        logger: &Logger,
        open: impl Fn() -> io::Result<Driver> + Send + 'static,
    ) -> Option<Self> {
        if pad.worker.is_none() {
            let preference = pad.preference;
            let worker = Worker::start_with_context(logger, move |context| {
                let mut pads = Pads::new(preference, context.logger().clone(), open);
                pads.retain_first = true;
                let pads = Rc::new(RefCell::new(pads));
                let cleanup = pads.clone();
                context.defer_cleanup(move || cleanup.borrow_mut().close());
                Ok(move |request| pads.borrow_mut().handle(request))
            });
            let Ok(worker) = worker else {
                let _ = worker_logger(logger).log_warning(
                    "Persistent player one unavailable",
                    "The host could not start the controller worker",
                    "The session can still connect ordinary controllers on demand",
                );
                return None;
            };
            pad.worker = Some(Arc::new(worker));
        }
        let route = Self(Arc::new(Route {
            state: Mutex::new(RouteState {
                pad: Some(pad),
                skipped: None,
            }),
            logger: worker_logger(logger),
        }));
        // A missing driver is a soft failure. Later reports can retry it.
        let _ = route.invoke(Request::Attach);
        Some(route)
    }

    fn invoke(&self, request: Request) -> Reply {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        let (cause, effect) = if let Some(pad) = &state.pad {
            let worker = pad.worker.as_ref().unwrap();
            if let Ok(reply) = worker.invoke(request, Instant::now() + BUDGET) {
                state.skipped = None;
                return reply;
            }
            (
                "The controller worker did not acknowledge this request in time",
                "The host cannot confirm delivery and does not replay the request. Desktop input remains available",
            )
        } else {
            (
                "This stream's controller route was retired",
                "The old stream cannot read or change the retained controller",
            )
        };
        Reply {
            result: Vec::new(),
            decision: state
                .skipped
                .get_or_insert_with(|| self.skipped(cause, effect))
                .clone(),
        }
    }

    fn skipped(&self, cause: &str, effect: &str) -> Decision {
        Decision::explained(
            &self.0.logger,
            Warning::new("Persistent controller request skipped", cause, effect)
                .for_operation("client.gamepad", FailureAction::Degrade),
        )
    }

    pub(super) fn apply(&self, event: InputEvent) -> Decision {
        self.invoke(Request::Apply(event)).decision
    }

    pub(super) fn feedback(&self, decision: &mut Decision) -> Vec<GamepadFeedback> {
        let reply = self.invoke(Request::Feedback);
        *decision = reply.decision;
        reply.result
    }

    pub(crate) fn park(&self) -> Option<PlayerOne> {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut pad = state.pad.take()?;
        state.skipped = None;
        drop(state);
        let worker = pad.worker.as_ref().unwrap();
        if worker
            .invoke(Request::Park, Instant::now() + BUDGET)
            .is_err()
        {
            let _ = self.0.logger.log_warning(
                "Player one release unconfirmed",
                "The controller worker did not acknowledge the pause",
                "The host retires this worker and can create a fresh controller on resume",
            );
            pad.worker = None;
        }
        Some(pad)
    }
}

impl Pads {
    fn handle(&mut self, request: Request) -> Reply {
        Completion::run(|decision| {
            match request {
                Request::Attach => {
                    // Ordinary VHF pads coalesce output. Discard feedback
                    // written by the game while no client owned the route.
                    let mut flush = Decision::fulfilled();
                    if self.slots.contains_key(&0) {
                        let _ = self.feedback(&mut flush);
                    }
                    *decision = self.apply(0, InputEvent::GamepadArrival { pad: 0 });
                    if *decision == Decision::fulfilled() && flush != Decision::fulfilled() {
                        *decision = Decision::explained(&self.logger, Warning::new(
                            "Player one reconnected with a new device",
                            "The retained controller did not acknowledge a feedback check on resume",
                            "The replacement accepts controller input but the game may need to reselect it",
                        ).for_operation("client.gamepad", FailureAction::UseFallback));
                    }
                }
                Request::Apply(event) => {
                    *decision = self.apply(event.controller_slot().unwrap(), event);
                }
                Request::Feedback => return self.feedback(decision),
                Request::Park => {
                    // A secondary controller belongs only to this stream.
                    while let Some(&pad) = self.slots.keys().next_back().filter(|&&id| id != 0) {
                        let _ = self.remove(pad);
                    }
                    if self.neutralize_first().is_err() {
                        let _ = self.remove(0);
                        *decision = Decision::explained(&self.logger, Warning::new(
                            "Player one could not release held input",
                            "The VHF driver rejected the neutral controller report",
                            "The failed device is retired. A fresh controller can open on resume",
                        ).for_operation("client.gamepad", FailureAction::Degrade));
                    } else {
                        decision.fulfill(());
                    }
                    self.pending.clear();
                    self.skipped.clear();
                }
            }
            Vec::new()
        })
    }
}
