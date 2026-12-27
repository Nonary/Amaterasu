use super::*;
use std::cell::Cell;
use vibeshine_sdk::{
    lifecycle::ProviderScope,
    outcome::Disposition,
    stream::{BatteryStatus, InputProvider, ProviderResult},
};

static DEVICES: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Default)]
struct Device {
    writes: RefCell<Vec<(u32, Vec<u8>)>>,
    invalid: Cell<bool>,
    bad_feedback: Cell<bool>,
    fail_release: Cell<Option<u8>>,
    busy: Cell<Option<u8>>,
    ambiguous: Cell<Option<u8>>,
    feedback: Cell<bool>,
}

struct Shared(Rc<Device>);
impl protocol::Port for Shared {
    fn exchange(&self, op: u32, data: &[u8], reply: &mut [u8]) -> io::Result<usize> {
        self.0.exchange(op, data, reply)
    }
}

impl protocol::Port for Device {
    fn exchange(&self, function: u32, request: &[u8], reply: &mut [u8]) -> io::Result<usize> {
        let size = match function {
            0x800 => 8,
            0x801 | 0x807 => 16,
            0x802 | 0x804 => 12,
            0x803 | 0x806 => 28,
            0x805 => 22,
            _ => panic!("unrecognized device operation"),
        };
        assert_eq!(request.len(), size);
        assert_eq!(&request[..8], &[size as u8, 0, 0, 0, 2, 0, 0, 0]);
        self.writes.borrow_mut().push((function, request.to_vec()));
        match function {
            0x800 => {
                assert_eq!(reply.len(), 28);
                reply[..24].copy_from_slice(&[
                    28, 0, 0, 0, 2, 0, 0, 0, 2, 0, 2, 0, 0x7c, 0, 0, 0, 31, 0, 0, 0, 16, 0, 0, 0,
                ]);
                if self.invalid.get() {
                    reply[4] = 1;
                }
            }
            0x801 if self.busy.get() == Some(request[8]) => {
                return Err(protocol::driver_error(170));
            }
            0x801 if self.ambiguous.get() == Some(request[8]) => return Ok(1),
            0x802 if self.fail_release.get() == Some(request[8]) => {
                return Err(ErrorKind::Other.into());
            }
            0x804 => {
                assert_eq!(reply.len(), 48);
                reply[..12].copy_from_slice(&[48, 0, 0, 0, 2, 0, 0, 0, request[8], 0, 0, 0]);
                if self.feedback.replace(false) {
                    reply[12..24].copy_from_slice(&[5, 0, 32, 0, 11, 1, 22, 2, 25, 26, 27, 3]);
                    reply[26] = 1;
                    reply[37] = 6;
                }
                if self.bad_feedback.replace(false) {
                    reply[8] ^= 1;
                } else if reply[12] == 0 {
                    return Err(protocol::driver_error(259));
                }
            }
            _ => assert!(reply.is_empty()),
        }
        Ok(reply.len())
    }
}

impl Device {
    fn calls(&self, function: u32) -> Vec<Vec<u8>> {
        self.writes
            .borrow()
            .iter()
            .filter(|(op, _)| *op == function)
            .map(|(_, data)| data.clone())
            .collect()
    }
}

struct Desktop;
impl InputProvider for Desktop {
    fn apply(&mut self, event: InputEvent, decision: &mut Decision) -> ProviderResult<()> {
        assert!(event.controller_slot().is_none());
        if matches!(event, InputEvent::Key { pressed: true, .. }) {
            return Ok(()); // A lost provider acknowledgement must stay visible.
        }
        decision.fulfill(Ok(()))
    }
}

