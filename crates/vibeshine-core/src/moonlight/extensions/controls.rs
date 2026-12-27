//! User plans run on the existing input provider thread. No event or device
//! handle leaves the host. Client authorization still guards the endpoint.
use super::Bindings;
use vibeshine_sdk::{
    session::processing::InputPlan,
    stream::{FeedbackHooks, InputEvent, InputHooks},
};

impl Bindings {
    pub(super) fn install_controls(&self, input: &mut InputHooks, feedback: &mut FeedbackHooks) {
        let Some(bound) = &self.bound else { return };
        // Pairing grants can expand without a provider reopen. Leave those
        // checks at wire admission and the existing device boundary.
        if let Some(pointer) = self.input_plan()
            && pointer.current().is_some_and(|p| *p != InputPlan::IDENTITY)
        {
            // A reopen or resume creates new accumulators. Neither axis
            // shares subpixel motion with another provider or session.
            let mut remainder = [0; 2];
            input.push_named("vibeshine.input-plan", move |mut event, next, _| {
                if let InputEvent::PointerMove { dx, dy } = &mut event
                    && let Some(plan) = pointer.current()
                {
                    let percent = plan.pointer_percent();
                    *dx = scale(*dx, percent, &mut remainder[0]);
                    *dy = scale(*dy, percent, &mut remainder[1]);
                }
                next.call(event)
            });
        }

        if !bound.info.controller {
            return;
        }
        let legacy = &bound.plan;
        let deadzone = legacy.stick_deadzone.unwrap_or_default();
        let left = legacy.invert_left_y.unwrap_or_default();
        let right = legacy.invert_right_y.unwrap_or_default();
        let rumble = legacy.rumble_percent.unwrap_or(100);
        let pcm = legacy.haptics_percent.unwrap_or(100);
        let gamepad = self
            .gamepad_plan()
            .filter(|_| self.client.as_ref().is_none_or(|c| c.controller_enabled));
        // Merge limits before transforming. A signed cap cannot amplify,
        // compound or cancel any existing v1 attenuation.
        let sticks = gamepad
            .clone()
            .filter(|g| g.current().is_some_and(|p| p.stick_deadzone() > deadzone));
        if deadzone != 0 || left || right || sticks.is_some() {
            input.push_named("vibeshine.gamepad-plan", move |mut event, next, _| {
                if let InputEvent::GamepadState {
                    pad, active_mask, ..
                } = event
                {
                    let threshold = sticks
                        .as_ref()
                        .and_then(|g| g.current())
                        .filter(|p| p.applies_to(pad) && active_mask & (1 << pad) != 0)
                        .map_or(deadzone, |p| p.stick_deadzone());
                    event.adjust_sticks(threshold, left, right);
                }
                next.call(event)
            });
        }

        let limits = gamepad.filter(|g| {
            g.current()
                .is_some_and(|p| p.rumble_percent() < rumble || p.haptics_percent() < pcm)
        });
        if rumble < 100 || pcm < 100 || limits.is_some() {
            feedback.push_named("vibeshine.gamepad-plan", move |(), next, _| {
                let mut messages = next.call(())?;
                // The permission may have been withdrawn while polling.
                let plan = limits.as_ref().and_then(|g| g.current());
                for message in &mut messages {
                    if let Some(p) = plan.filter(|p| p.applies_to(message.pad)) {
                        message.effect.attenuate(
                            rumble.min(p.rumble_percent()),
                            pcm.min(p.haptics_percent()),
                        );
                    } else {
                        message.effect.attenuate(rumble, pcm);
                    }
                }
                Ok(messages)
            });
        }
    }
}

