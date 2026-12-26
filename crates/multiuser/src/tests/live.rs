//! Manual USB/IP and XInput qualification on a clean Windows desktop. Small offsets
//! inside the usual stick dead zone identify each report without key presses.
use super::*;
use std::{fs::OpenOptions, thread, time::Instant};

fn paths() -> Vec<String> {
    hid::paths(None)
        .unwrap()
        .into_iter()
        .filter(|path| {
            path.to_ascii_lowercase()
                .starts_with(r"\\?\hid#vid_054c&pid_0ce6#")
        })
        .collect()
}

fn wait_for(mut check: impl FnMut() -> bool, operation: &str) {
    let end = Instant::now() + Duration::from_secs(15);
    while !check() {
        assert!(
            Instant::now() < end,
            "Timeout during {operation}, HID paths {:?}",
            paths()
        );
        thread::sleep(Duration::from_millis(25));
    }
}

fn plugin_layer(mode: Mode) -> InputLayer {
    let network = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let mut grants = PluginNetworkGrants::default();
    grants.allow_tcp_listen(bind, [bind.ip()]);
    let network = network.plugin_network(MODULE_ID, grants);
    let plugin = Multiuser::new(mode, move |purpose| {
        network.listen_persistent_tcp(bind, purpose)
    });
    InputLayer::start_with_context(Logger::stderr(MODULE_ID), move |ctx| {
        Ok(wrap(plugin, &ctx, Desktop(None)))
    })
    .unwrap()
}

