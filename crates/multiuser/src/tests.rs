use super::*;
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    sync::{atomic::AtomicU64, mpsc},
    time::Duration,
};
use vibeshine::{
    MemoryAuditRecorder, NetworkHost, PluginNetworkGrants, StderrEmergencyLog,
    stream_layers::{InputLayer, LayerError},
};
use vibeshine_sdk::{
    encoder::{BitDepth, Chroma, Codec},
    lifecycle::contract::{self, Fixture},
    logging::Diagnostic,
    network::Purpose,
    outcome::contract::{Effect, Scenario, verify},
    stream::{InputProvider, ProviderResult},
};

// Deliberately use identical Moonlight IDs and controller slots on both hosts.
const STREAM: StreamInfo = StreamInfo {
    session_id: 22,
    generation: 23,
    resuming: false,
    app_id: 1,
    width: 1920,
    height: 1080,
    fps: 60,
    bitrate_bps: 10_000_000,
    codec: Codec::H264,
    bit_depth: BitDepth::Eight,
    chroma: Chroma::Yuv420,
    hdr_requested: false,
    audio: true,
    audio_duration_ms: 5,
    controller: true,
    haptics_pcm: false,
};
const POINTER: InputEvent = InputEvent::PointerMove { dx: 1, dy: 2 };
const TIMEOUT: Duration = Duration::from_secs(2);

#[test]
fn only_explicit_sdl_mode_filters_game_controller_backends() {
    assert!(Mode::Exclusive.game_environment().is_empty());
    let settings: BTreeMap<_, _> = Mode::Sdl.game_environment().iter().copied().collect();
    assert_eq!(settings["SDL_JOYSTICK_HIDAPI"], "1");
    assert_eq!(settings["SDL_JOYSTICK_HIDAPI_PS5"], "1");
    assert_eq!(
        settings["SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT"],
        "0x054c/0x0ce6"
    );
    for key in [
        "SDL_JOYSTICK_RAWINPUT",
        "SDL_JOYSTICK_GAMEINPUT",
        "SDL_JOYSTICK_WGI",
        "SDL_XINPUT_ENABLED",
    ] {
        assert_eq!(settings[key], "0");
    }
}

fn state(buttons: u32, active_mask: u16) -> InputEvent {
    InputEvent::GamepadState {
        pad: 0,
        active_mask,
        buttons,
        left_trigger: 0,
        right_trigger: 0,
        left_x: 0,
        left_y: 0,
        right_x: 0,
        right_y: 0,
    }
}

struct Desktop(Option<Fixture>);
impl InputProvider for Desktop {
    fn apply(&mut self, event: InputEvent, decision: &mut Decision) -> ProviderResult<()> {
        assert_eq!(event, POINTER, "a controller reached the shared provider");
        if let Some(f) = &self.0 {
            f.operate()?;
        }
        decision.fulfill(Ok(()))
    }
    fn cleanup(&mut self) -> vibeshine_sdk::lifecycle::CleanupResult {
        self.0.as_ref().map_or(Ok(()), Fixture::cleanup)
    }
    fn poll_feedback(&mut self, _: &mut Decision) -> ProviderResult<Vec<GamepadFeedback>> {
        panic!("shared controller feedback must not reach this stream")
    }
}

fn wrap<T: InputProvider>(
    plugin: Multiuser,
    ctx: &ProviderContext,
    device: T,
) -> impl InputProvider + use<T> {
    let mut input = InputHooks::default();
    let mut feedback = FeedbackHooks::default();
    plugin.input(&STREAM, ctx, &mut input, &mut feedback);
    feedback.wrap(input.wrap(device))
}

#[derive(Default, Clone)]
struct Nodes(Arc<Mutex<Option<(u32, u32)>>>);
impl usbip::Import for Nodes {
    fn ownership(&mut self) -> Result<Option<(u32, u32)>, Fault> {
        Ok(*self.0.lock().unwrap())
    }
}

