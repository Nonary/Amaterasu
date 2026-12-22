use super::*;
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
struct Journal {
    writes: Mutex<Vec<(u32, Vec<u8>)>>,
    fail_neutral: AtomicBool,
    rumble: AtomicBool,
    stall: (Mutex<bool>, Condvar),
}

impl Journal {
    fn calls(&self, operation: u32) -> Vec<Vec<u8>> {
        self.writes
            .lock()
            .unwrap()
            .iter()
            .filter(|(op, _)| *op == operation)
            .map(|(_, data)| data.clone())
            .collect()
    }

    fn open(self: &Arc<Self>, pad: PlayerOne, logger: &Logger) -> PlayerOneRoute {
        let journal = self.clone();
        PlayerOneRoute::open_with(pad, logger, move || {
            Driver::query(Box::new(Recorded(
                journal.clone(),
                Rc::new(Device::default()),
            )))
        })
        .unwrap()
    }
}

struct Recorded(Arc<Journal>, Rc<Device>);

impl protocol::Port for Recorded {
    fn exchange(&self, op: u32, data: &[u8], reply: &mut [u8]) -> io::Result<usize> {
        self.0.writes.lock().unwrap().push((op, data.to_vec()));
        if op == 0x803 {
            let (blocked, release) = &self.0.stall;
            let _wait = release
                .wait_timeout_while(blocked.lock().unwrap(), Duration::from_secs(3), |blocked| {
                    *blocked
                })
                .unwrap();
        }
        if op == 0x803
            && data[12..].iter().all(|b| *b == 0)
            && self.0.fail_neutral.swap(false, Ordering::AcqRel)
        {
            return Err(ErrorKind::Other.into());
        }
        if op == 0x804 && self.0.rumble.swap(false, Ordering::AcqRel) {
            self.1.feedback.set(true);
        }
        self.1.exchange(op, data, reply)
    }
}

fn hook(scope: &ProviderScope, route: &PlayerOneRoute) -> impl InputProvider + use<> {
    let mut input = InputHooks::default();
    let mut feedback = FeedbackHooks::default();
    bind(
        &scope.context(),
        Backend::Retained(route.clone()),
        &mut input,
        &mut feedback,
    );
    scope.started();
    feedback.wrap(input.wrap(Desktop))
}

fn dropped_log() -> Logger {
    Logger::new(|_| Err(ErrorKind::BrokenPipe.into()))
}

