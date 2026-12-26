//! The same negotiated number has two different wire shapes. Check actual
//! encrypted packets and the host's separate, existing clock implementation.
use super::*;
use crate::{
    client::stream::Session,
    moonlight::{
        client_plan,
        enet::{self, Command, CommandBody, Datagram, FLAG_UNSEQUENCED, Header, Limits},
        negotiation::{Mode, Negotiator, TEST_SDP},
        settings::StreamSettings,
        tests::sessions_fixture,
    },
    tests::{client_protocol::install_workshop, moonlight_pairing_fixture},
};
use serde_json::json;
use vibeshine_sdk::{
    client as api,
    lifecycle::ProviderScope,
    outcome::Decision,
    rtsp::RtspRequest,
    stream::{GamepadEffect, InputEvent, InputProvider, ProviderResult},
};

struct Pad;
impl InputProvider for Pad {
    fn apply(&mut self, _: InputEvent, d: &mut Decision) -> ProviderResult<()> {
        d.fulfill(Ok(()))
    }
    fn poll_feedback(&mut self, d: &mut Decision) -> ProviderResult<Vec<GamepadFeedback>> {
        d.fulfill(Ok(vec![GamepadFeedback {
            pad: 0,
            effect: GamepadEffect::Rumble {
                low: 1000,
                high: 2000,
            },
        }]))
    }
}

fn control_sender<'a>(
    host: &'a UdpSocket,
    peer: &'a UdpSocket,
) -> impl FnMut(&mut ControlSealer, u16, &[u8]) + 'a {
    let mut group = 0;
    move |sealer, kind, body: &[u8]| {
        group += 1;
        let data = sealer.seal(kind, body).unwrap();
        let datagram = Datagram {
            header: Header {
                peer_id: 0,
                session_id: 0,
                sent_time: None,
            },
            commands: vec![Command {
                channel_id: 0,
                reliable_sequence: 0,
                flags: FLAG_UNSEQUENCED,
                body: CommandBody::SendUnsequenced { group, data },
            }],
        };
        peer.send_to(
            &enet::encode(&datagram, &Limits::default()).unwrap(),
            host.local_addr().unwrap(),
        )
        .unwrap();
    }
}

fn negotiate(session: &Session, extra: &str, logger: &Logger) -> Config {
    handshake(session, extra, logger, |text| {
        assert_eq!(text.matches("a=x-workshop.timing:1\r\n").count(), 1)
    })
}

fn handshake(session: &Session, extra: &str, logger: &Logger, check: impl FnOnce(&str)) -> Config {
    let mut n = Negotiator::new(Mode::parse("1280x720x60").unwrap(), [1, 2, 3], [0; 24]);
    n.channels = session.channels.clone();
    let mut send = |method: &str, target: &str, body: Vec<u8>| {
        n.advance(
            &RtspRequest {
                method: method.into(),
                target: target.into(),
                cseq: 1,
                headers: vec![vibeshine_sdk::rtsp::Header::new("Session", "00000000").unwrap()],
                body,
            },
            logger,
        )
        .unwrap()
    };
    send("OPTIONS", "*", vec![]);
    let describe = send("DESCRIBE", "/", vec![]);
    let text = std::str::from_utf8(describe.response.body()).unwrap();
    check(text);
    assert_eq!(
        text.matches("a=x-ss-general.encryptionRequested:1\r\n")
            .count(),
        1
    );
    for target in [
        "streamid=audio/0/0",
        "streamid=video/0/0",
        "streamid=control/13/0",
    ] {
        send("SETUP", target, vec![]);
    }
    send(
        "ANNOUNCE",
        "streamid=control/13/0",
        format!("{TEST_SDP}a=x-ml-video.captureTiming:1\r\n{extra}").into_bytes(),
    );
    send("PLAY", "/", vec![]).play.unwrap()
}

