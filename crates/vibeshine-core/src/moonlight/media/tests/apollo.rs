use super::*;
use crate::moonlight::{
    enet::{self, Command, CommandBody, Datagram, FLAG_UNSEQUENCED, Header, Limits},
    settings::StreamSettings,
    tests::sessions_fixture,
};
use crate::{
    client::stream::Session,
    tests::{apollo::configure_plugin, moonlight_pairing_fixture},
};
use serde_json::json;
use vibeshine_apollo as apollo;
use vibeshine_sdk::logging::Diagnostic;

fn configure_plan(
    sessions: &crate::moonlight::Sessions,
    session: &mut Session,
    rate: &str,
    scale: Option<&str>,
) {
    let profile = &session.client.profile;
    let fields = scale
        .map(|s| std::collections::BTreeMap::from([("scaleFactor".to_owned(), s.to_string())]))
        .unwrap_or_default();
    let facts = vibeshine_sdk::client::Launch {
        app: profile.desktop(),
        attributes: Default::default(),
        tile: None,
        preferences: crate::client::policy::AppPolicy::from_record(&json!({"gamepad":"ds5"}))
            .preferences(),
        device: profile.policy.preferences(),
        requested: apollo::parse_mode(rate).unwrap(),
        virtual_display: scale.map(|_| false),
        hdr: false,
        local_audio: false,
        active: profile.active,
        fields,
        context: profile.context.clone(),
    };
    let plan = crate::moonlight::client_plan::propose(profile, &facts, &sessions.logger);
    sessions.configure_session(
        session,
        None,
        &Default::default(),
        &facts,
        plan,
        (false, false),
    );
}