#[test]
fn forced_player_one_releases_input_and_keeps_only_its_identity_across_pause() {
    let _serial = DEVICES.lock().unwrap_or_else(|e| e.into_inner());
    let journal = Arc::new(Journal::default());
    let logger = dropped_log();
    let mut scope = ProviderScope::new(logger.clone());
    let mode = Preference::resolve(GamepadMode::Inherit, None, Some("1"), &logger);
    let route = journal.open(PlayerOne::new(mode), &logger);
    assert_eq!(journal.calls(0x801)[0][12], DUALSHOCK as u8);
    let mut input = hook(&scope, &route);
    let mut inactive = report(0);
    if let InputEvent::GamepadState { active_mask, .. } = &mut inactive {
        *active_mask = 0;
    }
    let contact = InputEvent::GamepadTouch {
        pad: 0,
        contact: 101,
        phase: TouchPhase::Down,
        x: 100,
        y: 200,
    };
    for event in [
        announce(0),
        report(0),
        contact,
        InputEvent::GamepadMotion {
            pad: 0,
            sensor: MotionSensor::Gyroscope,
            sample: [1, 2, 3],
        },
        inactive,
    ] {
        assert_eq!(send(&mut input, event), Decision::fulfilled());
    }
    assert_eq!(journal.calls(0x803).last().unwrap()[12..], [0; 16]);
    assert_eq!(journal.calls(0x805).last().unwrap()[13], 5);
    assert_eq!(journal.calls(0x806).last().unwrap()[16..], [0; 12]);
    assert!(journal.calls(0x802).is_empty());
    send(&mut input, contact)
        .check(Some(Disposition::Changed(FailureAction::Degrade)))
        .unwrap();
    assert_eq!(journal.calls(0x805).len(), 2);
    assert_eq!(send(&mut input, announce(0)), Decision::fulfilled());
    assert_eq!(send(&mut input, report(0)), Decision::fulfilled());
    assert_eq!(send(&mut input, report(3)), Decision::fulfilled());
    let mut decision = Decision::default();
    let output = input.poll_feedback(&mut decision).unwrap();
    assert!(
        output
            .iter()
            .any(|message| matches!(message.effect, GamepadEffect::MotionRate { .. }))
    );
    assert_eq!(decision, Decision::fulfilled());
    let parked = route.park().unwrap();
    assert!(route.park().is_none());
    assert_eq!(
        journal
            .calls(0x802)
            .iter()
            .map(|v| v[8])
            .collect::<Vec<_>>(),
        [3]
    );
    assert_eq!(journal.calls(0x803).last().unwrap()[12..], [0; 16]);

    journal.rumble.store(true, Ordering::Release);
    let resumed = journal.open(parked, &logger);
    assert!(resumed.feedback(&mut decision).is_empty());
    let before = journal.writes.lock().unwrap().len();
    send(&mut input, report(0))
        .check(Some(Disposition::Changed(FailureAction::Degrade)))
        .unwrap();
    assert!(input.poll_feedback(&mut decision).unwrap().is_empty());
    decision
        .check(Some(Disposition::Changed(FailureAction::Degrade)))
        .unwrap();
    assert_eq!(journal.writes.lock().unwrap().len(), before);
    scope.finish();
    assert_eq!(resumed.apply(report(0)), Decision::fulfilled());
    assert_eq!(journal.calls(0x803).last().unwrap()[12..16], [1, 16, 0, 0]);
    assert_eq!(journal.calls(0x800).len(), 1);
    assert_eq!(journal.calls(0x801).len(), 2);
    drop(resumed.park().unwrap());
    assert_eq!(
        journal
            .calls(0x802)
            .iter()
            .map(|v| v[8])
            .collect::<Vec<_>>(),
        [3, 0]
    );
}

#[test]
fn failed_neutral_report_retires_the_device_and_resume_can_recover() {
    let _serial = DEVICES.lock().unwrap_or_else(|e| e.into_inner());
    let journal = Arc::new(Journal::default());
    let logger = dropped_log();
    let route = journal.open(PlayerOne::new(Preference::default()), &logger);
    assert_eq!(route.apply(report(0)), Decision::fulfilled());
    journal.fail_neutral.store(true, Ordering::Release);
    let parked = route.park().unwrap();
    assert_eq!(journal.calls(0x802).len(), 1);
    let resumed = journal.open(parked, &logger);
    assert_eq!(resumed.apply(report(0)), Decision::fulfilled());
    assert_eq!(journal.calls(0x801).len(), 2);
    drop(resumed);
    assert_eq!(journal.calls(0x802).len(), 2);
}

#[test]
fn timed_out_input_is_not_replayed_or_transferred_to_the_next_worker() {
    let _serial = DEVICES.lock().unwrap_or_else(|e| e.into_inner());
    let journal = Arc::new(Journal::default());
    let logger = dropped_log();
    let route = journal.open(PlayerOne::new(Preference::default()), &logger);
    *journal.stall.0.lock().unwrap() = true;
    route
        .apply(report(0))
        .check(Some(Disposition::Changed(FailureAction::Degrade)))
        .unwrap();
    let parked = route.park().unwrap();
    *journal.stall.0.lock().unwrap() = false;
    journal.stall.1.notify_all();
    assert_eq!(journal.calls(0x803).len(), 1);
    let resumed = journal.open(parked, &logger);
    assert_eq!(resumed.apply(report(0)), Decision::fulfilled());
    assert_eq!(journal.calls(0x803).len(), 2);
    assert_eq!(journal.calls(0x800).len(), 2);
}