#[test]
fn negotiated_control_preserves_clock_and_delivers_scoped_encrypted_reply() {
    let (_db, pairing) = moonlight_pairing_fixture();
    let pairing = Arc::new(install_workshop(Arc::into_inner(pairing).unwrap()));
    let cert = b"client-control-fixture";
    pairing.host.trust(cert, None).unwrap();
    let id = pairing
        .client(Some(cert), api::Signal::Ordinary)
        .unwrap()
        .id;
    let console = pairing.protocol.console();
    let owner = console["applications"][0]["id"].as_str().unwrap();
    let key = format!("client-settings/{id}");
    let permissions = |allowed: bool, protection: bool| {
        pairing
            .host
            .records
            .put(
                &key,
                json!({
                    format!("plugins.{owner}.feedback"): allowed,
                    format!("plugins.{owner}.adjust"): allowed,
                    format!("plugins.{owner}.metrics"): allowed,
                    format!("plugins.{owner}.protection"): protection,
                    format!("plugins.{owner}.layout"): allowed,
                })
                .to_string()
                .as_bytes(),
            )
            .unwrap()
    };
    let update = |allowed| permissions(allowed, false);
    update(true);
    let (sessions, _) = sessions_fixture();
    let logger = Logger::stderr("dialect-test");
    let create = || {
        let client = pairing
            .request_client(Some(cert), "/launch", |k| (k == "workshop").then_some("1"))
            .unwrap();
        let mut session = Session::new(client, Arc::new(AtomicBool::new(false)));
        let p = &session.client.profile;
        let app = [
            (format!("plugins.{owner}.quiet_pad"), true.into()),
            ("plugins.other.quiet_pad".into(), false.into()),
        ]
        .into();
        let facts = api::Launch {
            app: p.desktop(),
            tile: None,
            preferences: Default::default(),
            device: p.policy.preferences(),
            attributes: p.provider.as_ref().unwrap().application_values(Some(&app)),
            requested: Mode::parse("1280x720x60").unwrap().into(),
            virtual_display: None,
            hdr: false,
            local_audio: false,
            active: p.active,
            fields: session.client.fields.clone(),
            context: p.context.clone(),
        };
        assert_eq!(facts.attributes.len(), 1);
        let plan = client_plan::propose(p, &facts, &logger);
        assert!(plan.observe_stream);
        sessions.configure_session(
            &mut session,
            None,
            &Default::default(),
            &facts,
            plan,
            (false, false),
        );
        Arc::new(session)
    };

    for omitted in [
        "",
        "a=x-workshop.report:0\r\n",
        "a=x-workshop.report:1\r\na=x-workshop.report:1\r\n",
    ] {
        let session = create();
        assert!(negotiate(&session, omitted, &logger).capture_timing);
        assert!(session.negotiated(0x5510, 12).is_none());
        assert!(session.negotiated(0x0201, 70).is_none());
        assert!(session.negotiated(0x0108, 4).is_none());
    }
    let session = create();
    assert!(session.negotiated(0x5510, 12).is_none());
    let config = negotiate(
        &session,
        "a=x-workshop.report:1\r\na=x-workshop.budgetKbps:12345\r\na=x-workshop.swatches:1\r\n",
        &logger,
    );
    assert!(session.negotiated(0x5510, 12).is_some());
    assert!(session.negotiated(0x5510, 8).is_none());
    let settings = StreamSettings {
        audio: false,
        controller: true,
        sink: None,
        local_audio: false,
        #[cfg(target_os = "macos")]
        macos_output: None,
    };
    let scoped = pairing
        .extensions
        .for_connection(&pairing, Some(&session), true);
    let (mut hooks, _watch) = scoped.begin(
        config,
        &settings,
        1,
        None,
        Instant::now() + Duration::from_secs(2),
    );
    let scope = ProviderScope::new(logger.clone());
    let (_, feedback) = hooks.input(
        &scope.context(),
        #[cfg(windows)]
        None,
    );
    let mut pad = feedback.wrap(Pad);
    assert_eq!(
        pad.poll_feedback(&mut Decision::default()).unwrap()[0].effect,
        GamepadEffect::Rumble {
            low: 250,
            high: 500
        }
    );
    hooks.client = Some(session.clone());
    let ctx = Context {
        pairing: &pairing,
        host: &sessions.host,
        hooks,
        logger: &logger,
        cancelled: &session.cancelled,
        stopping: &sessions.stopping,
    };
    let (mut control, host, peer) = connected_control();
    host.set_nonblocking(true).unwrap();
    peer.set_nonblocking(true).unwrap();
    control.capture_timing = config.capture_timing;
    session.connected.store(true, Ordering::Release);
    let route = ControlRoute {
        socket: &host,
        ip: host.local_addr().unwrap().ip(),
        started: Instant::now() - Duration::from_millis(10),
    };
    let key = [42; 16];
    let mut opener = ControlOpener::new(&key, Direction::HostToClient).unwrap();
    let mut sealer = ControlSealer::new(&key, Direction::ClientToHost).unwrap();
    let mut push = control_sender(&host, &peer);
    let mut send = |kind, body: &[u8]| push(&mut sealer, kind, body);
    let mut receive = || {
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            assert!(
                control
                    .tick(Some(&ctx), route, 0, &settings, false)
                    .unwrap()
                    .exit
                    .is_none()
            );
            let mut buf = [0; 2048];
            if let Ok((n, _)) = peer.recv_from(&mut buf) {
                for cmd in enet::decode(&buf[..n], &Limits::default())
                    .unwrap()
                    .commands
                {
                    match cmd.body {
                        CommandBody::SendUnsequenced { data, .. } => {
                            assert_eq!(cmd.channel_id, 0);
                            return opener.open(&data).unwrap();
                        }
                        CommandBody::SendUnreliable { data, .. } => {
                            assert_eq!(cmd.channel_id, 7);
                            let message = opener.open(&data).unwrap();
                            assert_eq!(message.kind, 0x3004);
                            return message;
                        }
                        _ => {}
                    }
                }
            }
            assert!(Instant::now() < until, "No encrypted reply");
            thread::sleep(Duration::from_millis(2));
        }
    };
    send(0x5510, &[5; 8]);
    let clock = receive();
    assert_eq!((clock.kind, clock.payload.len()), (0x5511, 24));
    send(0x5510, &[7; 12]);
    let custom = receive();
    assert_eq!(custom.kind, 0x5542);
    assert_eq!(custom.payload, [7; 4]);
    for n in [0, 31, 33, 69, 71] {
        assert!(session.negotiated(0x0201, n).is_none());
    }
    send(0x0201, &[1; 69]);
    assert!(session.negotiated(0x0108, 5).is_none());
    send(0x0108, &[1; 5]);
    for (kind, n) in [(0x0201, 32), (0x0201, 70), (0x0108, 4), (0x0108, 6)] {
        send(kind, &vec![n as u8; n]);
        let echo = receive();
        assert_eq!(echo.kind, 0x5542);
        assert_eq!(echo.payload, [n as u8; 4]);
    }
    // Check a fresh action after revocation and prove the same stream still
    // handles both ordinary traffic and a subsequent newly authorized request.
    update(false);
    send(0x5510, &[6; 8]);
    assert_eq!(receive().kind, 0x5511);
    // Check the refusal synchronously through the same dispatch adapter.
    let context = crate::client::hooks::RequestContext::new();
    use crate::client::routes::Queued;
    let request = || crate::client::routes::Request {
        queued: Some(Queued::Control {
            epoch: session.channels.epoch(),
            received_ns: None,
        }),
        metadata: Default::default(),
        context: &context,
        cert,
        source: session.negotiated(0x5510, 12).unwrap().clone(),
        fields: Default::default(),
        body: &[8; 12],
        session: Some(session.as_ref()),
    };
    assert!(pairing.action(request()).is_err());
    let observation = |epoch| crate::client::routes::Request {
        source: api::Source::FrameSent,
        queued: Some(Queued::Frame {
            epoch,
            frame: api::FrameSent {
                index: 99,
                rtp_timestamp: 42,
                first_sequence: 2,
                last_sequence: 3,
            },
        }),
        body: &[],
        ..request()
    };
    let old_epoch = session.channels.epoch();
    assert!(pairing.action(observation(old_epoch)).is_err());
    let queued = request();
    update(true);
    session.update(session.grants());
    assert!(matches!(
        pairing.action(queued),
        Err(crate::client::routes::ActionError::Disabled)
    ));
    assert!(matches!(
        pairing.action(observation(old_epoch)),
        Err(crate::client::routes::ActionError::Disabled)
    ));
    send(0x5510, &[9; 12]);
    assert_eq!(receive().payload, [9; 4]);
    session.tuning.initialize(config.bitrate_bps, Some(20));
    let patch = |path: &str, body: &[u8]| {
        pairing.action(crate::client::routes::Request {
            queued: None,
            metadata: Default::default(),
            context: &context,
            cert,
            source: api::Source::Patch(format!("/workshop/v1/live/{path}")),
            fields: Default::default(),
            body,
            session: Some(session.as_ref()),
        })
    };
    assert!(patch("bitrate", b"999999999").is_err());
    assert!(patch("fec", b"99").is_err());
    update(false);
    assert!(patch("fec", b"30").is_err());
    update(true);
    let accepted = patch("fec", b"30").ok().unwrap();
    assert_eq!(accepted.0.status, api::Success::Accepted);
    assert!(patch("fec", b"35").is_err());
    let mut live = tuning::Live::default();
    let mut video = VideoOutput::new(config, None, trace::Frames::new(60));
    let mut packetizer = VideoPacketizer::new(VideoConfig {
        packet_size: 256,
        fec_percentage: 20,
        min_parity_shards: 0,
        max_fec_blocks: 4,
        capture_timing: false,
    })
    .unwrap();
    live.poll(
        &ctx,
        &mut packetizer,
        &mut video,
        || true,
        |_| panic!("FEC never calls the encoder"),
    );
    let packets = packetizer
        .packetize_standard(Codec::H264, &[0, 0, 0, 1, 0x41, 0x80], false, 1, 1, 1)
        .unwrap();
    for packet in packets {
        let info = u32::from_le_bytes(packet[28..32].try_into().unwrap());
        assert_eq!((info >> 4) & 255, 30);
    }
    let (response, _) = pairing
        .action(crate::client::routes::Request {
            queued: None,
            metadata: Default::default(),
            context: &context,
            cert,
            source: api::Source::Get("/workshop/v1/live".into()),
            fields: Default::default(),
            body: &[],
            session: Some(session.as_ref()),
        })
        .ok()
        .unwrap();
    let result: api::Tuning = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(result.last_change, api::ChangeStatus::Applied);
    assert_eq!(result.fec_percent, Some(30));

    // Independently check the signed observer's wire identity. The worker
    // keeps its own per-connection count of notifications seen.
    let metrics = || {
        pairing.action(crate::client::routes::Request {
            queued: None,
            metadata: Default::default(),
            context: &context,
            cert,
            source: api::Source::Get("/workshop/v1/metrics".into()),
            fields: Default::default(),
            body: &[],
            session: Some(session.as_ref()),
        })
    };
    assert_eq!(metrics().ok().unwrap().0.body, b"null");
    // The media owner can fall back to SDR after the client requested HDR.
    let mut requested = config;
    requested.hdr_requested = true;
    tuning::observe(&ctx, requested, false);
    let observed = session.video.get().unwrap();
    assert!(!observed.hdr);
    assert_eq!(observed.format.mode, config.mode.into());
    let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
    let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
    receiver
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let unit = AccessUnit {
        bytes: vec![0, 0, 0, 1, 0x41, 0x80],
        sequence: 2,
        timestamp_ns: crate::moonlight::video::capture_clock_ns(),
        keyframe: false,
        after_reference_invalidation: false,
        pyrowave: None,
    };
    send_units(
        &ctx,
        (&sender, receiver.local_addr().unwrap()),
        &mut packetizer,
        &mut FrameClock::new(),
        &mut video,
        &mut VecDeque::new(),
        vec![unit],
    )
    .unwrap();
    let mut bytes = [0; 2048];
    let data_len = receiver.recv(&mut bytes).unwrap();
    assert!(data_len >= 32);
    let first = u32::from_le_bytes(bytes[28..32].try_into().unwrap());
    assert_eq!((first >> 4) & 255, 30);
    let index = u32::from_le_bytes(bytes[20..24].try_into().unwrap());
    let rtp_timestamp = u32::from_be_bytes(bytes[4..8].try_into().unwrap());
    let first_sequence = u16::from_be_bytes(bytes[2..4].try_into().unwrap());
    let repair_len = receiver.recv(&mut bytes).unwrap();
    assert!(repair_len >= 32);
    let repair = u32::from_le_bytes(bytes[28..32].try_into().unwrap());
    assert!((first >> 12 & 1023) < first >> 22);
    assert!((repair >> 12 & 1023) >= repair >> 22);
    let last_sequence = u16::from_be_bytes(bytes[2..4].try_into().unwrap());
    assert_eq!(last_sequence, first_sequence.wrapping_add(1));
    let report =
        || serde_json::from_slice::<serde_json::Value>(&metrics().ok().unwrap().0.body).unwrap();
    let wait_for = |count: u64| {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let raw = report();
            if raw["observed"] == count {
                break raw;
            }
            assert!(
                Instant::now() < deadline,
                "no observation reached the worker"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let raw = wait_for(1);
    assert_eq!(raw["client_budget_kbps"], 12345);
    assert_eq!(raw["observed"], 1);
    assert_eq!(raw["datagrams"], 2);
    assert_eq!(raw["udp_bytes"], data_len + repair_len);
    assert_eq!(raw["repair"], 1);
    assert_eq!(raw["keyframe"], false);
    assert!(raw["begin_ns"].as_u64().unwrap() <= raw["end_ns"].as_u64().unwrap());
    assert_eq!(
        raw["last"],
        json!(api::FrameSent {
            index,
            rtp_timestamp,
            first_sequence,
            last_sequence
        })
    );
    // A separately granted interval may send the worker's own result.
    let pushed = receive();
    assert_eq!(pushed.kind, 0x3004);
    assert_eq!(pushed.payload, 1u64.to_le_bytes());
    update(false);
    assert!(metrics().is_err());
    update(true);
    assert_eq!(report(), raw);
    send(0x5510, &[11; 12]);
    assert_eq!(receive().payload, [11; 4]);
    assert!(report()["feedback_ns"].as_u64().unwrap() >= raw["end_ns"].as_u64().unwrap());
    assert!(session.negotiated(0x3003, api::MAX_PACKET).is_some());
    assert!(session.negotiated(0x3003, api::MAX_PACKET + 1).is_none());
    transfer_swatch(
        &mut control,
        &ctx,
        route,
        &settings,
        &peer,
        &mut sealer,
        &mut opener,
    );

    // The previous parity proposal and the encoder share a per-PLAY limit.
    thread::sleep(Duration::from_millis(255));
    check_encoder_receipt(&ctx, cert, &mut video, &mut packetizer);

    // Paced pictures have a separate completion path. Force expiry before
    // a successful picture. Only the latter may reach the observer.
    let mut video = VideoOutput {
        codec: Codec::PyroWave,
        traces: trace::Frames::new(120),
        wire: Some(test_pacer()),
    };
    let color = HdrState::disabled();
    control.hdr_announced = Some(color);
    control.hdr_desired = Some(color);
    let mut clock = FrameClock::new();
    let start = Instant::now();
    let until = start + PYROWAVE_SEND_RETRY_BUDGET;
    let enqueue = |video: &mut VideoOutput, n| {
        let mut unit = test_unit(n);
        unit.pyrowave.as_mut().unwrap().critical_bytes = 0;
        video
            .wire
            .as_mut()
            .unwrap()
            .enqueue(unit, color, Activity::default());
    };
    enqueue(&mut video, 17);
    video
        .tick_with(
            &ctx,
            &mut packetizer,
            &mut clock,
            &mut control,
            || start,
            |_| Err(io::ErrorKind::WouldBlock.into()),
        )
        .unwrap();
    assert!(video.wire.as_ref().unwrap().notice.is_some());
    video
        .tick_with(
            &ctx,
            &mut packetizer,
            &mut clock,
            &mut control,
            || until,
            |_| panic!("expired datagram"),
        )
        .unwrap();
    assert!(video.wire.as_ref().unwrap().notice.is_none());
    enqueue(&mut video, 18);
    video
        .tick_with(
            &ctx,
            &mut packetizer,
            &mut clock,
            &mut control,
            || until,
            |_| Err(io::ErrorKind::WouldBlock.into()),
        )
        .unwrap();
    assert!(video.wire.as_ref().unwrap().stalled_since.is_some());
    video
        .tick_with(
            &ctx,
            &mut packetizer,
            &mut clock,
            &mut control,
            || until + PYROWAVE_SEND_QUANTUM,
            |packet| sender.send_to(packet, receiver.local_addr().unwrap()),
        )
        .unwrap();
    let paced_len = receiver.recv(&mut bytes).unwrap();
    assert!(paced_len > 40);
    assert_eq!(bytes[40], 18);
    let raw = wait_for(2);
    assert_eq!(raw["datagrams"], 1);
    assert_eq!(raw["udp_bytes"], paced_len);
    assert_eq!(raw["repair"], 0);
    assert_eq!(raw["keyframe"], true);
    assert_eq!(
        raw["last"]["index"],
        u32::from_le_bytes(bytes[20..24].try_into().unwrap())
    );
    assert_eq!(
        raw["last"]["last_sequence"],
        u16::from_be_bytes(bytes[2..4].try_into().unwrap())
    );

    // One maximum-sized transfer, multiple SDK segments, one callback.
    let n = 4 * 1023;
    let frame = api::FrameSent {
        index: u32::MAX,
        rtp_timestamp: 73,
        first_sequence: u16::MAX,
        last_sequence: n - 2,
    };
    let rows = (0..n)
        .map(|i| api::SentDatagram {
            sequence: frame.first_sequence.wrapping_add(i),
            udp_bytes: 1024,
            keyframe: true,
            repair: false,
            begin_ns: u64::from(i) * 2,
            end_ns: u64::from(i) * 2 + 1,
        })
        .collect::<Vec<_>>();
    let encoded = frame.encode_datagrams(&rows).unwrap();
    assert!(encoded.len() > api::MAX_INLINE);
    let submit = |body| {
        pairing.action(crate::client::routes::Request {
            queued: Some(Queued::Frame {
                epoch: session.channels.epoch(),
                frame,
            }),
            source: api::Source::FrameSent,
            body,
            ..request()
        })
    };
    assert!(submit(&encoded[..encoded.len() - 1]).is_err());
    assert_eq!(report()["observed"], 2);
    assert!(submit(&encoded).is_ok());
    let raw = report();
    assert_eq!(raw["observed"], 3);
    assert_eq!(raw["datagrams"], n);
    assert_eq!(raw["udp_bytes"], u64::from(n) * 1024);
    assert_eq!(raw["last"]["last_sequence"], n - 2);
    assert!(session.live());

    // A separately approved timer can propose a repair floor without
    // another control packet. Exercise the normal timer and packetizer.
    permissions(true, true);
    let timed = create();
    let config = negotiate(&timed, "a=x-workshop.report:1\r\n", &logger);
    timed.connected.store(true, Ordering::Release);
    timed.tuning.initialize(config.bitrate_bps, Some(10));
    let mut due = [0; 4];
    let mut ctx = ctx;
    ctx.hooks.client = Some(timed.clone());
    let tick = |deadline| {
        pairing.action(crate::client::routes::Request {
            source: api::Source::Interval {
                channel: "workshop.timing".into(),
                milliseconds: 500,
            },
            queued: Some(Queued::Interval {
                epoch: timed.channels.epoch(),
                deadline,
            }),
            body: &[],
            session: Some(timed.as_ref()),
            ..request()
        })
    };
    assert!(tick(Instant::now()).is_err());
    update(true);
    assert!(tick(Instant::now() + Duration::from_secs(1)).is_err());
    assert!(timed.tuning.take().is_none());
    permissions(true, true);
    timed.poll_intervals(&pairing, 1, &mut due, &logger);
    timed.poll_intervals(&pairing, 500, &mut due, &logger);
    assert!(timed.tuning.take().is_none());
    timed.poll_intervals(&pairing, 501, &mut due, &logger);
    let mut video = VideoOutput::new(config, None, trace::Frames::new(60));
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        live.poll(
            &ctx,
            &mut packetizer,
            &mut video,
            || true,
            |_| panic!("Unexpected encoder change"),
        );
        let packets = packetizer
            .packetize_standard(Codec::H264, &[0, 0, 0, 1, 0x41, 0x80], false, 1, 1, 1)
            .unwrap();
        let info = u32::from_le_bytes(packets[0][28..32].try_into().unwrap());
        if ((info >> 4) & 255) == 20 {
            break;
        }
        assert!(
            Instant::now() < until,
            "Timer failed to update actual parity"
        );
        thread::sleep(Duration::from_millis(2));
    }
    assert!(timed.live() && session.live());
    assert!(tick(Instant::now() + Duration::from_secs(1)).is_ok());
    assert!(
        timed.tuning.take().is_none(),
        "The next tick should be idle"
    );
}