struct Peer {
    stream: TcpStream,
    bus: String,
    nodes: Nodes,
}

fn host(session: u32) -> (InputLayer, mpsc::Receiver<Peer>) {
    let bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let host = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let mut grants = PluginNetworkGrants::default();
    grants.allow_tcp_listen(bind, [bind.ip()]);
    let network = host.plugin_network(MODULE_ID, grants);
    let (tx, rx) = mpsc::channel();
    let nonce = AtomicU64::new(u64::from(session) << 32);
    let plugin = Multiuser(
        Mode::Exclusive,
        Arc::new(move |link, cancel| {
            let id = usbip::Identity::new(session, nonce.fetch_add(4096, Ordering::Relaxed))?;
            let listener = network
                .listen_persistent_tcp(bind, &Purpose::new("Test USB/IP").unwrap())
                .unwrap();
            let stream = TcpStream::connect(listener.local_addr()).unwrap();
            stream.set_read_timeout(Some(TIMEOUT)).unwrap();
            stream.set_write_timeout(Some(TIMEOUT)).unwrap();
            stream.set_nodelay(true).unwrap();
            let (_, mut server) = listener.accept().unwrap();
            drop(listener);
            let mut nodes = Nodes::default();
            tx.send(Peer {
                stream,
                bus: id.bus.clone(),
                nodes: nodes.clone(),
            })
            .unwrap();
            usbip::serve(&mut *server, &id, link, cancel, &mut nodes)
        }),
    );
    let layer = InputLayer::start_with_context(Logger::stderr(MODULE_ID), move |ctx| {
        Ok(wrap(plugin, &ctx, Desktop(None)))
    })
    .unwrap();
    (layer, rx)
}

impl Peer {
    fn hello(&self) -> [u8; 40] {
        let mut header = [0; 40];
        header[..4].copy_from_slice(&[1, 17, 0x80, 3]);
        header[8..8 + self.bus.len()].copy_from_slice(self.bus.as_bytes());
        header
    }
    fn attach(rx: &mpsc::Receiver<Self>) -> Self {
        let mut peer = rx.recv_timeout(TIMEOUT).unwrap();
        peer.stream.write_all(&peer.hello()).unwrap();
        let mut reply = [0; 320];
        peer.stream.read_exact(&mut reply).unwrap();
        assert_eq!(&reply[..8], &[1, 17, 0, 3, 0, 0, 0, 0]);
        assert_eq!(&reply[264..296], &peer.hello()[8..]);
        assert_eq!(&reply[308..312], &[5, 76, 12, 230]);
        peer
    }
    fn submit(&mut self, ep: u32, size: u32, setup: [u8; 8], data: &[u8]) {
        let mut header = [0; 48];
        header[3] = 1;
        header[7] = 25;
        header[8..12].copy_from_slice(&0x10001u32.to_be_bytes());
        header[15] = u8::from(data.is_empty());
        header[16..20].copy_from_slice(&ep.to_be_bytes());
        header[24..28].copy_from_slice(&size.to_be_bytes());
        header[32..36].fill(255);
        header[40..].copy_from_slice(&setup);
        self.stream.write_all(&header).unwrap();
        self.stream.write_all(data).unwrap();
    }
    fn reply<const N: usize>(&mut self, length: usize) -> [u8; N] {
        let mut header = [0; 48];
        self.stream.read_exact(&mut header).unwrap();
        assert_eq!(&header[..8], &[0, 0, 0, 3, 0, 0, 0, 25]);
        assert_eq!(&header[20..24], &[0; 4]);
        assert_eq!(&header[24..28], &(length as u32).to_be_bytes());
        let mut bytes = [0; N];
        self.stream.read_exact(&mut bytes).unwrap();
        bytes
    }
    fn input(&mut self) -> [u8; 64] {
        self.submit(4, 64, [0; 8], &[]);
        self.reply(64)
    }
    fn rumble(&mut self, low: u8) {
        let mut data = [0; 48];
        data[..5].copy_from_slice(&[2, 1, 0, 0, low]);
        self.submit(3, 48, [0; 8], &data);
        self.reply::<0>(48);
    }
    fn closed(&mut self) {
        match self.stream.read(&mut [0]) {
            Ok(0) => {}
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
            other => panic!("USB device still responded {other:?}"),
        }
    }
}