fn send(layer: &InputLayer, x: u8) {
    layer
        .submit(InputEvent::GamepadAxis {
            pad: 0,
            usage: 0x30,
            value: (i16::from(x) - 128) * 256,
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn attach(layer: &InputLayer, x: u8) -> String {
    let before = paths();
    layer
        .submit(InputEvent::GamepadConnected {
            pad: 0,
            family: GamepadFamily::PlayStation,
            capabilities: GamepadCapabilities {
                rumble: true,
                gyroscope: true,
                ..Default::default()
            },
        })
        .unwrap()
        .wait()
        .unwrap();
    send(layer, x);
    wait_for(
        || {
            layer
                .poll_feedback()
                .unwrap()
                .wait()
                .unwrap()
                .iter()
                .any(|message| matches!(message.effect, GamepadEffect::MotionRate { .. }))
        },
        "session confirmation",
    );
    let added: Vec<_> = paths()
        .into_iter()
        .filter(|path| !before.contains(path))
        .collect();
    assert_eq!(added.len(), 1);
    eprintln!("Confirmed new device {}", added[0]);
    added.into_iter().next().unwrap()
}

fn read_x(path: &str, x: u8) {
    let path = path.to_owned();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut file = OpenOptions::new().read(true).open(&path).unwrap();
        let mut report = [0; 64];
        for _ in 0..32 {
            file.read_exact(&mut report).unwrap();
            if report[0] == 1 && report[1] == x {
                break;
            }
        }
        drop(file);
        let _ = tx.send(report);
    });
    let report = rx
        .recv_timeout(Duration::from_secs(3))
        .expect("HID input did not arrive");
    assert_eq!(report[..2], [1, x]);
    eprintln!(
        "Read HID report ID {} X={} sequence={}",
        report[0], report[1], report[7]
    );
}

fn rumble(path: &str, owner: &InputLayer, other: &InputLayer, low: u8) {
    let mut data = [0; 48];
    data[..5].copy_from_slice(&[2, 1, 0, 0, low]);
    OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .write_all(&data)
        .unwrap();
    let expected = GamepadFeedback {
        pad: 0,
        effect: GamepadEffect::Rumble {
            low: u16::from(low) * 257,
            high: 0,
        },
    };
    wait_for(
        || {
            owner
                .poll_feedback()
                .unwrap()
                .wait()
                .unwrap()
                .contains(&expected)
        },
        "HID output feedback",
    );
    assert!(
        !other
            .poll_feedback()
            .unwrap()
            .wait()
            .unwrap()
            .contains(&expected)
    );
    eprintln!("Verified slot zero feedback {low} only on its owning stream");
}

#[test]
#[ignore = "requires an interactive Windows session, usbip-win2 and no other wired DualSense"]
fn two_real_imports() {
    check_imports(Mode::Exclusive);
}

#[test]
#[ignore = "requires an interactive Windows session, usbip-win2 and no other wired DualSense"]
fn two_real_imports_sdl() {
    check_imports(Mode::Sdl);
}

fn check_imports(mode: Mode) {
    assert!(
        paths().is_empty(),
        "Disconnect existing wired DualSense pads for this test"
    );
    let a = plugin_layer(mode);
    let b = plugin_layer(mode);
    let x = attach(&a, 123);
    read_x(&x, 123);
    let y = attach(&b, 135);
    assert_ne!(x, y);
    read_x(&x, 123);
    read_x(&y, 135);
    send(&a, 131);
    send(&b, 124);
    read_x(&y, 124);
    read_x(&x, 131);
    rumble(&x, &a, &b, 23);
    rumble(&y, &b, &a, 42);
    a.submit(state(0, 0)).unwrap().wait().unwrap();
    wait_for(|| !paths().contains(&x), "unplug");
    read_x(&y, 124);
    let z = attach(&a, 126);
    read_x(&z, 126);
    read_x(&y, 124);
    drop(a);
    wait_for(|| !paths().contains(&z), "first stream cleanup");
    read_x(&y, 124);
    drop(b);
    wait_for(|| paths().is_empty(), "last stream cleanup");
}

// Run together in two different interactive desktops. The observing game
// must continue to see the positive stick move while the second user joins.
#[test]
#[ignore = "start first in a clean Windows desktop with usbip-win2 and a gamepad observer"]
fn sdl_active_player() {
    assert!(paths().is_empty());
    let player = plugin_layer(Mode::Sdl);
    let path = attach(&player, 133);
    read_x(&path, 133);
    let mut rumbles = 0;
    for step in 0..100 {
        send(&player, 133 + step % 2);
        rumbles += count_rumbles(&player, 200);
        assert_eq!(paths().as_slice(), std::slice::from_ref(&path));
    }
    read_x(&path, 134);
    eprintln!("Active player received {rumbles} nonzero rumble reports");
    drop(player);
    wait_for(|| paths().is_empty(), "active player cleanup");
}

#[test]
#[ignore = "start in a second clean Windows desktop during sdl_active_player"]
fn sdl_joining_player() {
    assert!(paths().is_empty());
    let player = plugin_layer(Mode::Sdl);
    for _ in 0..4 {
        let path = attach(&player, 122);
        read_x(&path, 122);
        assert_eq!(
            count_rumbles(&player, 900),
            0,
            "unexpected rumble on joining pad"
        );
        player.submit(state(0, 0)).unwrap().wait().unwrap();
        wait_for(|| !paths().contains(&path), "joining player unplug");
        thread::sleep(Duration::from_millis(500));
    }
    drop(player);
    wait_for(|| paths().is_empty(), "joining player cleanup");
}

fn count_rumbles(player: &InputLayer, duration_ms: u64) -> usize {
    // Poll more frequently than a short pulse. The feedback queue keeps
    // only the latest motor setting, including a subsequent stop command.
    let deadline = Instant::now() + Duration::from_millis(duration_ms);
    let mut count = 0;
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
        for msg in player.poll_feedback().unwrap().wait().unwrap() {
            if matches!(msg.effect, GamepadEffect::Rumble { low, high } if low != 0 || high != 0) {
                count += 1;
            }
        }
    }
    count
}