fn route(
    scope: &ProviderScope,
    device: Rc<Device>,
    mode: GamepadMode,
) -> impl InputProvider + use<> {
    let mut apply = InputHooks::default();
    let mut feedback = FeedbackHooks::default();
    let mode = Preference::resolve(mode, None, None, scope.context().logger());
    let pads = Pads::new(mode, scope.context().logger().clone(), move || {
        Driver::query(Box::new(Shared(device.clone())))
    });
    bind(
        &scope.context(),
        Backend::session(&scope.context(), pads),
        &mut apply,
        &mut feedback,
    );
    scope.started();
    feedback.wrap(apply.wrap(Desktop))
}

fn send(provider: &mut impl InputProvider, event: InputEvent) -> Decision {
    let mut decision = Decision::default();
    provider.apply(event, &mut decision).unwrap();
    decision
}

fn announce(pad: u8) -> InputEvent {
    InputEvent::GamepadConnected {
        pad,
        family: GamepadFamily::PlayStation,
        capabilities: GamepadCapabilities {
            touchpad: true,
            gyroscope: true,
            ..Default::default()
        },
    }
}

fn report(pad: u8) -> InputEvent {
    InputEvent::GamepadState {
        pad,
        active_mask: 1 << pad,
        buttons: 0x1001,
        left_trigger: 77,
        right_trigger: 88,
        left_x: -1,
        left_y: 300,
        right_x: -256,
        right_y: 42,
    }
}

#[test]
fn apollo_vhf_translates_state_feedback_and_recovers_from_a_malformed_reply() {
    let _serial = DEVICES.lock().unwrap_or_else(|e| e.into_inner());
    let device = Rc::new(Device::default());
    let mut scope = ProviderScope::new(Logger::new(|_| Err(ErrorKind::BrokenPipe.into())));
    let mut provider = route(&scope, device.clone(), GamepadMode::DualSense);
    assert!(
        send(
            &mut provider,
            InputEvent::Key {
                usage: 4,
                pressed: true
            }
        )
        .check_result(true)
        .is_err()
    );
    let touch = |phase| InputEvent::GamepadTouch {
        pad: 5,
        contact: 101,
        phase,
        x: 65535,
        y: 256,
    };
    for event in [
        announce(5),
        report(5),
        touch(TouchPhase::Down),
        touch(TouchPhase::Up),
        InputEvent::GamepadMotion {
            pad: 5,
            sensor: MotionSensor::Gyroscope,
            sample: [1000, -2000, 3000],
        },
        InputEvent::GamepadBattery {
            pad: 5,
            status: BatteryStatus::Charging,
            percent: Some(89),
        },
    ] {
        assert_eq!(send(&mut provider, event), Decision::fulfilled());
    }
    assert_eq!(&device.calls(0x801)[0][8..], &[5, 0, 0, 0, 6, 0, 0, 0]);
    assert_eq!(
        &device.calls(0x803)[0][12..],
        &[1, 16, 0, 0, 255, 255, 44, 1, 0, 255, 42, 0, 77, 88, 0, 0]
    );
    assert_eq!(
        &device.calls(0x805)[0][12..],
        &[0, 1, 255, 255, 0, 1, 255, 255, 0, 0]
    );
    assert_eq!(device.calls(0x805)[1][13], 2);
    assert_eq!(&device.calls(0x806)[0][12..20], &[2, 0, 0, 0, 232, 3, 0, 0]);
    assert_eq!(&device.calls(0x807)[0][12..], &[89, 3, 0, 0]);
    device.feedback.set(true);
    let mut decision = Decision::default();
    let batch = provider.poll_feedback(&mut decision).unwrap();
    assert_eq!(decision, Decision::fulfilled());
    assert!(batch.iter().all(|e| e.pad == 5));
    assert_eq!(
        batch[0].effect,
        GamepadEffect::MotionRate {
            sensor: MotionSensor::Gyroscope,
            hz: 100
        }
    );
    assert_eq!(
        batch[1].effect,
        GamepadEffect::Rumble {
            low: 267,
            high: 534
        }
    );
    assert_eq!(batch[2].effect, GamepadEffect::Lightbar([25, 26, 27]));
    assert!(
        matches!(batch[3].effect,GamepadEffect::AdaptiveTriggers{left:Some(l),right:Some(r)} if l[0]==1 && r[0]==6)
    );
    assert!(provider.poll_feedback(&mut decision).unwrap().is_empty());
    assert_eq!(decision, Decision::fulfilled());
    assert!(device.calls(0x802).is_empty());
    device.bad_feedback.set(true);
    let stopped = provider.poll_feedback(&mut decision).unwrap();
    assert_eq!(stopped[0].effect, GamepadEffect::Rumble { low: 0, high: 0 });
    decision
        .check(Some(Disposition::Changed(FailureAction::Degrade)))
        .unwrap();
    assert_eq!(device.calls(0x802).len(), 1);
    let late = send(&mut provider, touch(TouchPhase::Move));
    late.check(Some(Disposition::Changed(FailureAction::Degrade)))
        .unwrap();
    assert_eq!(device.calls(0x801).len(), 1);
    assert_eq!(send(&mut provider, report(5)), Decision::fulfilled());
    scope.finish();
    assert_eq!(device.calls(0x802).len(), 2);
    send(&mut provider, announce(5))
        .check(Some(Disposition::Changed(FailureAction::Degrade)))
        .unwrap();
    assert_eq!(device.calls(0x801).len(), 2);
}

