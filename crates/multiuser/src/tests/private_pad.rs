use super::*;
use crate::private::Channel;
use std::{thread, time::Instant};
use vibeshine_sdk::lifecycle::ProviderScope;

#[derive(Default)]
struct Pad {
    open: AtomicU64,
    last: Mutex<[u8; 12]>,
    rumble: AtomicU64,
}
struct Owner(Arc<Pad>);
impl Drop for Owner {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Ordering::SeqCst);
    }
}
impl Channel for Owner {
    fn publish(&self, data: &[u8; 12]) -> Result<(), Fault> {
        *self.0.last.lock().unwrap() = *data;
        Ok(())
    }
    fn motors(&self) -> Result<[u16; 2], Fault> {
        Ok([self.0.rumble.load(Ordering::SeqCst) as u16, 0])
    }
}
fn seat() -> (PrivatePads, Arc<Pad>) {
    let pad = Arc::new(Pad::default());
    let x = pad.clone();
    (
        PrivatePads::new(move || {
            x.open.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Owner(x.clone())))
        }),
        pad,
    )
}
fn reader(pads: PrivatePads, info: StreamInfo) -> InputLayer {
    InputLayer::start_with_context(Logger::stderr(MODULE_ID), move |ctx| {
        let mut input = InputHooks::default();
        let mut feedback = FeedbackHooks::default();
        pads.input(&info, &ctx, &mut input, &mut feedback);
        Ok(feedback.wrap(input.wrap(Desktop(None))))
    })
    .unwrap()
}
fn until(mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < TIMEOUT);
        thread::sleep(Duration::from_millis(3))
    }
}
#[test]
fn player_one_reserved_before_launch_and_retained_neutral_for_resume() {
    let (a, x) = seat();
    let (b, y) = seat();
    let mut scope = ProviderScope::new(Logger::stderr(MODULE_ID));
    a.preparation().application(&STREAM, &scope.context());
    assert_eq!(x.open.load(Ordering::SeqCst), 1);
    let console = reader(b, STREAM);
    let game = reader(a.clone(), STREAM);
    console.submit(state(0x4000, 1)).unwrap().wait().unwrap();
    game.submit(state(0x1000, 1)).unwrap().wait().unwrap();
    until(|| x.last.lock().unwrap()[1] == 16 && y.last.lock().unwrap()[1] == 64);
    let mut other = state(0x2000, 3);
    if let InputEvent::GamepadState { pad, .. } = &mut other {
        *pad = 1
    }
    game.submit(other).unwrap().wait().unwrap();
    x.rumble.store(199, Ordering::SeqCst);
    until(|| {
        game.poll_feedback().unwrap().wait().unwrap()
            == [GamepadFeedback {
                pad: 0,
                effect: GamepadEffect::Rumble { low: 199, high: 0 },
            }]
    });
    assert!(console.poll_feedback().unwrap().wait().unwrap().is_empty());
    assert_eq!(x.last.lock().unwrap()[1], 16);
    assert_eq!(x.open.load(Ordering::SeqCst), 1);
    drop(game);
    until(|| *x.last.lock().unwrap() == [0; 12]);
    assert_eq!(y.last.lock().unwrap()[1], 64);
    let resumed = reader(
        a.clone(),
        StreamInfo {
            resuming: true,
            generation: 99,
            ..STREAM
        },
    );
    resumed.submit(state(0x2000, 1)).unwrap().wait().unwrap();
    until(|| x.last.lock().unwrap()[1] == 32);
    drop(resumed);
    scope.finish_with(|| Ok(()));
    until(|| x.open.load(Ordering::SeqCst) == 0);
    drop(console);
    until(|| y.open.load(Ordering::SeqCst) == 0);
}
#[test]
fn disabled_grants_skip_binding_and_failed_launch_releases_only_its_pad() {
    let (a, x) = seat();
    let mut scope = ProviderScope::new(Logger::stderr(MODULE_ID));
    let app = a.preparation();
    app.application(
        &StreamInfo {
            controller: false,
            ..STREAM
        },
        &scope.context(),
    );
    assert_eq!(x.open.load(Ordering::SeqCst), 0);
    app.application(&STREAM, &scope.context());
    assert_eq!(x.open.load(Ordering::SeqCst), 1);
    let mut conflict = ProviderScope::new(Logger::stderr(MODULE_ID));
    app.application(
        &StreamInfo {
            session_id: 44,
            ..STREAM
        },
        &conflict.context(),
    );
    scope.finish_with(|| Ok(()));
    assert_eq!(x.open.load(Ordering::SeqCst), 0);
    app.application(
        &StreamInfo {
            session_id: 44,
            ..STREAM
        },
        &conflict.context(),
    );
    assert_eq!(x.open.load(Ordering::SeqCst), 1);
    conflict.finish_with(|| Ok(()));
    assert_eq!(x.open.load(Ordering::SeqCst), 0);
}
