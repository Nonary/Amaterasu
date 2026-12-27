//! Exercise the actual replacement, SDK worker, v2 messages and cleanup.
//! Only the Windows PnP boundary and driver file are simulated.
use super::*;
use crate::vhf::{Binding, serve};
use std::{
    io,
    sync::atomic::{AtomicU8, AtomicU16},
    thread,
    time::Instant,
};
use vibeshine_gamepad_reports::vhf::{Driver, Port, XBOX_SERIES, driver_error};

#[derive(Default)]
struct Device {
    // 0 = awaiting the HID collection, 1 = owned, 2 = lost
    phase: AtomicU8,
    rumble: AtomicU16,
    events: Mutex<Vec<Event>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    Create(u8),
    Input(u8, u32),
    Destroy(u8),
    Detached,
}

impl Device {
    fn push(&self, event: Event) {
        self.events.lock().unwrap().push(event);
    }
    fn check(&self, expected: &[Event]) {
        let start = Instant::now();
        while start.elapsed() < TIMEOUT {
            if *self.events.lock().unwrap() == expected {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*self.events.lock().unwrap(), expected);
    }
}

struct File(Arc<Device>);
impl Port for File {
    fn exchange(&self, op: u32, request: &[u8], reply: &mut [u8]) -> io::Result<usize> {
        if op == 0x800 {
            reply[..24].copy_from_slice(&[
                28, 0, 0, 0, 2, 0, 0, 0, 2, 0, 2, 0, 8, 0, 0, 0, 3, 0, 0, 0, 3, 0, 0, 0,
            ]);
            return Ok(reply.len());
        }
        let id = request[8];
        match op {
            // A non-plugin controller already occupies the first driver ID.
            0x801 if id == 0 => return Err(driver_error(170)),
            0x801 => {
                assert_eq!(request[12], XBOX_SERIES as u8);
                self.0.push(Event::Create(id));
            }
            0x802 => self.0.push(Event::Destroy(id)),
            0x803 => self.0.push(Event::Input(
                id,
                u32::from_le_bytes(request[12..16].try_into().unwrap()),
            )),
            0x804 => {
                let low = self.0.rumble.swap(0, Ordering::SeqCst);
                if low == 0 {
                    return Err(driver_error(259));
                }
                reply[..16].copy_from_slice(&[48, 0, 0, 0, 2, 0, 0, 0, id, 0, 0, 0, 4, 0, 8, 0]);
                reply[16..18].copy_from_slice(&low.to_le_bytes());
            }
            _ => panic!("Unexpected VHF operation {op}"),
        }
        Ok(reply.len())
    }
}

impl Binding for Arc<Device> {
    fn attach(&mut self) -> Result<bool, Fault> {
        match self.phase.load(Ordering::SeqCst) {
            3 => Err("The other host observed a new XInput slot".into()),
            p => Ok(p == 1),
        }
    }
    fn verify(&self) -> Result<(), Fault> {
        if self.phase.load(Ordering::SeqCst) == 1 {
            Ok(())
        } else {
            Err("The HID collection changed owner".into())
        }
    }
    fn detached(&self) -> Result<(), Fault> {
        self.push(Event::Detached);
        Ok(())
    }
}

fn desktop() -> (InputLayer, Arc<Device>) {
    let device = Arc::new(Device::default());
    let d = device.clone();
    let plugin = Multiuser(
        Mode::Vhf,
        Arc::new(move |link, cancel| {
            let driver = Driver::query(Box::new(File(d.clone()))).unwrap();
            serve(link, cancel, driver, |_| Ok(Some(d.clone())))
        }),
    );
    let layer = InputLayer::start_with_context(Logger::stderr(MODULE_ID), move |ctx| {
        Ok(wrap(plugin, &ctx, Desktop(None)))
    })
    .unwrap();
    (layer, device)
}

#[test]
fn separate_driver_ids_for_pad_zero_and_local_recovery_after_ownership_loss() {
    use Event::*;
    assert!(Mode::Vhf.game_environment().is_empty());
    let (a, x) = desktop();
    let (b, y) = desktop();
    let (blocked, z) = desktop();
    a.submit(state(0x1000, 1)).unwrap().wait().unwrap();
    x.check(&[Create(1)]);
    z.phase.store(3, Ordering::SeqCst);
    z.rumble.store(123, Ordering::SeqCst);
    blocked.submit(state(0x8000, 1)).unwrap().wait().unwrap();
    z.check(&[Create(2), Destroy(2), Detached]);
    assert_eq!(z.rumble.load(Ordering::SeqCst), 123);
    drop(blocked);
    b.submit(state(0x2000, 1)).unwrap().wait().unwrap();
    y.check(&[Create(2)]);
    x.rumble.store(456, Ordering::SeqCst);
    y.phase.store(1, Ordering::SeqCst);
    y.check(&[Create(2), Input(2, 0x2000)]);
    x.check(&[Create(1)]);
    assert_eq!(x.rumble.load(Ordering::SeqCst), 456);
    assert!(a.poll_feedback().unwrap().wait().unwrap().is_empty());
    x.phase.store(1, Ordering::SeqCst);
    x.check(&[Create(1), Input(1, 0x1000)]);
    let start = Instant::now();
    loop {
        let feedback = a.poll_feedback().unwrap().wait().unwrap();
        if !feedback.is_empty() {
            assert_eq!(
                feedback,
                [GamepadFeedback {
                    pad: 0,
                    effect: GamepadEffect::Rumble { low: 456, high: 0 }
                }]
            );
            break;
        }
        assert!(start.elapsed() < TIMEOUT);
        thread::sleep(Duration::from_millis(2));
    }
    assert!(b.poll_feedback().unwrap().wait().unwrap().is_empty());
    x.phase.store(2, Ordering::SeqCst);
    x.check(&[Create(1), Input(1, 0x1000), Destroy(1), Detached]);
    a.submit(state(0x2000, 1)).unwrap().wait().unwrap();
    a.submit(POINTER).unwrap().wait().unwrap();
    b.submit(state(0x4000, 1)).unwrap().wait().unwrap();
    y.check(&[Create(2), Input(2, 0x2000), Input(2, 0x4000)]);
    a.submit(state(0, 0)).unwrap().wait().unwrap();
    x.phase.store(1, Ordering::SeqCst);
    a.submit(state(0x8000, 1)).unwrap().wait().unwrap();
    x.check(&[
        Create(1),
        Input(1, 0x1000),
        Destroy(1),
        Detached,
        Create(1),
        Input(1, 0x8000),
    ]);
    drop(a);
    x.check(&[
        Create(1),
        Input(1, 0x1000),
        Destroy(1),
        Detached,
        Create(1),
        Input(1, 0x8000),
        Destroy(1),
        Detached,
    ]);
    drop(b);
    y.check(&[
        Create(2),
        Input(2, 0x2000),
        Input(2, 0x4000),
        Destroy(2),
        Detached,
    ]);
}

#[test]
fn first_slot_requires_a_clean_desktop() {
    use crate::vhf::expected_slots;
    assert_eq!(expected_slots(0, 0).unwrap(), 1);
    assert!(expected_slots(1, 0).is_err());
    assert!(expected_slots(2, 0).is_err());
    assert_eq!(expected_slots(1, 1).unwrap(), 3);
    assert_eq!(expected_slots(2, 1).unwrap(), 3);
    assert!(expected_slots(15, 4).is_err());
}