#[test]
fn persistent_controller_reports_model_substitution_only_for_the_mismatched_family() {
    let _serial = DEVICES.lock().unwrap_or_else(|e| e.into_inner());
    let journal = Arc::new(Journal::default());
    let logger = dropped_log();
    let route = journal.open(PlayerOne::new(Preference::default()), &logger);
    let connected = |family| InputEvent::GamepadConnected {
        pad: 0,
        family,
        capabilities: GamepadCapabilities::default(),
    };
    for _ in 0..2 {
        route
            .apply(connected(GamepadFamily::PlayStation))
            .check(Some(Disposition::Changed(FailureAction::UseFallback)))
            .unwrap();
    }
    assert_eq!(
        route.apply(connected(GamepadFamily::Xbox)),
        Decision::fulfilled()
    );
    assert_eq!(journal.calls(0x801).len(), 1);
    assert_eq!(journal.calls(0x801)[0][12], XBOX_SERIES as u8);
    assert!(journal.calls(0x802).is_empty());
}

#[cfg(windows)]
#[test]
fn ordinary_moonlight_uses_the_saved_model_and_live_grants_before_the_vhf_hook() {
    use crate::client::access::{CONTROLLER, Grants, VIEW};
    use crate::moonlight::{
        extensions::Bindings,
        tests::{reserve_desktop_with, sessions_fixture},
    };
    let _serial = DEVICES.lock().unwrap_or_else(|e| e.into_inner());
    let (_database, pairing) = crate::tests::moonlight_pairing_fixture();
    pairing
        .config
        .save(&serde_json::json!({"gamepad":"vhf_ds5"}), false, None)
        .unwrap();
    let (sessions, _) = sessions_fixture();
    reserve_desktop_with(&sessions, &pairing, &[("gcpersist", "1"), ("psmap", "1")])
        .unwrap_or_else(|_| panic!("desktop launch refused"))
        .sent();
    let (session, pad) = {
        let guard = sessions.lock();
        let launch = guard.as_ref().unwrap();
        assert!(launch.player_one(false, None).is_none());
        (
            launch.extension.clone().unwrap(),
            launch.player_one(true, None).unwrap(),
        )
    };
    assert!(!session.client.profile.active);
    assert!(session.controller_allowed());
    session.connected.store(true, Ordering::Release);
    assert!(session.live());
    let logger = dropped_log();
    let mut scope = ProviderScope::new(logger.clone());
    let journal = Arc::new(Journal::default());
    let route = journal.open(pad, &logger);
    assert_eq!(journal.calls(0x801)[0][12], DUALSENSE as u8);
    let mut bindings = Bindings::default();
    bindings.client = Some(session.clone());
    let (input, feedback) = bindings.input(&scope.context(), Some(route));
    scope.started();
    let mut provider = feedback.wrap(input.wrap(Desktop));
    assert_eq!(send(&mut provider, report(0)), Decision::fulfilled());
    let before = journal.writes.lock().unwrap().len();
    session.update(Grants(VIEW));
    assert!(session.take_input_reset());
    assert!(
        sessions
            .lock()
            .as_ref()
            .unwrap()
            .player_one(true, None)
            .is_none()
    );
    send(&mut provider, report(0))
        .check(Some(Disposition::Changed(FailureAction::Degrade)))
        .unwrap();
    let mut decision = Decision::default();
    assert!(provider.poll_feedback(&mut decision).unwrap().is_empty());
    assert_eq!(decision, Decision::fulfilled());
    assert_eq!(journal.writes.lock().unwrap().len(), before);
    session.update(Grants(VIEW | CONTROLLER));
    assert_eq!(send(&mut provider, report(0)), Decision::fulfilled());
    assert_eq!(journal.calls(0x803).len(), 2);
    session.cancelled.store(true, Ordering::Release);
    send(&mut provider, report(0))
        .check(Some(Disposition::Changed(FailureAction::Degrade)))
        .unwrap();
    assert_eq!(journal.calls(0x803).len(), 2);
    scope.finish();
}
