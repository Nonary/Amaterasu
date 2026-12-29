use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};
use streaming_host_sdk::network::NetworkError;
use streaming_host_sdk::stream::{
    CaptureProvider, InputEvent, InputProvider, ProviderResult, VideoProvider,
};
use vibeshine::stream_layers::{CaptureLayer, InputLayer, LayerError, VideoLayer};

const TIMEOUT: Duration = Duration::from_secs(3);

// A non-Send backend like a thread-local device context. Check its entire
// lifetime on its owning worker, including teardown after draining the queue.
struct Device {
    owner: Rc<thread::ThreadId>,
    name: &'static str,
    closed: Sender<&'static str>,
}

impl Device {
    fn open(name: &'static str, closed: Sender<&'static str>) -> Self {
        assert_eq!(thread::current().name(), Some(name));
        Self {
            owner: Rc::new(thread::current().id()),
            name,
            closed,
        }
    }

    fn check_thread(&self) {
        assert_eq!(thread::current().id(), *self.owner);
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.check_thread();
        self.closed.send(self.name).unwrap();
    }
}

struct Input(Device, Sender<InputEvent>);
impl InputProvider for Input {
    fn apply(
        &mut self,
        event: InputEvent,
        decision: &mut streaming_host_sdk::outcome::Decision,
    ) -> ProviderResult<()> {
        self.0.check_thread();
        self.1.send(event)?;
        *decision = streaming_host_sdk::outcome::Decision::fulfilled();
        Ok(())
    }
}

struct Capture(Device, u8, Sender<u8>);
impl CaptureProvider for Capture {
    type Frame = Box<u8>;

    fn capture(
        &mut self,
        decision: &mut streaming_host_sdk::outcome::Decision,
    ) -> ProviderResult<Option<Self::Frame>> {
        self.0.check_thread();
        self.1 += 1;
        self.2.send(self.1)?;
        *decision = streaming_host_sdk::outcome::Decision::fulfilled();
        Ok((self.1 != 4).then(|| Box::new(self.1)))
    }
}

struct Video(Device, Receiver<()>, Sender<()>);
impl VideoProvider<Box<u8>> for Video {
    type Output = u8;

    fn encode(
        &mut self,
        frame: Box<u8>,
        decision: &mut streaming_host_sdk::outcome::Decision,
    ) -> ProviderResult<Option<u8>> {
        self.0.check_thread();
        if *frame == 1 {
            self.2.send(())?;
            self.1.recv_timeout(TIMEOUT)?;
        }
        if *frame == 3 {
            return Err(NetworkError::Denied {
                reason: "AUTHORIZATION_DENIED",
                audit_id: 42,
            }
            .into());
        }
        *decision = streaming_host_sdk::outcome::Decision::fulfilled();
        Ok(Some(*frame))
    }
}

#[test]
fn capture_handoff_wakes_the_waiting_media_thread() {
    let (closed, _closures) = mpsc::channel();
    let (captured, _captures) = mpsc::channel();
    let (encoding, busy) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let video_closed = closed.clone();
    let video = VideoLayer::start(move || {
        Ok(Video(
            Device::open("vibe-video", video_closed),
            gate,
            encoding,
        ))
    })
    .unwrap();
    let capture = CaptureLayer::start(
        move || Ok(Capture(Device::open("vibe-capture", closed), 0, captured)),
        &video,
    )
    .unwrap();
    let worker = thread::spawn(move || {
        let pending = capture.request_frame_and_wake(&thread::current()).unwrap();
        let deadline = Instant::now() + TIMEOUT;
        loop {
            thread::park_timeout(deadline.saturating_duration_since(Instant::now()));
            assert!(Instant::now() < deadline, "capture did not wake the waiter");
            if let Some(result) = pending.try_wait() {
                assert_eq!(result.unwrap(), Some(1));
                break;
            }
        }
    });
    busy.recv_timeout(TIMEOUT).unwrap();
    release.send(()).unwrap();
    worker.join().unwrap();
}