fn encrypted_sender() -> impl FnMut(&Context<'_>, u16, &[u8]) -> Actions {
    let (mut control, host, client) = connected_control();
    host.set_nonblocking(true).unwrap();
    let started = Instant::now() - Duration::from_millis(10);
    let settings = StreamSettings {
        audio: false,
        controller: true,
        sink: None,
        local_audio: false,
    };
    let mut sealer = ControlSealer::new(&[42; 16], Direction::ClientToHost).unwrap();
    let mut group = 0;
    move |ctx, kind, body| {
        let route = ControlRoute {
            socket: &host,
            ip: host.local_addr().unwrap().ip(),
            started,
        };
        group += 1;
        let data = sealer.seal(kind, body).unwrap();
        let packet = Datagram {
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
        client
            .send_to(
                &enet::encode(&packet, &Limits::default()).unwrap(),
                host.local_addr().unwrap(),
            )
            .unwrap();
        let actions = control.tick(Some(ctx), route, 8, &settings, false).unwrap();
        assert!(actions.exit.is_none());
        actions
    }
}

#[test]
fn encrypted_index_is_pinned_to_a_live_authorized_session_and_input_revocation_is_immediate() {
    let (db, pairing) = moonlight_pairing_fixture();
    let cert = b"control-test";
    let mut pairing = Arc::into_inner(pairing).unwrap();
    let (tx, rx) = mpsc::channel();
    pairing.protocol.logger = Logger::with_diagnostics(move |event| {
        if let Diagnostic::Warning(w) = event {
            let _ = tx.send(w.warning.clone());
        }
        Ok(())
    });
    let pairing = Arc::new(pairing);
    pairing.host.trust(cert, None).unwrap();
    let key = format!(
        "client-settings/{}",
        pairing
            .client(Some(cert), apollo::Signal::Ordinary)
            .unwrap()
            .id
    );
    let save = |perm| {
        pairing
            .host
            .records
            .put(&key, json!({"perm":perm}).to_string().as_bytes())
            .unwrap()
    };
    save(apollo::NATIVE | apollo::SERVER_COMMAND);
    let output = db.0.with_extension("action");
    let command = format!(
        r#"printf '%s' "$APOLLO_CLIENT_NAME.$APOLLO_CLIENT_WIDTH.$APOLLO_APP_STATUS" >> '{}'"#,
        output.display()
    );
    let configure = |cmd: &str| {
        configure_plugin(
            &pairing,
            json!({"server_commands":json!([{"name":"Action","cmd":cmd}]).to_string()}),
        )
    };
    configure(&command);
    let (sessions, _) = sessions_fixture();
    let profile = pairing
        .client(Some(cert), apollo::Signal::Ordinary)
        .unwrap();
    assert!(!profile.profile.active);
    let mut session = Session::new(profile, Arc::new(AtomicBool::new(false)));
    configure_plan(&sessions, &mut session, "1280x720x60", None);
    assert!(session.plan.is_none());
    let session = Arc::new(session);
    let _extensions = pairing
        .extensions
        .for_connection(&pairing, Some(&session), true);
    let mut hooks = crate::moonlight::extensions::Bindings::default();
    hooks.client = Some(session.clone());
    let logger = Logger::stderr("apollo-test");
    let ctx = Context {
        pairing: &pairing,
        host: &sessions.host,
        hooks,
        logger: &logger,
        cancelled: &session.cancelled,
        stopping: &sessions.stopping,
    };
    let mut transmit = encrypted_sender();
    let mut send = |kind, body: &[u8]| transmit(&ctx, kind, body);
    send(apollo::COMMAND, &[0]); // A reservation alone does not authorize execution.
    assert!(!output.exists());
    session.connected.store(true, Ordering::Release);
    let skipped = || rx.recv_timeout(Duration::from_secs(2)).unwrap();
    send(apollo::COMMAND, &[0, 1]);
    assert_eq!(skipped(), "Client control action unavailable");
    send(apollo::COMMAND, &[0, 0, 1, 0]);
    assert_eq!(skipped(), "Client control action unavailable");
    send(apollo::COMMAND, &[2]);
    assert_eq!(skipped(), "Client shortcut unavailable");
    send(apollo::FILE_NONCE, &[]);
    assert_eq!(skipped(), "Client control action unavailable");
    assert!(!output.exists());
    send(apollo::COMMAND, &[0, 0, 0, 0]);
    let until = Instant::now() + Duration::from_secs(2);
    while !std::fs::read(&output).is_ok_and(|s| !s.is_empty()) {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        std::fs::read(&output).unwrap(),
        b"ApolloDisplay.1280.RUNNING"
    );
    assert!(
        pairing
            .client(Some(cert), apollo::Signal::Ordinary)
            .unwrap()
            .profile
            .active
    );
    configure("false");
    send(apollo::COMMAND, &[0]);
    assert_eq!(skipped(), "Client shortcut unavailable");
    configure(&command);
    save(apollo::NATIVE);
    send(apollo::COMMAND, &[0, 0, 0, 0]);
    assert_eq!(skipped(), "Client control action unavailable");
    let keyboard = [0, 0, 0, 10, 3, 0, 0, 0, 0, 0x41, 0x80, 0, 0, 0];
    assert_eq!(send(0x0206, &keyboard).inputs.len(), 1);
    session.update(
        pairing
            .protocol
            .grants(&json!({"perm":apollo::VIEW | apollo::MOUSE})),
    );
    assert!(session.take_input_reset());
    assert!(!session.take_input_reset());
    assert!(send(0x0206, &keyboard).inputs.is_empty());
    let pad = [0, 0, 0, 12, 4, 0, 0, 0x55, 0, 1, 0, 0, 0, 0, 0, 0];
    assert!(send(0x0206, &pad).inputs.is_empty());
    assert_eq!(
        send(0x0206, &[0, 0, 0, 8, 7, 0, 0, 0, 0xff, 0xff, 0, 4])
            .inputs
            .len(),
        1
    );
    session.update(pairing.protocol.grants(&json!({"perm":apollo::NATIVE})));
    assert_eq!(send(0x0206, &pad).inputs.len(), 1);
    assert_eq!(send(0x0206, &keyboard).inputs.len(), 1);
    assert_eq!(
        std::fs::read(&output).unwrap(),
        b"ApolloDisplay.1280.RUNNING"
    );
    std::fs::remove_file(output).unwrap();
}

#[test]
fn scaled_desktop_and_wire_viewport_are_checked_separately() {
    let wire = Config {
        pyrowave: None,
        encoding_millihz: Some(119880),
        ..super::pyrowave_test_config()
    };
    let desktop = vibeshine_display_engine::Mode {
        width: 2560,
        height: 1440,
        refresh_millihz: 119880,
    };
    let capture = capture_config(wire, desktop);
    let frame = VirtualFrame {
        width: desktop.width,
        height: desktop.height,
        fourcc: 0,
        modifier: 0,
        sequence: 1,
        timestamp_ns: 1,
        color: FrameColor::Srgb,
        gamma_lut: None,
        planes: vec![],
    };
    assert!(matching_initial_frame(&frame, capture));
    assert!(matching_frame(&frame, capture));
    assert!(!matching_frame(&frame, wire));
    assert!(!matching_frame(
        &VirtualFrame {
            height: 1442,
            ..frame
        },
        capture
    ));
    let encoder = encoder_configuration(
        wire,
        wire.mode.width,
        wire.mode.height,
        FrameKind::DmaBuf,
        None,
    );
    assert_eq!((encoder.width, encoder.height), (1920, 1080));
    assert_eq!(
        encoder.frame_rate,
        FrameRate {
            numerator: 119880,
            denominator: 1000
        }
    );
    let adjusted = Config {
        encoding_millihz: Some(59_000),
        ..wire
    };
    let encoder = encoder_configuration(
        adjusted,
        wire.mode.width,
        wire.mode.height,
        FrameKind::DmaBuf,
        None,
    );
    assert_eq!(
        encoder.frame_rate,
        FrameRate {
            numerator: 59,
            denominator: 1
        }
    );
}

#[test]
fn apollo_encrypted_pointer_frames_follow_the_live_device_grants() {
    use crate::client::pointer::{Contact, Output, Phase, Tool};
    use vibeshine_sdk::lifecycle::ProviderScope;
    struct Sink(mpsc::Sender<(Tool, Phase)>);
    impl Output for Sink {
        fn position(&mut self, _: u16, _: u16) -> std::io::Result<()> {
            panic!("a contact is not a mouse move")
        }
        fn frame(
            &mut self,
            contacts: &[Option<Contact>],
            index: usize,
            phase: Phase,
        ) -> std::io::Result<()> {
            self.0.send((contacts[index].unwrap().tool, phase)).unwrap();
            Ok(())
        }
    }

    let (_db, pairing) = moonlight_pairing_fixture();
    let cert = b"pointer-test";
    pairing.host.trust(cert, None).unwrap();
    let client = pairing
        .client(Some(cert), apollo::Signal::Exclusive)
        .unwrap();
    assert!(client.profile.active);
    let session = Arc::new(Session::new(client, Arc::new(AtomicBool::new(false))));
    let (sessions, _) = sessions_fixture();
    let logger = Logger::stderr("apollo-test");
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
    let (tx, rx) = mpsc::channel();
    let scope = ProviderScope::new(logger.clone());
    session
        .pointers
        .attach_with(&session, &scope.context(), move |_| Sink(tx.clone()));
    scope.started();
    let mut transmit = encrypted_sender();
    let mut send = |kind, phase| {
        let mut packet = [0; 36];
        packet[..9].copy_from_slice(&[0, 0, 0, 32, kind, 0, 0, 0x55, phase]);
        if kind == 2 {
            packet[12] = 17;
        } else {
            packet[9] = 2;
        }
        packet[16..20].copy_from_slice(&0.5f32.to_le_bytes());
        assert!(transmit(&ctx, 0x0206, &packet).inputs.is_empty());
    };
    let next = || rx.recv_timeout(Duration::from_secs(2)).unwrap();
    session.update(
        pairing
            .protocol
            .grants(&json!({"perm":apollo::VIEW | apollo::TOUCH})),
    );
    send(2, 1); // A pending connection cannot inject a contact.
    session.connected.store(true, Ordering::Release);
    send(3, 1);
    send(2, 1);
    assert_eq!(next(), (Tool::Touch(17), Phase::Down));
    session.update(
        pairing
            .protocol
            .grants(&json!({"perm":apollo::VIEW | apollo::PEN})),
    );
    assert!(session.take_input_reset());
    send(2, 3);
    send(3, 1);
    let eraser = Tool::Pen {
        eraser: true,
        buttons: 0,
    };
    assert_eq!(next(), (eraser, Phase::Down));
    send(3, 2);
    assert_eq!(next(), (eraser, Phase::Up));
    session.update(pairing.protocol.grants(&json!({"perm":0})));
    session.update(
        pairing
            .protocol
            .grants(&json!({"perm":apollo::VIEW | apollo::PEN})),
    );
    assert!(!session.live());
    send(3, 1);
    drop(scope);
    assert!(rx.try_recv().is_err());
}

#[test]
fn apollo_view_only_opens_without_uinput_and_a_later_grant_requests_a_new_route() {
    let (_db, pairing) = moonlight_pairing_fixture();
    let cert = b"observer";
    pairing.host.trust(cert, None).unwrap();
    let client = pairing
        .client(Some(cert), apollo::Signal::Exclusive)
        .unwrap();
    let session = Arc::new(Session::new(client, Arc::new(AtomicBool::new(false))));
    session.update(pairing.protocol.grants(&json!({"perm":apollo::VIEW})));
    assert!(session.take_input_reset());
    session.connected.store(true, Ordering::Release);
    let mut hooks = crate::moonlight::extensions::Bindings::default();
    hooks.client = Some(session.clone());
    let (tx, rx) = mpsc::channel();
    let logger = Logger::with_diagnostics(move |event| {
        if let Diagnostic::Warning(warning) = event {
            let _ = tx.send(warning.operation.clone());
        }
        Ok(())
    });
    let layer = open_input(&logger, hooks, false, None).unwrap();
    assert!(layer.poll_feedback().unwrap().wait().unwrap().is_empty());
    layer
        .submit(InputEvent::Key {
            usage: 4,
            pressed: true,
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(1)).unwrap(),
        "client.input"
    );
    session.update(
        pairing
            .protocol
            .grants(&json!({"perm":apollo::VIEW | apollo::KEYBOARD})),
    );
    assert!(session.take_input_reset());
    assert!(!session.take_input_reset());
    // A newly authorized event already queued against this layer cannot
    // inject into the desktop before the replacement provider is ready.
    layer
        .submit(InputEvent::Key {
            usage: 4,
            pressed: false,
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(1)).unwrap(),
        "client.input"
    );
}

#[test]
fn apollo_virtual_refresh_and_rumble_are_scoped_to_compatible_connections() {
    use crate::moonlight::{Mode, extensions::Bindings};
    use vibeshine_sdk::stream::GamepadEffect;
    let (_db, pairing) = moonlight_pairing_fixture();
    let cert = b"apollo-feedback";
    pairing.host.trust(cert, None).unwrap();
    let (sessions, _) = sessions_fixture();
    let logger = Logger::stderr("apollo-feedback");
    let mode = Mode::parse("1280x720x60").unwrap();
    for (activation, signal, active) in [
        ("auto", apollo::Signal::Ordinary, false),
        ("auto", apollo::Signal::Discovery, true),
        ("enabled", apollo::Signal::Ordinary, true),
        ("disabled", apollo::Signal::Exclusive, false),
    ] {
        configure_plugin(
            &pairing,
            json!({"mode":activation,"headless_mode":true,
            "double_refreshrate":true,"forward_rumble":false}),
        );
        let client = pairing.client(Some(cert), signal).unwrap();
        let mut session = Session::new(client, Arc::new(AtomicBool::new(false)));
        configure_plan(&sessions, &mut session, "1280x720x59940", Some("125"));
        assert_eq!(
            session.gamepad,
            vibeshine_sdk::client::GamepadMode::DualSense
        );
        assert_eq!(
            session.plan.as_ref().and_then(|p| p.virtual_display),
            active.then_some(true)
        );
        if active {
            assert_eq!(session.environment["APOLLO_CLIENT_FPS"], "59.940");
            assert_eq!(session.environment["SUNSHINE_CLIENT_FPS"], "59.940");
        }
        let mut hooks = Bindings::default();
        hooks.client = Some(Arc::new(session));
        for display in [hooks.virtual_mode(mode), hooks.base_display_mode(mode)] {
            assert_eq!(
                (display.width, display.height),
                if active { (1600, 900) } else { (1280, 720) }
            );
        }
        assert_eq!(
            hooks.virtual_mode(mode).refresh_millihz,
            if active { 119_880 } else { 60_000 }
        );
        assert_eq!(
            hooks.base_display_mode(mode).refresh_millihz,
            if active { 59_940 } else { 60_000 }
        );
        let mut events = vec![
            GamepadFeedback {
                pad: 1,
                effect: GamepadEffect::Rumble { low: 1, high: 2 },
            },
            GamepadFeedback {
                pad: 1,
                effect: GamepadEffect::Lightbar([10, 20, 30]),
            },
        ];
        hooks.filter_feedback(&mut events);
        let mut sent = vec![];
        Feedback::default().deliver(&logger, events, 1, |kind, _, _| {
            sent.push(kind);
            Ok(())
        });
        assert_eq!(
            sent,
            if active {
                vec![0x5502]
            } else {
                vec![0x010b, 0x5502]
            }
        );
    }
}