#[test]
fn two_windows_sessions_share_slot_zero_without_sharing_reports_or_rumble() {
    let (a, ar) = host(7);
    let (b, br) = host(8);
    a.submit(state(0x1000, 1)).unwrap().wait().unwrap();
    b.submit(state(0x2000, 1)).unwrap().wait().unwrap();
    let mut x = Peer::attach(&ar);
    let mut y = Peer::attach(&br);
    assert_ne!(x.bus, y.bus);
    x.submit(0, 41, [0x80, 6, 0, 2, 0, 0, 41, 0], &[]);
    let config = x.reply::<41>(41);
    assert_eq!(
        (config[4], config[14], config[29], config[36]),
        (1, 3, 0x84, 3)
    );
    assert_eq!(&x.input(), Report::default().bytes());
    x.rumble(12);
    *x.nodes.0.lock().unwrap() = Some((7, 7));
    *y.nodes.0.lock().unwrap() = Some((8, 8));
    x.submit(4, 64, [0; 8], &[]);
    y.submit(4, 64, [0; 8], &[]);
    assert_eq!(x.reply::<64>(64)[8], 0x28);
    assert_eq!(y.reply::<64>(64)[8], 0x48);
    assert!(a.poll_feedback().unwrap().wait().unwrap().is_empty());
    y.rumble(42);
    assert!(a.poll_feedback().unwrap().wait().unwrap().is_empty());
    assert_eq!(
        b.poll_feedback().unwrap().wait().unwrap(),
        [GamepadFeedback {
            pad: 0,
            effect: GamepadEffect::Rumble {
                low: 42 * 257,
                high: 0
            }
        }]
    );
    x.rumble(98);
    a.submit(state(0, 0)).unwrap().wait().unwrap();
    x.closed();
    a.submit(state(0x4000, 1)).unwrap().wait().unwrap();
    let mut z = Peer::attach(&ar);
    assert_ne!(z.bus, x.bus);
    *z.nodes.0.lock().unwrap() = Some((7, 7));
    assert_eq!(z.input()[8], 0x18);
    assert!(a.poll_feedback().unwrap().wait().unwrap().is_empty());
    *z.nodes.0.lock().unwrap() = Some((7, 8));
    z.submit(4, 64, [0; 8], &[]);
    z.closed();
    a.submit(POINTER).unwrap().wait().unwrap();
    drop(a);
    assert_eq!(y.input()[8], 0x48);
    drop(b);
    y.closed();
}

#[test]
fn wrong_import_oversized_transfer_and_lost_assignment_close_only_their_connection() {
    for case in 0..4 {
        let (a, rx) = host(7);
        a.submit(state(0x2000, 1)).unwrap().wait().unwrap();
        if case == 0 {
            let mut peer = rx.recv_timeout(TIMEOUT).unwrap();
            let mut hello = peer.hello();
            hello[8] = b'2';
            peer.stream.write_all(&hello).unwrap();
            peer.closed();
            continue;
        }
        let mut peer = Peer::attach(&rx);
        match case {
            1 => peer.submit(4, 4097, [0; 8], &[]),
            2 => {
                *peer.nodes.0.lock().unwrap() = Some((8, 7));
                peer.submit(4, 64, [0; 8], &[]);
            }
            _ => {
                *peer.nodes.0.lock().unwrap() = Some((7, 7));
                assert_eq!(peer.input()[8], 0x48);
                *peer.nodes.0.lock().unwrap() = None;
                peer.submit(0, 64, [0xa1, 1, 1, 1, 0, 0, 64, 0], &[]);
            }
        }
        peer.closed();
        a.submit(POINTER).unwrap().wait().unwrap();
    }
}