#[test]
fn blocked_video_allows_input_and_one_capture_ahead_and_preserves_errors() {
    let (closed, closures) = mpsc::channel();
    let (input, events) = mpsc::channel();
    let (captured, captures) = mpsc::channel();
    let (encoding, busy) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let input_closed = closed.clone();
    let capture_closed = closed.clone();
    let input =
        InputLayer::start(move || Ok(Input(Device::open("vibe-input", input_closed), input)))
            .unwrap();
    let video =
        VideoLayer::start(move || Ok(Video(Device::open("vibe-video", closed), gate, encoding)))
            .unwrap();
    let capture = CaptureLayer::start(
        move || {
            Ok(Capture(
                Device::open("vibe-capture", capture_closed),
                0,
                captured,
            ))
        },
        &video,
    )
    .unwrap();
    let first = capture.request_frame().unwrap();
    busy.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(captures.recv_timeout(TIMEOUT).unwrap(), 1);
    let second = capture.request_frame().unwrap();
    assert_eq!(captures.recv_timeout(TIMEOUT).unwrap(), 2);
    let third = capture.request_frame().unwrap();
    assert!(matches!(
        capture.request_frame(),
        Err(LayerError::Busy("capture"))
    ));

    let key = |pressed| InputEvent::Key { usage: 4, pressed };
    let press = input.submit(key(true)).unwrap();
    let release_key = input.submit(key(false)).unwrap();
    for expected in [key(true), key(false)] {
        assert_eq!(events.recv_timeout(TIMEOUT).unwrap(), expected);
    }
    press.wait().unwrap();
    release_key.wait().unwrap();
    release.send(()).unwrap();
    assert_eq!(first.wait().unwrap(), Some(1));
    assert_eq!(second.wait().unwrap(), Some(2));
    let Err(LayerError::Provider("video", error)) = third.wait() else {
        panic!("expected provider failure")
    };
    assert!(matches!(
        error.downcast_ref(),
        Some(NetworkError::Denied { audit_id: 42, .. })
    ));
    assert_eq!(capture.request_frame().unwrap().wait().unwrap(), None);
    let last = capture.request_frame().unwrap();
    drop(video);
    drop(capture);
    drop(input);
    assert_eq!(last.wait().unwrap(), Some(5));
    assert_eq!(
        closures.try_iter().collect::<BTreeSet<_>>(),
        BTreeSet::from(["vibe-input", "vibe-capture", "vibe-video"])
    );
}

#[test]
fn failed_capture_start_leaves_encoder_available_for_another_source() {
    let (closed, closures) = mpsc::channel();
    let video = VideoLayer::start(move || {
        Ok(Video(
            Device::open("vibe-video", closed),
            mpsc::channel().1,
            mpsc::channel().0,
        ))
    })
    .unwrap();
    let result = CaptureLayer::start(
        || -> ProviderResult<Capture> { Err("source unavailable".into()) },
        &video,
    );
    assert!(matches!(result, Err(LayerError::Provider("capture", _))));
    assert_eq!(video.encode(Box::new(2)).unwrap().wait().unwrap(), Some(2));
    drop(video);
    assert_eq!(closures.try_recv().unwrap(), "vibe-video");
}

#[test]
fn a_full_input_queue_can_retry_a_release_in_order() {
    struct PausedInput {
        events: Sender<InputEvent>,
        resume: Option<Receiver<()>>,
    }
    impl InputProvider for PausedInput {
        fn apply(
            &mut self,
            event: InputEvent,
            decision: &mut streaming_host_sdk::outcome::Decision,
        ) -> ProviderResult<()> {
            self.events.send(event)?;
            if let Some(resume) = self.resume.take() {
                resume.recv_timeout(TIMEOUT)?;
            }
            *decision = streaming_host_sdk::outcome::Decision::fulfilled();
            Ok(())
        }
    }
    let (events, received) = mpsc::channel();
    let (start, resume) = mpsc::channel();
    let input = InputLayer::start(move || {
        Ok(PausedInput {
            events,
            resume: Some(resume),
        })
    })
    .unwrap();
    let down = InputEvent::Key {
        usage: 4,
        pressed: true,
    };
    let up = InputEvent::Key {
        usage: 4,
        pressed: false,
    };
    let first = input.submit(down).unwrap();
    assert_eq!(received.recv_timeout(TIMEOUT).unwrap(), down);
    let mut accepted = Vec::new();
    for dx in 1..=128 {
        let movement = InputEvent::PointerMove { dx, dy: 0 };
        match input.submit(movement) {
            Ok(receipt) => accepted.push((movement, receipt)),
            Err(LayerError::Busy("input")) => break,
            _ => panic!("input worker failed"),
        }
    }
    assert!(matches!(input.submit(up), Err(LayerError::Busy("input"))));
    start.send(()).unwrap();
    first.wait().unwrap();
    for (expected, receipt) in accepted {
        receipt.wait().unwrap();
        assert_eq!(received.recv_timeout(TIMEOUT).unwrap(), expected);
    }
    input.submit(up).unwrap().wait().unwrap();
    assert_eq!(received.recv_timeout(TIMEOUT).unwrap(), up);
    assert!(received.try_recv().is_err());
}