// Start the active player before creating the local RDP child. Both clients
// send pad 0. Query the unmodified system XInput API in each desktop.
#[allow(unsafe_code)]
fn xinput() -> [Option<i16>; 4] {
    use windows_sys::Win32::{
        Foundation::ERROR_DEVICE_NOT_CONNECTED,
        UI::Input::XboxController::{XINPUT_STATE, XInputGetState},
    };
    std::array::from_fn(|index| {
        let mut state = XINPUT_STATE::default();
        // SAFETY: the output record lives for the synchronous XInput call.
        match unsafe { XInputGetState(index as u32, &mut state) } {
            0 => Some(state.Gamepad.sThumbRX),
            ERROR_DEVICE_NOT_CONNECTED => None,
            error => panic!("XInputGetState({index}) failed with {error}"),
        }
    })
}

fn vhf_player() -> InputLayer {
    assert!(vhf_available());
    InputLayer::start_with_context(Logger::stderr(MODULE_ID), move |ctx| {
        Ok(wrap(Multiuser::vhf(), &ctx, Desktop(None)))
    })
    .unwrap()
}

fn move_stick(player: &InputLayer, marker: i16, slot: Option<usize>) -> usize {
    player
        .submit(InputEvent::GamepadAxis {
            pad: 0,
            usage: 0x33,
            value: marker,
        })
        .unwrap()
        .wait()
        .unwrap();
    let index = if let Some(index) = slot {
        thread::sleep(Duration::from_millis(100));
        index
    } else {
        // Give a handheld time to switch modes before opening the first
        // XInput handle. Record competing controllers even on a failing run.
        thread::sleep(Duration::from_millis(1200));
        let start = Instant::now();
        loop {
            let slots = xinput();
            if let Some(index) = slots.iter().position(|value| *value == Some(marker)) {
                eprintln!("VHF marker {marker} on XInput {index}, slots {slots:?}");
                break index;
            }
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "Missing VHF marker {marker}, slots {slots:?}"
            );
            thread::sleep(Duration::from_millis(25));
        }
    };
    for _ in 0..10 {
        thread::sleep(Duration::from_millis(15));
        let slots = xinput();
        assert_eq!(
            slots[index],
            Some(marker),
            "VHF assignment changed, slots {slots:?}"
        );
        assert!(
            slots.iter().skip(index + 1).all(Option::is_none),
            "Extra controller, slots {slots:?}"
        );
    }
    index
}

#[test]
#[ignore = "run elevated in a clean Windows console with Vibeshine VHF before the RDP child"]
fn vhf_active_player() {
    let player = vhf_player();
    let index = move_stick(&player, 1152, None);
    let start = Instant::now();
    let mut count = 0;
    while start.elapsed() < Duration::from_secs(45) {
        move_stick(&player, 1664 + 256 * (count % 2), Some(index));
        count += 1;
    }
    eprintln!("Console verified {count} changes on XInput {index}");
    drop(player);
    // Keep the observer alive for the entire join even if another device
    // already occupied index zero. A stable second slot still fails.
    assert_eq!(
        index, 0,
        "Another controller occupied the console's first slot"
    );
}

#[test]
#[ignore = "run elevated in a clean RDP child while vhf_active_player is running"]
fn vhf_joining_player() {
    let player = vhf_player();
    let baseline = xinput();
    eprintln!("Child before attachment {baseline:?}");
    let mut indices = Vec::new();
    for cycle in 1..=2 {
        let index = move_stick(&player, -2048, None);
        indices.push(index);
        for step in 0..10 {
            move_stick(&player, -2560 - 256 * (step % 2), Some(index));
        }
        player.submit(state(0, 0)).unwrap().wait().unwrap();
        wait_for(|| xinput()[index].is_none(), "VHF removal");
        eprintln!("Child cycle {cycle} verified XInput {index} and unplug");
        thread::sleep(Duration::from_millis(650));
    }
    assert_eq!(
        indices,
        [0, 0],
        "Another controller occupied the child's first slot"
    );
    assert_eq!(baseline, [None; 4]);
    assert_eq!(xinput(), [None; 4]);
}
