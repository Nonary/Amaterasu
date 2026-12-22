//! Opt-in compatibility tests against a separately compiled Moonlight stack.
//! Use a disposable desktop. The decoder reads the first picture from disk.
use super::*;
use std::{
    path::PathBuf,
    process::{Child, Command},
    time::Instant,
};

pub(super) struct Receiver {
    process: Child,
    picture: PathBuf,
}

impl Receiver {
    pub(super) fn start(db: &Database, reply: &str, key: &str, kind: &str, mode: &str) -> Self {
        let picture = db.0.with_extension(format!("{key}.h264"));
        assert!(!picture.exists());
        let oracle = std::env::var_os("VIBESHINE_TEST_MOONLIGHT_CODEC_ORACLE").unwrap();
        let minimum = if kind == "desktop-stop" { "2" } else { "1" };
        let url = field(reply, "sessionUrl0");
        let process = Command::new(oracle)
            .args([url, mode, key, kind, "sdr", "1", minimum])
            .arg(&picture)
            .spawn()
            .unwrap();
        let mut receiver = Self { process, picture };
        let deadline = Instant::now() + Duration::from_secs(14);
        while !receiver.picture.metadata().is_ok_and(|m| m.len() != 0) {
            assert!(
                receiver.process.try_wait().unwrap().is_none() && Instant::now() < deadline,
                "Moonlight did not receive the startup picture"
            );
            thread::sleep(Duration::from_millis(10));
        }
        receiver
    }

    pub(super) fn decode(mut self, width: usize, height: usize) -> Vec<u8> {
        assert!(
            self.process.wait().unwrap().success(),
            "Moonlight connection did not finish gracefully"
        );
        let ffmpeg = std::env::var_os("VIBESHINE_TEST_FFMPEG").unwrap();
        let decoded = Command::new(ffmpeg)
            .args(["-v", "error", "-f", "h264", "-i"])
            .arg(&self.picture)
            .args([
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "pipe:1",
            ])
            .output()
            .unwrap();
        assert!(
            decoded.status.success(),
            "{}",
            String::from_utf8_lossy(&decoded.stderr)
        );
        assert_eq!(decoded.stdout.len(), width * height * 3);
        decoded.stdout
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        if matches!(self.process.try_wait(), Ok(None)) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
        let _ = std::fs::remove_file(&self.picture);
    }
}

pub(super) fn software(s: &Service, audio: bool) {
    s.pairing
        .config
        .save(
            &json!({
                "encoder":"software", "sw_preset":"ultrafast", "stream_audio":audio,
                "pyrowave":false, "hevc_mode":1, "av1_mode":1,
                "virtual_display_mode": "disabled",
            }),
            false,
            None,
        )
        .unwrap();
}