#[test]
fn driver_identity_includes_location_serial_and_unique_port() {
    assert!(usbip::Identity::new(0, 1).is_err());
    assert!(usbip::Identity::new(u32::MAX, 1).is_err());
    let id = usbip::Identity::new(7, 123456).unwrap();
    assert_eq!(
        (vhci::ATTACH, vhci::QUERY, vhci::STOP),
        (0x806, 0x802, 0x805)
    );
    assert_eq!(vhci::INVENTORY, 4 + 255 * 1132);
    let request = vhci::request(&id, 30001, true);
    assert_eq!(request.len(), 1124);
    assert_eq!(request[1120], 1);
    let stop = vhci::request(&id, 30001, false);
    assert_eq!(stop.len(), 1108);
    assert_eq!(&stop[4..1104], &request[4..1104]);
    let mut reply = vec![0; vhci::QUERY_SIZE as usize];
    reply[4..1104].copy_from_slice(&request[4..1104]);
    reply[4] = 4;
    reply[1112..1116].copy_from_slice(&[0x4c, 5, 0xe6, 12]);
    reply[1116..1132].copy_from_slice(&request[1104..1120]);
    assert!(vhci::owns(&reply, 4, &id, 30001));
    assert!(!vhci::owns(&reply, 4, &id, 30002));
    assert!(!vhci::owns(&reply, 5, &id, 30001));
    assert!(!vhci::owns(&reply[..1104], 4, &id, 30001));
    reply[1116] = 0;
    assert!(!vhci::owns(&reply, 4, &id, 30001));
    reply[1116] = b'M';
    reply.extend_from_within(4..);
    assert!(!vhci::owns(&reply, 4, &id, 30001));
}

fn no_pad() -> Multiuser {
    Multiuser(
        Mode::Exclusive,
        Arc::new(|_, _| panic!("unexpected controller")),
    )
}

#[test]
fn lifecycle_through_input_and_feedback_hooks() {
    contract::verify(Duration::from_millis(500), |fixture| {
        (|| -> Result<(), LayerError> {
            let layer = InputLayer::start_with_context(fixture.logger(), move |ctx| {
                fixture.prepare_with_cleanup_hook(&ctx)?;
                fixture.start()?;
                Ok(wrap(no_pad(), &ctx, Desktop(Some(fixture))))
            })?;
            layer.submit(POINTER)?.wait()
        })()
        .map_err(|e| e.to_string())
    });
}

#[test]
fn desktop_outcomes_and_recovery_through_controller_replacement() {
    use Scenario::*;
    let violation = Arc::new(AtomicBool::new(false));
    let sink = violation.clone();
    let logger = Logger::with_diagnostics(move |event| {
        if let Diagnostic::Warning(w) = event
            && w.operation == "input.apply"
            && w.warning == "Plugin operation outcome violated its contract"
        {
            sink.store(true, Ordering::Release);
        }
        Ok(())
    });
    struct Provider(Arc<Mutex<(Scenario, Effect)>>, Logger);
    impl InputProvider for Provider {
        fn apply(&mut self, _: InputEvent, decision: &mut Decision) -> ProviderResult<()> {
            let mut status = self.0.lock().unwrap();
            let case = status.0;
            status.1 = match case {
                Idle => Effect::Idle,
                ExplainedFallback | UnexplainedFallback => Effect::Fallback,
                _ => Effect::Delivered,
            };
            match case {
                Unanswered => {}
                Fulfilled | Idle | Recovery => *decision = Decision::fulfilled(),
                _ => {
                    let action = if matches!(case, Failed | ContradictoryDisposition) {
                        FailureAction::FailOperation
                    } else {
                        FailureAction::UseFallback
                    };
                    let reason = if case == UnexplainedFallback {
                        ""
                    } else {
                        "Desktop unavailable"
                    };
                    *decision = Decision::explained(
                        &self.1,
                        Warning::new(
                            "Desktop input failed",
                            reason,
                            "The primary device missed this event",
                        )
                        .for_operation("desktop.apply", action),
                    );
                    if case == Failed {
                        return Err(std::io::Error::other("offline").into());
                    }
                }
            }
            Ok(())
        }
    }
    let state = Arc::new(Mutex::new((Idle, Effect::Idle)));
    let provider = Provider(state.clone(), logger.clone());
    let layer =
        InputLayer::start_with_context(logger, move |ctx| Ok(wrap(no_pad(), &ctx, provider)))
            .unwrap();
    verify(|case| {
        state.lock().unwrap().0 = case;
        violation.store(false, Ordering::Release);
        let result = layer.submit(POINTER).unwrap().wait();
        let observed = if result.is_ok() {
            state.lock().unwrap().1
        } else {
            Effect::Failed
        };
        (observed, violation.load(Ordering::Acquire))
    });
}