// Exercise the real serialized encoder worker and live scheduler with a
// recording provider. Check what reached the provider independently of JSON.
fn check_encoder_receipt(
    ctx: &Context<'_>,
    cert: &[u8],
    video: &mut VideoOutput,
    packetizer: &mut VideoPacketizer,
) {
    use crate::client::routes::{Connection, Request};
    use vibeshine_sdk::encoder::EncoderControl;
    let (encoder, seen) = crate::encoder::running_test_encoder();
    let session = ctx.hooks.client.as_ref().unwrap();
    let pairing = ctx.pairing;
    let mut live = tuning::Live::default();
    thread::scope(|scope| {
        let call = scope.spawn(|| {
            let (reply, _) = pairing
                .action(Request {
                    context: &crate::client::hooks::RequestContext::new(),
                    cert,
                    queued: None,
                    metadata: Default::default(),
                    source: api::Source::Patch("/workshop/v1/live/bitrate".into()),
                    fields: [("ifPlay".into(), session.handle())].into(),
                    body: b"320000",
                    session: Some(session.as_ref()),
                })
                .ok()
                .expect("confirmed adjustment");
            assert_eq!(reply.status, api::Success::Ok);
            assert_eq!(
                reply.body,
                json!({"applied":api::Adjustment::Bitrate(320_000)})
                    .to_string()
                    .as_bytes()
            );
        });
        let until = Instant::now() + Duration::from_secs(5);
        while !call.is_finished() {
            live.poll(
                ctx,
                packetizer,
                video,
                || true,
                |bps| encoder.request_bitrate(bps),
            );
            assert!(Instant::now() < until, "missing bitrate result");
            thread::sleep(Duration::from_millis(1));
        }
        call.join().unwrap();
    });
    assert_eq!(session.tuning().unwrap().applied_bps, Some(320_000));
    assert!(matches!(
        &seen.lock().unwrap()[..],
        [EncoderControl::SetBitrate(320_000)]
    ));
}