#[test]
fn apollo_vhf_two_clients_get_independent_slots_and_a_failed_release_stays_fenced() {
    let _serial = DEVICES.lock().unwrap_or_else(|e| e.into_inner());
    let logger = Logger::stderr("vhf-test");
    let a = Rc::new(Device::default());
    let b = Rc::new(Device::default());
    let mut first = ProviderScope::new(logger.clone());
    let mut second = ProviderScope::new(logger.clone());
    let mut owner = route(&first, a.clone(), GamepadMode::Auto);
    let mut guest = route(&second, b.clone(), GamepadMode::Xbox360);
    assert_eq!(send(&mut owner, announce(0)), Decision::fulfilled());
    send(&mut guest, announce(0))
        .check(Some(Disposition::Changed(FailureAction::UseFallback)))
        .unwrap();
    assert_eq!(a.calls(0x801)[0][8], 0);
    assert_eq!(a.calls(0x801)[0][12], 5);
    assert_eq!(b.calls(0x801)[0][8], 1);
    assert_eq!(b.calls(0x801)[0][12], 4);
    assert_eq!(send(&mut owner, announce(14)), Decision::fulfilled());
    assert_eq!(send(&mut owner, announce(15)), Decision::fulfilled());
    a.fail_release.set(Some(14));
    first.finish();
    assert_eq!(
        a.calls(0x802)
            .iter()
            .map(|bytes| bytes[8])
            .collect::<Vec<_>>(),
        [0, 14, 15]
    );
    assert!(b.calls(0x802).is_empty());
    assert_eq!(send(&mut guest, report(0)), Decision::fulfilled());
    assert_eq!(b.calls(0x803)[0][8], 1);
    assert!(
        ResourceReuse::AfterRelease("Vibeshine VHF controller 14".into())
            .claim(&logger)
            .is_err()
    );
    ResourceReuse::AfterRelease("Vibeshine VHF controller 15".into())
        .claim(&logger)
        .unwrap()
        .confirm_release();
    second.finish();
    assert_eq!(b.calls(0x802)[0][8], 1);
}

#[test]
fn apollo_vhf_refuses_an_unverified_driver_without_breaking_desktop_input() {
    let _serial = DEVICES.lock().unwrap_or_else(|e| e.into_inner());
    let device = Rc::new(Device::default());
    device.invalid.set(true);
    let mut scope = ProviderScope::new(Logger::stderr("vhf-test"));
    let mut input = route(&scope, device.clone(), GamepadMode::Inherit);
    send(&mut input, announce(7))
        .check(Some(Disposition::Changed(FailureAction::Degrade)))
        .unwrap();
    assert!(device.calls(0x801).is_empty());
    assert_eq!(
        send(
            &mut input,
            InputEvent::Key {
                usage: 4,
                pressed: false
            }
        ),
        Decision::fulfilled()
    );
    scope.finish();
}