#[test]
fn capture_hooks_wrap_or_replace_a_call_before_the_encoder_receives_the_owned_frame() {
    use streaming_host_sdk::stream::{CaptureHooks, VideoHooks};

    struct Source(u8, Sender<u8>);
    impl CaptureProvider for Source {
        type Frame = Box<u8>;
        fn capture(
            &mut self,
            decision: &mut streaming_host_sdk::outcome::Decision,
        ) -> ProviderResult<Option<Self::Frame>> {
            let result: ProviderResult<_> = {
                assert_eq!(thread::current().name(), Some("vibe-capture"));
                self.0 += 1;
                match self.0 {
                    1 => Ok(Some(Box::new(3))),
                    2 => Ok(None),
                    _ => Err(NetworkError::Denied {
                        reason: "AUTHORIZATION_DENIED",
                        audit_id: 73,
                    }
                    .into()),
                }
            };
            if result.is_ok() {
                *decision = streaming_host_sdk::outcome::Decision::fulfilled();
            }
            result
        }
        fn cleanup(&mut self) -> streaming_host_sdk::lifecycle::CleanupResult {
            self.1.send(self.0).unwrap();
            Ok(())
        }
    }
    struct Encoder;
    impl VideoProvider<Box<u8>> for Encoder {
        type Output = u8;
        fn encode(
            &mut self,
            frame: Box<u8>,
            decision: &mut streaming_host_sdk::outcome::Decision,
        ) -> ProviderResult<Option<u8>> {
            *decision = streaming_host_sdk::outcome::Decision::fulfilled();
            Ok(Some(*frame))
        }
    }

    let video = VideoLayer::start(|| {
        let mut hooks = VideoHooks::<Box<u8>, u8>::default();
        hooks.push(|mut frame, next, _decision| {
            assert_eq!(thread::current().name(), Some("vibe-video"));
            *frame += 1;
            Ok(next.call(frame)?.map(|v| v * 2))
        });
        Ok(hooks.wrap(Encoder))
    })
    .unwrap();
    let (closed, observed) = mpsc::channel();
    let capture = CaptureLayer::start(
        move || {
            let mut hooks = CaptureHooks::<Box<u8>>::default();
            hooks.push(|(), next, _decision| {
                assert_eq!(thread::current().name(), Some("vibe-capture"));
                let mut frame = next.call(())?;
                if let Some(frame) = &mut frame {
                    **frame *= 3;
                }
                Ok(frame)
            });
            let mut first = true;
            hooks.push(move |(), next, _decision| {
                if std::mem::take(&mut first) {
                    *_decision = streaming_host_sdk::outcome::Decision::fulfilled();
                    return Ok(Some(Box::new(5)));
                }
                let mut frame = next.call(())?;
                if let Some(frame) = &mut frame {
                    **frame += 4;
                }
                Ok(frame)
            });
            Ok(hooks.wrap(Source(0, closed)))
        },
        &video,
    )
    .unwrap();

    let grab = || capture.request_frame().unwrap().wait();
    assert_eq!(grab().unwrap(), Some(32)); // replacement frame, outer capture and encode hooks
    assert_eq!(grab().unwrap(), Some(44)); // source -> inner -> outer -> encoder
    assert_eq!(grab().unwrap(), None);
    let Err(LayerError::Provider("capture", cause)) = grab() else {
        panic!("expected the capture denial");
    };
    assert!(matches!(
        cause.downcast_ref(),
        Some(NetworkError::Denied { audit_id: 73, .. })
    ));
    drop(capture);
    assert_eq!(observed.recv_timeout(TIMEOUT).unwrap(), 3);
}

#[test]
fn input_hook_can_transform_or_consume_an_event() {
    use streaming_host_sdk::stream::InputHooks;
    let (closed, _closed) = mpsc::channel();
    let (tx, events) = mpsc::channel();
    let input = InputLayer::start(move || {
        let mut hooks = InputHooks::default();
        hooks.push(|event, next, _decision| match event {
            InputEvent::Key { usage: 4, pressed } => {
                next.call(InputEvent::Key { usage: 5, pressed })
            }
            InputEvent::Scroll { .. } => {
                *_decision = streaming_host_sdk::outcome::Decision::fulfilled();
                Ok(())
            }
            _ => next.call(event),
        });
        Ok(hooks.wrap(Input(Device::open("vibe-input", closed), tx)))
    })
    .unwrap();
    for pressed in [true, false] {
        input
            .submit(InputEvent::Key { usage: 4, pressed })
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(
            events.recv_timeout(TIMEOUT).unwrap(),
            InputEvent::Key { usage: 5, pressed }
        );
    }
    input
        .submit(InputEvent::Scroll {
            horizontal: 1,
            vertical: 0,
        })
        .unwrap()
        .wait()
        .unwrap();
    assert!(events.try_recv().is_err());
}