// Exercise both boundaries. The caller fragments a complete encrypted
// packet on ENet. The host independently frames the SDK action for a worker.
// A real socket receives the fragments and acknowledges the reliable window.
fn transfer_swatch(
    control: &mut Control,
    ctx: &Context<'_>,
    route: ControlRoute<'_>,
    settings: &StreamSettings,
    peer: &UdpSocket,
    sealer: &mut ControlSealer,
    opener: &mut ControlOpener,
) {
    let mut colors: Vec<_> = (0..api::MAX_PACKET).map(|n| n as u8).collect();
    let input = sealer.seal(0x3003, &colors).unwrap();
    let transmit = |command: Command| {
        let d = Datagram {
            header: Header {
                peer_id: 0,
                session_id: 0,
                sent_time: Some(1),
            },
            commands: vec![command],
        };
        peer.send_to(
            &enet::encode(&d, &Limits::default()).unwrap(),
            route.socket.local_addr().unwrap(),
        )
        .unwrap();
    };
    let tick = |c: &mut Control| {
        assert!(
            c.tick(Some(ctx), route, 0, settings, false)
                .unwrap()
                .exit
                .is_none()
        )
    };
    const PAYLOAD: usize = 1200;
    for (i, part) in input.chunks(PAYLOAD).enumerate() {
        transmit(Command {
            channel_id: 9,
            reliable_sequence: (i + 1) as u16,
            flags: enet::FLAG_ACKNOWLEDGE,
            body: CommandBody::SendFragment(enet::Fragment {
                start_sequence: 1,
                fragment_count: input.len().div_ceil(PAYLOAD) as u32,
                fragment_number: i as u32,
                total_length: input.len() as u32,
                fragment_offset: (i * PAYLOAD) as u32,
                data: part.to_vec(),
            }),
        });
        if i % 8 == 7 {
            tick(control);
        }
    }
    let mut output = vec![0; input.len()];
    let mut seen = vec![false; input.len()];
    let until = Instant::now() + Duration::from_secs(4);
    while !seen.iter().all(|&v| v) {
        tick(control);
        let mut bytes = [0; 2048];
        while let Ok((n, _)) = peer.recv_from(&mut bytes) {
            let d = enet::decode(&bytes[..n], &Limits::default()).unwrap();
            for c in d.commands {
                let CommandBody::SendFragment(f) = c.body else {
                    continue;
                };
                assert_eq!(c.channel_id, 9);
                assert_eq!(f.total_length as usize, output.len());
                let start = f.fragment_offset as usize;
                output[start..start + f.data.len()].copy_from_slice(&f.data);
                seen[start..start + f.data.len()].fill(true);
                transmit(Command {
                    channel_id: c.channel_id,
                    reliable_sequence: c.reliable_sequence,
                    flags: 0,
                    body: CommandBody::Acknowledge {
                        received_sequence: c.reliable_sequence,
                        received_sent_time: d.header.sent_time.unwrap(),
                    },
                });
            }
        }
        assert!(Instant::now() < until, "Incomplete encrypted swatch");
        thread::sleep(Duration::from_millis(1));
    }
    tick(control);
    let reply = opener.open(&output).unwrap();
    assert_eq!(reply.kind, 0x3005);
    for pixel in colors.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    assert!(reply.payload == colors);
    assert!(!control.peer.has_pending_reliable(9));
}