#[test]
fn apollo_vhf_keeps_busy_slots_intact_and_cleans_up_an_ambiguous_create() {
    let _serial = DEVICES.lock().unwrap_or_else(|e| e.into_inner());
    let device = Rc::new(Device::default());
    device.busy.set(Some(9));
    let mut scope = ProviderScope::new(Logger::stderr("vhf-test"));
    let mut input = route(&scope, device.clone(), GamepadMode::Auto);
    assert_eq!(send(&mut input, announce(9)), Decision::fulfilled());
    assert_eq!(device.calls(0x801)[1][8], 10);
    let mut partial = report(9);
    if let InputEvent::GamepadState { buttons, .. } = &mut partial {
        *buttons |= 0x10000;
    }
    send(&mut input, partial)
        .check(Some(Disposition::Changed(FailureAction::Degrade)))
        .unwrap();
    assert_eq!(device.calls(0x803)[0][8], 10);
    assert_eq!(send(&mut input, report(9)), Decision::fulfilled());
    assert!(device.calls(0x802).is_empty());
    device.ambiguous.set(Some(11));
    send(&mut input, announce(11))
        .check(Some(Disposition::Changed(FailureAction::Degrade)))
        .unwrap();
    assert_eq!(device.calls(0x802)[0][8], 11);
    device.ambiguous.set(None);
    let mut pcm = announce(11);
    if let InputEvent::GamepadConnected { capabilities, .. } = &mut pcm {
        capabilities.pcm_haptics = true;
    }
    send(&mut input, pcm)
        .check(Some(Disposition::Changed(FailureAction::Degrade)))
        .unwrap();
    assert_eq!(send(&mut input, report(11)), Decision::fulfilled());
    scope.finish();
    assert_eq!(
        device.calls(0x802).iter().map(|b| b[8]).collect::<Vec<_>>(),
        [11, 10, 11]
    );
}

#[test]
fn vhf_query_lists_usable_profiles_without_creating_devices() {
    let device = Rc::new(Device::default());
    let driver = Driver::query(Box::new(Shared(device.clone()))).unwrap();
    let description = driver.description();
    for name in [
        "Xbox One",
        "Xbox Series",
        "DualShock 4",
        "DualSense",
        "Switch Pro",
        "16 controllers",
    ] {
        assert!(description.contains(name), "{description}");
    }
    assert_eq!(device.writes.borrow().len(), 1);
    assert_eq!(device.calls(0x800).len(), 1);
}

#[test]
fn windows_controller_model_respects_app_host_and_client_in_that_order() {
    let logger = Logger::new(|_| Ok(()));
    for (name, expected) in [
        ("vhf_xbox", XBOX_SERIES),
        ("vhf_xbox_one", XBOX_ONE),
        ("ds4", DUALSHOCK),
        ("vhf_ds4", DUALSHOCK),
        ("vhf_ds5", DUALSENSE),
        ("vhf_switch", SWITCH),
        ("usbip_ds5", DUALSENSE),
        ("x360", XBOX_SERIES),
    ] {
        let selected = Preference::resolve(GamepadMode::Inherit, Some(name), Some("3"), &logger);
        assert_eq!(selected.preferred(0, report(0)), expected);
        assert_eq!(selected.preferred(1, announce(1)), expected);
        assert_eq!(selected.xbox_360, name == "x360");
        let app = Preference::resolve(GamepadMode::XboxOne, Some(name), Some("1"), &logger);
        assert_eq!(app.preferred(0, announce(0)), XBOX_ONE);
    }
    let auto = Preference::resolve(GamepadMode::Auto, Some("vhf_switch"), Some("2"), &logger);
    assert_eq!(auto.preferred(0, report(0)), XBOX_SERIES);
    assert_eq!(auto.preferred(1, report(1)), DUALSHOCK);
    assert_eq!(auto.preferred(0, announce(0)), DUALSHOCK);
    let invalid = Preference::resolve(GamepadMode::Inherit, Some("vhf"), Some("65536"), &logger);
    assert_eq!(invalid.preferred(0, report(0)), XBOX_SERIES);
}