// Keep hundredths of one count so repeated single-count motion is never
// permanently lost. Rust's signed remainder preserves direction across zero.
fn scale(delta: i32, percent: u16, remainder: &mut i64) -> i32 {
    let value = i64::from(delta) * i64::from(percent) + *remainder;
    *remainder = value % 100;
    (value / 100).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::moonlight::{
        extensions::{Extensions, Leased, tests::bind},
        input::{InputPacket, decode_for_client},
    };
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::Duration,
    };
    use vibeshine::stream_layers::InputLayer;
    use vibeshine_sdk::{
        lifecycle::{
            ProviderScope,
            contract::{self, Fixture},
        },
        logging::Logger,
        outcome::Decision,
        session::{StreamHooks, StreamPlan, processing::GamepadPlan},
        stream::{
            GAMEPAD_HAPTICS_BYTES, GamepadEffect, GamepadFeedback, InputProvider, ProviderResult,
        },
    };

    fn plans(mouse: InputPlan, pads: GamepadPlan) -> (Bindings, Arc<AtomicBool>, Arc<AtomicBool>) {
        struct Native;
        impl StreamHooks for Native {}
        let mut extensions = Extensions::default();
        Arc::make_mut(&mut extensions.native).push(super::super::StreamRegistration::trusted(
            Arc::new(Native),
            "builtin:controls.test",
            &[super::super::Callback::Input],
        ));
        let (mut bindings, _watch) = bind(&extensions, None);
        let bound = Arc::get_mut(bindings.bound.as_mut().unwrap()).unwrap();
        let (mouse, pointer_live) = Leased::for_test(mouse);
        let (pads, gamepad_live) = Leased::for_test(pads);
        bound.processing.input = Some(mouse);
        bound.processing.gamepad = Some(pads);
        (bindings, pointer_live, gamepad_live)
    }

    fn selected() -> GamepadPlan {
        GamepadPlan::new(1 << 2, 100, 50, 50).unwrap()
    }

    fn decode(kind: u32, data: &[u8]) -> InputEvent {
        let mut wire = (4 + data.len() as u32).to_be_bytes().to_vec();
        wire.extend(kind.to_le_bytes());
        wire.extend(data);
        let InputPacket::Event(event) = decode_for_client(&wire, None) else {
            panic!("expected Moonlight input")
        };
        event
    }

    fn report(pad: u8, mask: u16) -> InputEvent {
        let words = [
            0x1au16,
            pad.into(),
            mask,
            0x14,
            0x1009,
            0xff25,
            0x8000,
            0x7fff,
            0xffd6,
            17,
            0x9c,
            1,
            0x55,
        ];
        decode(
            0x0c,
            &words
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
    }

    fn rumble(pad: u8, low: u16) -> GamepadFeedback {
        GamepadFeedback {
            pad,
            effect: GamepadEffect::Rumble { low, high: low * 2 },
        }
    }

    fn batch(selected: u16, other: u16, sample: i16) -> Vec<GamepadFeedback> {
        let mut pcm = Box::new([0; GAMEPAD_HAPTICS_BYTES]);
        for frame in pcm.as_chunks_mut::<4>().0 {
            let [lo, hi] = sample.to_le_bytes();
            let [l, h] = (-sample).to_le_bytes();
            *frame = [lo, hi, l, h];
        }
        vec![
            rumble(2, selected),
            rumble(0, other),
            GamepadFeedback {
                pad: 2,
                effect: GamepadEffect::HapticsPcm(pcm),
            },
            GamepadFeedback {
                pad: 2,
                effect: GamepadEffect::Lightbar([1, 2, 3]),
            },
        ]
    }

    struct Device(mpsc::Sender<InputEvent>, Option<Arc<AtomicBool>>);
    impl InputProvider for Device {
        fn apply(&mut self, event: InputEvent, d: &mut Decision) -> ProviderResult<()> {
            self.0.send(event)?;
            d.fulfill(Ok(()))
        }

        fn poll_feedback(&mut self, d: &mut Decision) -> ProviderResult<Vec<GamepadFeedback>> {
            if let Some(gate) = self.1.take() {
                gate.store(false, Ordering::Release);
            }
            d.fulfill(Ok(batch(1000, 1000, -32000)))
        }
    }

    struct Route {
        device: Box<dyn InputProvider>,
        events: mpsc::Receiver<InputEvent>,
        _scope: ProviderScope,
    }

    impl Route {
        fn open(bindings: &Bindings, revoke_during_poll: Option<Arc<AtomicBool>>) -> Self {
            let scope =
                ProviderScope::new(Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into())));
            let (apply, poll) = bindings.input(
                &scope.context(),
                #[cfg(windows)]
                None,
            );
            scope.started();
            let (tx, events) = mpsc::channel();
            let device = Box::new(poll.wrap(apply.wrap(Device(tx, revoke_during_poll))));
            Self {
                device,
                events,
                _scope: scope,
            }
        }
        fn submit(&mut self, event: InputEvent) -> Option<InputEvent> {
            let mut d = Decision::default();
            self.device.apply(event, &mut d).unwrap();
            d.validate().unwrap();
            let got = self.events.try_recv().ok();
            assert_eq!(got.is_some(), d == Decision::fulfilled());
            assert!(self.events.try_recv().is_err());
            got
        }
        fn feedback(&mut self) -> Vec<GamepadFeedback> {
            let mut d = Decision::default();
            let messages = self.device.poll_feedback(&mut d).unwrap();
            assert_eq!(d, Decision::fulfilled());
            messages
        }
    }

    #[test]
    fn identity_and_disabled_controllers_do_not_add_hooks() {
        let (mut b, _, _) = plans(InputPlan::IDENTITY, GamepadPlan::IDENTITY);
        for _ in 0..2 {
            let (mut input, mut poll) = (InputHooks::default(), FeedbackHooks::default());
            b.install_controls(&mut input, &mut poll);
            assert!(input.is_empty() && poll.is_empty());
            let bound = Arc::get_mut(b.bound.as_mut().unwrap()).unwrap();
            bound.info.controller = false;
            bound.processing.gamepad = Some(Leased::for_test(selected()).0);
        }
    }

    #[test]
    fn fractional_motion_belongs_to_one_provider_and_stops_on_revocation() {
        use InputEvent::PointerMove;
        let (b, mouse, _) = plans(InputPlan::new(75).unwrap(), selected());
        let mut first = Route::open(&b, None);
        let small = decode(7, &[0, 1, 255, 255]);
        for n in [0, 1, 1, 1, 0] {
            assert_eq!(first.submit(small), Some(PointerMove { dx: n, dy: -n }));
        }
        for event in [
            decode(8, &[3]),
            decode(4, &[0, 0x41, 0x80, 0, 0, 0]),
            decode(10, &[0, 120, 0, 120, 0, 0]),
            PointerMove { dx: 0, dy: 0 },
        ] {
            assert_eq!(first.submit(event), Some(event));
        }
        let mut reopened = Route::open(&b, None);
        assert_eq!(reopened.submit(small), Some(PointerMove { dx: 0, dy: 0 }));
        assert_eq!(first.submit(small), Some(small));
        mouse.store(false, Ordering::Release);
        let full = PointerMove { dx: 4, dy: -4 };
        assert_eq!(first.submit(full), Some(full));
        assert_eq!(reopened.submit(full), Some(full));
        assert_eq!(first.feedback(), batch(500, 1000, -16000));
        let (fast, _, _) = plans(InputPlan::new(200).unwrap(), GamepadPlan::IDENTITY);
        let limit = PointerMove {
            dx: i32::MAX,
            dy: i32::MIN,
        };
        assert_eq!(Route::open(&fast, None).submit(limit), Some(limit));
    }

    #[test]
    fn local_slots_do_not_compound_v1_or_affect_another_session() {
        let (mut b, _, gamepad) = plans(InputPlan::new(75).unwrap(), selected());
        Arc::get_mut(b.bound.as_mut().unwrap()).unwrap().plan = StreamPlan {
            stick_deadzone: Some(20),
            invert_left_y: Some(true),
            rumble_percent: Some(80),
            haptics_percent: Some(25),
            ..Default::default()
        };
        let mut first = Route::open(&b, None);
        let mut second = Route::open(&plans(InputPlan::IDENTITY, selected()).0, None);
        let expected = |pad, active_mask, right_x| InputEvent::GamepadState {
            pad,
            active_mask,
            buttons: 0x11009,
            left_trigger: 37,
            right_trigger: 255,
            left_x: i16::MIN,
            left_y: -32767,
            right_x,
            right_y: 0,
        };
        assert_eq!(first.submit(report(2, 5)), Some(expected(2, 5, 0)));
        assert_eq!(first.submit(report(0, 5)), Some(expected(0, 5, -42)));
        assert_eq!(first.submit(report(2, 1)), Some(expected(2, 1, -42)));
        let arrival = InputEvent::GamepadArrival { pad: 2 };
        assert_eq!(first.submit(arrival), Some(arrival));
        assert_eq!(first.feedback(), batch(500, 800, -8000));
        let mut losing = Route::open(&b, Some(gamepad));
        assert_eq!(losing.feedback(), batch(800, 800, -8000));
        assert_eq!(first.submit(report(2, 5)), Some(expected(2, 5, -42)));
        assert_eq!(first.feedback(), batch(800, 800, -8000));
        assert_eq!(
            first.submit(decode(7, &[0, 4, 0, 8])),
            Some(InputEvent::PointerMove { dx: 3, dy: 6 })
        );
        assert_eq!(second.feedback(), batch(500, 1000, -16000));
        assert!(matches!(
            second.submit(report(2, 5)),
            Some(InputEvent::GamepadState {
                right_x: 0,
                left_y: 32767,
                ..
            })
        ));
    }

    #[test]
    fn device_permission_still_controls_live_input_and_feedback() {
        use crate::client::{
            access::{CONTROLLER, Grants, KEYBOARD, MOUSE, VIEW},
            stream::Session,
        };
        use vibeshine_sdk::client::Signal;
        let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
        let cert = b"processed-input";
        pairing.host.trust(cert, None).unwrap();
        let client = pairing.client(Some(cert), Signal::Ordinary).unwrap();
        let mut session = Session::new(client, Arc::new(AtomicBool::new(false)));
        session.controller_enabled = false;
        session.input_only = true;
        session.connected.store(true, Ordering::Release);
        session.update(Grants(VIEW | KEYBOARD));
        let (mut b, _, _) = plans(InputPlan::new(75).unwrap(), selected());
        let session = Arc::new(session);
        b.client = Some(session.clone());
        let mut route = Route::open(&b, None);
        let event = decode(7, &[0, 4, 0, 8]);
        assert_eq!(route.submit(event), None);
        session.update(Grants(VIEW | MOUSE | KEYBOARD | CONTROLLER));
        assert_eq!(
            route.submit(event),
            Some(InputEvent::PointerMove { dx: 3, dy: 6 })
        );
        assert_eq!(route.submit(report(2, 5)), None);
        assert!(route.feedback().is_empty());
        session.update(Grants(VIEW | KEYBOARD));
        assert_eq!(route.submit(event), None);
        session.cancelled.store(true, Ordering::Release);
        session.update(Grants(VIEW | MOUSE));
        assert_eq!(route.submit(event), None);
    }

    #[test]
    fn control_provider_lifecycle() {
        struct Endpoint(Fixture);
        impl InputProvider for Endpoint {
            fn cleanup(&mut self) -> vibeshine_sdk::lifecycle::CleanupResult {
                self.0.cleanup()
            }
            fn apply(&mut self, event: InputEvent, d: &mut Decision) -> ProviderResult<()> {
                assert_eq!(event, InputEvent::PointerMove { dx: 3, dy: 6 });
                self.0.operate()?;
                d.fulfill(Ok(()))
            }
            fn poll_feedback(&mut self, d: &mut Decision) -> ProviderResult<Vec<GamepadFeedback>> {
                self.0.operate()?;
                d.fulfill(Ok(vec![rumble(2, 1000)]))
            }
        }
        let (b, _, _) = plans(InputPlan::new(75).unwrap(), selected());
        for feedback in [false, true] {
            contract::verify(Duration::from_millis(500), |fixture| {
                let b = b.clone();
                let layer = InputLayer::start_with_context(fixture.logger(), move |ctx| {
                    let (apply, poll) = b.input(
                        &ctx,
                        #[cfg(windows)]
                        None,
                    );
                    fixture.prepare_with_cleanup_hook(&ctx)?;
                    fixture.start()?;
                    Ok(poll.wrap(apply.wrap(Endpoint(fixture))))
                })
                .map_err(|err| err.to_string())?;
                if feedback {
                    let messages = layer
                        .poll_feedback()
                        .and_then(|r| r.wait())
                        .map_err(|err| err.to_string())?;
                    assert_eq!(messages, [rumble(2, 500)]);
                } else {
                    layer
                        .submit(decode(7, &[0, 4, 0, 8]))
                        .and_then(|r| r.wait())
                        .map_err(|err| err.to_string())?;
                }
                Ok(())
            });
        }
    }

    #[test]
    fn control_provider_outcomes() {
        use vibeshine_sdk::{
            logging::{Diagnostic, FailureAction, Warning},
            outcome::contract::{self as outcomes, Effect, InvalidEffects, Scenario},
        };

        struct Script {
            steps: mpsc::Receiver<Scenario>,
            applied: mpsc::Sender<Option<u16>>,
            logger: Logger,
        }
        impl Script {
            fn step(&self, d: &mut Decision) -> ProviderResult<Option<u16>> {
                let scenario = self.steps.recv()?;
                let explain = |reason, action| {
                    Decision::explained(
                        &self.logger,
                        Warning::new(
                            "Controller route changed",
                            reason,
                            "Controller uses a fallback or returns the provider error",
                        )
                        .for_operation("controller.test", action),
                    )
                };
                match scenario {
                    Scenario::Fulfilled | Scenario::Recovery => d.fulfill(Ok(Some(1000))),
                    Scenario::Idle => d.fulfill(Ok(None)),
                    Scenario::ExplainedFallback | Scenario::UnexplainedFallback => {
                        let reason = if scenario == Scenario::ExplainedFallback {
                            "Device unavailable"
                        } else {
                            ""
                        };
                        *d = explain(reason, FailureAction::UseFallback);
                        Ok(Some(2000))
                    }
                    Scenario::Unanswered => Ok(Some(1000)),
                    Scenario::Failed | Scenario::ContradictoryDisposition => {
                        *d = explain("No device remains", FailureAction::FailOperation);
                        if scenario == Scenario::Failed {
                            Err("provider failed".into())
                        } else {
                            Ok(Some(1000))
                        }
                    }
                }
            }
        }
        impl InputProvider for Script {
            fn apply(&mut self, event: InputEvent, d: &mut Decision) -> ProviderResult<()> {
                assert!(matches!(
                    event,
                    InputEvent::GamepadState {
                        pad: 2,
                        right_x: 0,
                        ..
                    }
                ));
                self.applied.send(self.step(d)?)?;
                Ok(())
            }
            fn poll_feedback(&mut self, d: &mut Decision) -> ProviderResult<Vec<GamepadFeedback>> {
                Ok(self
                    .step(d)?
                    .map(|low| rumble(2, low))
                    .into_iter()
                    .collect())
            }
        }
        let (tx, warnings) = mpsc::channel();
        let logger = Logger::with_diagnostics(move |event| {
            if let Diagnostic::Warning(w) = event {
                tx.send(w.clone()).unwrap();
            }
            Err(std::io::ErrorKind::BrokenPipe.into())
        });
        let (send, steps) = mpsc::channel();
        let (applied, events) = mpsc::channel();
        let (b, _, _) = plans(InputPlan::new(75).unwrap(), selected());
        let layer = InputLayer::start_with_context(logger.clone(), move |ctx| {
            let (apply, poll) = b.input(
                &ctx,
                #[cfg(windows)]
                None,
            );
            Ok(poll.wrap(apply.wrap(Script {
                steps,
                applied,
                logger,
            })))
        })
        .unwrap();
        for feedback in [false, true] {
            let invalid = if feedback {
                InvalidEffects {
                    unanswered: Effect::Delivered,
                    unexplained_fallback: Effect::Fallback,
                    contradictory_disposition: Effect::Delivered,
                }
            } else {
                InvalidEffects::default()
            };
            outcomes::verify_with_invalid_effects(invalid, |case| {
                send.send(case).unwrap();
                let result = if feedback {
                    layer.poll_feedback().unwrap().wait().map(|messages| {
                        match messages.as_slice() {
                            [] => None,
                            [message] if message == &rumble(2, 500) => Some(1000),
                            [message] if message == &rumble(2, 1000) => Some(2000),
                            _ => panic!("unexpected feedback"),
                        }
                    })
                } else {
                    let result = layer.submit(report(2, 5)).unwrap().wait();
                    let applied = events.try_recv().ok().flatten();
                    result.map(|()| applied)
                };
                let effect = match result {
                    Err(_) => Effect::Failed,
                    Ok(None) => Effect::Idle,
                    Ok(Some(1000)) => Effect::Delivered,
                    Ok(Some(2000)) => Effect::Fallback,
                    _ => panic!("unexpected controller result"),
                };
                let operation = if feedback {
                    "input.feedback"
                } else {
                    "input.apply"
                };
                let violation = warnings.try_iter().any(|w| {
                    w.operation == operation
                        && w.warning == "Plugin operation outcome violated its contract"
                });
                (effect, violation)
            });
        }
    }
}