#[test]
fn idle_assignment_loss_and_unplug_are_local_to_one_slot() {
    let (layer, rx) = host(17);
    layer.submit(state(0x1000, 1)).unwrap().wait().unwrap();
    let mut zero = Peer::attach(&rx);
    *zero.nodes.0.lock().unwrap() = Some((17, 17));
    assert_eq!(zero.input()[8], 0x28);
    layer
        .submit(InputEvent::GamepadButton {
            pad: 1,
            usage: 2,
            pressed: true,
        })
        .unwrap()
        .wait()
        .unwrap();
    let mut one = Peer::attach(&rx);
    *one.nodes.0.lock().unwrap() = Some((17, 17));
    assert_eq!(one.input()[8], 0x48);
    // Lose ownership with no USB transfers pending on this controller.
    *zero.nodes.0.lock().unwrap() = None;
    zero.closed();
    layer.submit(state(0, 1)).unwrap().wait().unwrap();
    layer.submit(state(0, 0)).unwrap().wait().unwrap();
    assert_eq!(one.input()[8], 0x48);
    one.rumble(23);
    assert_eq!(
        layer.poll_feedback().unwrap().wait().unwrap(),
        [GamepadFeedback {
            pad: 1,
            effect: GamepadEffect::Rumble {
                low: 23 * 257,
                high: 0
            }
        }]
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn control_reports_and_independent_trigger_updates_use_the_same_device() {
    let (layer, rx) = host(9);
    layer.submit(state(0x1000, 1)).unwrap().wait().unwrap();
    let mut peer = Peer::attach(&rx);
    let get_input = [0xa1, 1, 1, 1, 0, 0, 64, 0];
    peer.submit(0, 64, get_input, &[]);
    assert_eq!(&peer.reply::<64>(64), Report::default().bytes());
    *peer.nodes.0.lock().unwrap() = Some((9, 9));
    peer.submit(0, 64, get_input, &[]);
    assert_eq!(peer.reply::<64>(64)[8], 0x28);
    let mut left = [0; 47];
    left[0] = 8;
    left[21..32].fill(42);
    peer.submit(0, 47, [0x21, 9, 2, 2, 0, 0, 47, 0], &left);
    peer.reply::<0>(47);
    let mut right = [0; 48];
    right[..2].copy_from_slice(&[2, 4]);
    right[11..22].fill(15);
    peer.submit(3, 48, [0; 8], &right);
    peer.reply::<0>(48);
    assert_eq!(
        layer.poll_feedback().unwrap().wait().unwrap(),
        [GamepadFeedback {
            pad: 0,
            effect: GamepadEffect::AdaptiveTriggers {
                left: Some([42; 11]),
                right: Some([15; 11])
            }
        }]
    );
}

#[cfg(windows)]
mod live;

mod vhf;

mod private_pad;