#[test]
#[cfg(windows)]
fn auto_selection_respects_motion_and_touchpad_switches() {
    let logger = Logger::new(|_| Ok(()));
    let mut settings = crate::config::Settings::default();
    let choose = |settings: &crate::config::Settings| {
        Preference::for_launch(GamepadMode::Auto, settings, None, &logger)
    };
    let unknown = InputEvent::GamepadConnected {
        pad: 0,
        family: GamepadFamily::Unknown,
        capabilities: GamepadCapabilities {
            gyroscope: true,
            touchpad: true,
            ..Default::default()
        },
    };
    assert_eq!(choose(&settings).preferred(0, unknown), DUALSHOCK);
    settings
        .options
        .insert("motion_as_ds4".into(), false.into());
    assert_eq!(choose(&settings).preferred(0, unknown), DUALSHOCK);
    settings
        .options
        .insert("touchpad_as_ds4".into(), false.into());
    assert_eq!(choose(&settings).preferred(0, unknown), XBOX_SERIES);
    assert_eq!(choose(&settings).preferred(0, announce(0)), DUALSHOCK);
}

#[test]
fn late_capabilities_request_motion_once_without_replacing_an_early_controller() {
    let _serial = DEVICES.lock().unwrap_or_else(|e| e.into_inner());
    let device = Rc::new(Device::default());
    let mut scope = ProviderScope::new(Logger::new(|_| Ok(())));
    let mut input = route(&scope, device.clone(), GamepadMode::DualShock4);
    assert_eq!(send(&mut input, report(2)), Decision::fulfilled());
    let mut limited = announce(2);
    if let InputEvent::GamepadConnected { capabilities, .. } = &mut limited {
        capabilities.pcm_haptics = true;
    }
    for _ in 0..2 {
        send(&mut input, limited)
            .check(Some(Disposition::Changed(FailureAction::Degrade)))
            .unwrap();
    }
    for _ in 0..2 {
        assert_eq!(send(&mut input, announce(2)), Decision::fulfilled());
    }
    let mut decision = Decision::default();
    let feedback = input.poll_feedback(&mut decision).unwrap();
    assert_eq!(
        feedback,
        [GamepadFeedback {
            pad: 2,
            effect: GamepadEffect::MotionRate {
                sensor: MotionSensor::Gyroscope,
                hz: 100
            },
        }]
    );
    assert_eq!(decision, Decision::fulfilled());
    assert!(input.poll_feedback(&mut decision).unwrap().is_empty());
    assert_eq!(device.calls(0x801).len(), 1);
    scope.finish();
    assert_eq!(device.calls(0x802).len(), 1);
}

#[test]
fn driver_retry_preserves_the_access_error_and_recovers_on_the_next_open() {
    let _serial = DEVICES.lock().unwrap_or_else(|e| e.into_inner());
    let denied = Cell::new(true);
    let mut pads = Pads::new(Preference::default(), Logger::new(|_| Ok(())), move || {
        if denied.replace(false) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Driver::query(Box::new(Device::default()))
    });
    for _ in 0..2 {
        assert_eq!(
            pads.ensure(1, announce(1)).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
    }
    pads.retry = Some((Instant::now(), ErrorKind::PermissionDenied));
    assert_eq!(pads.apply(1, announce(1)), Decision::fulfilled());
    assert!(pads.retry.is_none());
    pads.close().unwrap();
}

mod retained;