#[test]
#[ignore = "requires a disposable desktop, software H.264, Moonlight Common C receiver and FFmpeg"]
fn remote_input_reaches_an_independent_receiver_without_a_display() {
    let db = Database::new();
    let s = service(&db);
    let device = Device::new();
    s.pairing.host.trust(&device.cert, None).unwrap();
    settings(&s, json!({"input_only":true}));
    software(&s, true);
    let list = tls(&s, &device, &format!("/applist?{ARTEMIS}"));
    assert!(list.contains(compat::INPUT_UUID));
    let session = s.server.handler.sessions.as_ref().unwrap();
    let other = Device::new();
    s.pairing.host.trust(&other.cert, None).unwrap();
    // A clipboard-only desktop client has no native input. On Linux this
    // must also work without a /dev/uinput device. Exercise Windows desktop
    // input with both independent keyboard and pointer providers instead.
    #[cfg(target_os = "linux")]
    let access = compat::LIST | compat::LAUNCH;
    #[cfg(windows)]
    let access = compat::NATIVE;
    policy(&s, &device, access | compat::WRITE_TEXT);
    policy(&s, &other, access | compat::READ_TEXT);
    let start = |device: &Device, appid: i64, key: &str, kind: &str, mode: &str| {
        let reply = tls(
            &s,
            device,
            &format!(
                "/launch?{ARTEMIS}&appid={}&appuuid={}&mode=640x480x59940&scaleFactor=100&virtualDisplay=0&localAudioPlayMode=0&rikey={}&rikeyid=7",
                appid,
                compat::INPUT_UUID,
                key.repeat(16)
            ),
        );
        assert_eq!(field(&reply, "gamesession"), "1", "{reply}");
        let receiver = Receiver::start(&db, &reply, key, kind, mode);
        assert!(session.connected(&device.cert).is_some());
        receiver
    };
    // An Artemis .art shortcut provides a UUID and uses -1 for the absent ID.
    let first = start(&device, -1, "81", "remote-stop", "640x480x60");
    // The second receiver advertises 2x the display refresh, like Artemis Warp.
    let second = start(
        &other,
        compat::INPUT.into(),
        "82",
        "remote-input",
        "640x480x120",
    );
    assert!(write(&s, &device, b"hello from the first client").starts_with("HTTP/1.1 200"));
    assert!(tls(&s, &other, CLIP).ends_with("\r\n\r\nhello from the first client"));
    assert!(s.pairing.disconnect(&device.cert));
    assert!(session.connected(&other.cert).is_some());
    for receiver in [first, second] {
        assert!(receiver.decode(640, 480).iter().all(|c| *c <= 3));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while session.current_app().is_some() {
        assert!(
            Instant::now() < deadline,
            "Remote Input must not retain the desktop"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let events = s.audit.snapshot().unwrap();
    let enforced: Vec<_> = events
        .iter()
        .filter(|entry| matches!(entry.decision, Decision::Reject | Decision::Terminate))
        .collect();
    assert_eq!(enforced.len(), 1);
    assert_eq!(enforced[0].decision, Decision::Terminate);
    assert_eq!(
        enforced[0].condition.reason,
        ReasonCode::AuthorizationDenied
    );
}

#[cfg(windows)]
#[test]
#[ignore = "requires a disposable non-black Windows desktop, H.264, Moonlight Common C and FFmpeg"]
fn shared_desktop_reaches_two_independent_receivers_and_resumes() {
    let db = Database::new();
    let s = service(&db);
    software(&s, false);
    let owner = Device::new();
    let guest = Device::new();
    for device in [&owner, &guest] {
        s.pairing.host.trust(&device.cert, None).unwrap();
    }
    policy(&s, &guest, compat::VIEW);
    let session = s.server.handler.sessions.as_ref().unwrap();
    let start = |device: &Device, key: &str, verb: &str, mode: &str, prefs: &str| {
        let reply = tls(
            &s,
            device,
            &format!(
                "/{verb}?{ARTEMIS}&appid=1&appuuid={}&mode={mode}&{prefs}&rikey={}&rikeyid=7",
                compat::DESKTOP_UUID,
                key.repeat(16)
            ),
        );
        let ack = if verb == "launch" {
            "gamesession"
        } else {
            "resume"
        };
        assert_eq!(field(&reply, ack), "1", "{reply}");
        let receiver = Receiver::start(&db, &reply, key, "desktop-stop", mode);
        assert!(session.connected(&device.cert).is_some());
        receiver
    };
    let original = "scaleFactor=200&virtualDisplay=0&localAudioPlayMode=0";
    let different = "scaleFactor=100&virtualDisplay=1&localAudioPlayMode=1";
    let primary = start(&owner, "81", "launch", "640x360x60", original);
    let viewer = start(&guest, "82", "resume", "960x540x60", different);
    assert!(session.connected(&owner.cert).is_some());
    // Withdrawing the original device's access must not invalidate the
    // independently authorized viewer's capture or connection.
    policy(&s, &owner, compat::LIST);
    let picture = primary.decode(640, 360);
    assert!(
        picture.iter().any(|c| *c > 32),
        "expected the visible test desktop"
    );
    assert!(session.connected(&guest.cert).is_some());
    assert_eq!(session.current_app(), Some(1));
    policy(&s, &owner, compat::NATIVE);
    let resumed = start(&owner, "83", "resume", "800x450x60", original);
    assert!(session.connected(&guest.cert).is_some());
    assert!(s.pairing.disconnect(&guest.cert));
    let picture = viewer.decode(960, 540);
    assert!(picture.iter().any(|c| *c > 32));
    assert!(session.connected(&owner.cert).is_some());
    assert!(s.pairing.disconnect(&owner.cert));
    let picture = resumed.decode(800, 450);
    assert!(picture.iter().any(|c| *c > 32));
    assert_eq!(field(&tls(&s, &owner, "/cancel"), "cancel"), "1");
    assert!(session.current_app().is_none());
    let enforced: Vec<_> = s
        .audit
        .snapshot()
        .unwrap()
        .into_iter()
        .filter(|entry| matches!(entry.decision, Decision::Reject | Decision::Terminate))
        .collect();
    assert_eq!(enforced.len(), 3);
    for event in enforced {
        assert_eq!(event.decision, Decision::Terminate);
        assert_eq!(event.condition.reason, ReasonCode::AuthorizationDenied);
    }
}