#[test]
fn an_optional_socket_error_does_not_hide_or_retire_required_traffic() {
    let (mut control, _, _) = connected_control();
    let logger = Logger::stderr("optional-transport");
    control
        .peer
        .send_optional(9, b"optional", Delivery::Reliable, 2)
        .unwrap();
    control
        .peer
        .send(0, b"required", Delivery::Reliable, 2)
        .unwrap();
    let mut lanes = Vec::new();
    control
        .flush_to(Some(&logger), |bytes| {
            let d = enet::decode(bytes, &Limits::default()).unwrap();
            let lane = d.commands[0].channel_id;
            lanes.push(lane);
            if lane == 9 {
                Err(io::ErrorKind::InvalidData.into())
            } else {
                Ok(bytes.len())
            }
        })
        .unwrap();
    assert_eq!(lanes, [0, 9]);
    assert!(control.peer.has_pending_reliable(0));
    assert!(!control.peer.has_pending_reliable(9));
    assert_eq!(control.peer.state(), State::Connected);
    control
        .peer
        .send(0, b"next", Delivery::Reliable, 3)
        .unwrap();
    assert!(
        control
            .flush_to(Some(&logger), |_| Err(io::ErrorKind::InvalidData.into()))
            .is_err()
    );
}

#[test]
fn initial_controller_metadata_waits_for_activation_and_current_grants() {
    use crate::client::access::{CONTROLLER, Grants, VIEW};
    use vibeshine_sdk::stream::GamepadFamily;

    let (_db, pairing) = moonlight_pairing_fixture();
    let cert = b"controller-setup";
    pairing.host.trust(cert, None).unwrap();
    let client = pairing.client(Some(cert), api::Signal::Ordinary).unwrap();
    let session = Arc::new(Session::new(client, Arc::new(AtomicBool::new(false))));
    let (sessions, _) = sessions_fixture();
    let logger = Logger::stderr("controller-setup");
    let mut hooks = crate::moonlight::extensions::Bindings::default();
    hooks.client = Some(session.clone());
    let ctx = Context {
        pairing: &pairing,
        host: &sessions.host,
        hooks,
        logger: &logger,
        cancelled: &session.cancelled,
        stopping: &sessions.stopping,
    };
    let (mut control, host, peer) = connected_control();
    host.set_nonblocking(true).unwrap();
    let route = ControlRoute {
        socket: &host,
        ip: host.local_addr().unwrap().ip(),
        started: Instant::now() - Duration::from_millis(10),
    };
    let settings = StreamSettings {
        audio: false,
        controller: true,
        sink: None,
        local_audio: false,
        #[cfg(target_os = "macos")]
        macos_output: None,
    };
    let mut sealer = ControlSealer::new(&[42; 16], Direction::ClientToHost).unwrap();
    let mut push = control_sender(&host, &peer);
    let mut send = |pad: u8, family: u8| {
        push(
            &mut sealer,
            0x0206,
            &[0, 0, 0, 12, 4, 0, 0, 0x55, pad, family, 0x32, 0, 0, 0, 0, 0],
        );
    };
    let mut tick = || {
        control
            .tick(Some(&ctx), route, 16, &settings, false)
            .unwrap()
            .inputs
    };
    session.update(Grants(VIEW | CONTROLLER));
    send(0, 1);
    assert!(tick().is_empty());
    session.update(Grants(VIEW));
    send(1, 2);
    assert!(tick().is_empty());
    session.update(Grants(VIEW | CONTROLLER));
    send(2, 1);
    send(2, 3);
    send(3, 4);
    // A press on slot 2 and a disconnect on slot 3 during setup.
    for pad in [2, 3] {
        let mut packet = vec![0, 0, 0, 30, 12, 0, 0, 0];
        for word in [0x1a_u16, pad, 4, 0x14, 1, 0, 0, 0, 0, 0, 0x9c, 0, 0x55] {
            packet.extend(word.to_le_bytes());
        }
        push(&mut sealer, 0x0206, &packet);
    }
    assert!(tick().is_empty());
    session.connected.store(true, Ordering::Release);
    let queued = tick();
    assert!(matches!(
        queued.as_slice(),
        [(InputEvent::GamepadConnected {
            pad: 2, family: GamepadFamily::Nintendo, capabilities
        }, _)] if capabilities.gyroscope && capabilities.accelerometer && capabilities.rumble
    ));
    assert!(tick().is_empty());
}
