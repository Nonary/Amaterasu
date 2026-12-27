//! The default Pairing deliberately has no client dialect installed.
use super::*;
use serde_json::json;
use std::time::Instant;
use vibeshine_remote_sessions::Control;
use vibeshine_sdk::client::{self as api, Protocol};

const KEYS: &str = "rikey=81818181818181818181818181818181&rikeyid=7&localAudioPlayMode=0";

fn get(s: &Service, device: &Device, path: &str) -> String {
    https(&s.server, &s.pairing.host.cert, Some(device), path)
}

fn launch(s: &Service, device: &Device, id: u32) -> String {
    get(
        s,
        device,
        &format!("/launch?appid={id}&mode=1280x720x60&{KEYS}"),
    )
}

fn start(s: &Service, device: &Device, id: u32) {
    let reply = launch(s, device, id);
    assert!(reply.contains("<gamesession>1</gamesession>"), "{reply}");
    assert!(field(&reply, "sessionUrl0").starts_with("rtspenc://"));
}

fn control(s: &Service, device: &Device, action: Control) -> String {
    let reply = launch(s, device, action.id());
    assert!(reply.contains("status_code=\"410\""), "{reply}");
    assert_eq!(field(&reply, "gamesession"), "0");
    assert!(!reply.contains("sessionUrl0"));
    reply
}

fn refused(s: &Service, reply: &str, reason: ReasonCode) {
    assert!(reply.contains(reason.as_str()), "{reply}");
    let audit = field(reply, "audit_id").parse::<u64>().unwrap();
    assert!(
        s.audit
            .snapshot()
            .unwrap()
            .iter()
            .any(|event| event.id.get() == audit
                && event.condition.reason == reason
                && event.decision == Decision::Reject)
    );
}

fn fixture(db: &Database) -> (Service, Device, Device) {
    let mut s = Service::open(db);
    s.enable_streaming();
    let a = Device::new();
    let b = Device::new();
    for client in [&a, &b] {
        s.pairing.host.trust(&client.cert, None).unwrap();
    }
    (s, a, b)
}

// Tests of launch, resume and cancellation policy need a display that can
// actually be owned. macOS can own the physical desktop only.
fn display_for_controls() -> u32 {
    if cfg!(target_os = "macos") {
        1
    } else {
        Control::Monitor.id()
    }
}

fn close_display(s: &Service, device: &Device) {
    if cfg!(target_os = "macos") {
        assert_eq!(field(&get(s, device, "/cancel"), "cancel"), "1");
    } else {
        control(s, device, Control::DisconnectMonitor);
    }
}

#[cfg(target_os = "macos")]
fn unavailable_monitor(s: &Service, reply: &str) {
    refused(s, reply, ReasonCode::StreamTargetUnavailable);
    assert_eq!(field(reply, "gamesession"), "0");
    assert!(!reply.contains("sessionUrl0"));
}

#[test]
fn native_catalog_assets_and_cached_ids_work_without_a_primary_protocol() {
    let db = Database::new();
    let (s, a, b) = fixture(&db);
    let list = get(&s, &a, "/applist");
    assert!(list.contains("<AppTitle>Desktop</AppTitle>"));
    for action in [Control::Monitor, Control::Input] {
        let visible = action != Control::Monitor || !cfg!(target_os = "macos");
        assert_eq!(
            list.contains(&format!("<AppTitle>{}</AppTitle>", action.entry().name)),
            visible,
            "{list}"
        );
        assert_eq!(list.contains(&action.uuid()), visible, "{list}");
        assert_eq!(
            list.contains(&format!("<ID>{}</ID>", action.id())),
            visible,
            "{list}"
        );
        // A legacy cover URL can still be cached even for a hidden action.
        let request = format!(
            "GET /appasset?appid={} HTTP/1.1\r\nHost: localhost\r\n\r\n",
            action.id()
        );
        let reply = thread::scope(|scope| {
            let serving = scope.spawn(|| s.server.serve_https().unwrap());
            let reply = request_tls(
                s.server.https_addr(),
                &s.pairing.host.cert,
                Some(&a),
                request.as_bytes(),
            );
            serving.join().unwrap();
            reply
        });
        let split = reply.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let cover = image::load_from_memory(&reply[split + 4..]).unwrap();
        assert_eq!((cover.width(), cover.height()), (600, 800));
    }
    let reply = get(
        &s,
        &a,
        &format!(
            "/launch?appid={}&appuuid={}&mode=1280x720x60&{KEYS}",
            Control::Input.id(),
            Control::Monitor.uuid()
        ),
    );
    refused(&s, &reply, ReasonCode::HttpInvalidRequest);
    start(&s, &a, 2147483606);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let input = sessions.connect_fixture();
    assert!(sessions.connected(&a.cert).unwrap().input_only);
    assert!(get(&s, &a, "/applist").contains("Disconnect Input"));
    refused(
        &s,
        &launch(&s, &a, Control::DisconnectMonitor.id()),
        ReasonCode::StreamTargetUnavailable,
    );
    assert!(s.pairing.connected(&a.cert));
    assert!(!get(&s, &b, "/applist").contains("Disconnect Input"));
    assert_eq!(field(&get(&s, &b, "/serverinfo"), "currentgame"), "0");
    control(&s, &b, Control::DisconnectInput);
    assert!(s.pairing.connected(&a.cert));
    let retry = get(
        &s,
        &a,
        &format!(
            "/launch?appuuid={}&mode=1280x720x60&{KEYS}",
            Control::Input.uuid().to_uppercase()
        ),
    );
    assert_eq!(field(&retry, "gamesession"), "1");
    let replacement = sessions.connect_fixture();
    drop(input);
    assert!(s.pairing.connected(&a.cert));
    control(&s, &a, Control::DisconnectInput);
    assert!(!s.pairing.connected(&a.cert));
    drop(replacement);
    assert_eq!(sessions.current_app(), None);
}

#[test]
fn hidden_tiles_reject_cached_launches_but_keep_existing_owners_in_control() {
    let db = Database::new();
    let (s, a, b) = fixture(&db);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    start(&s, &a, Control::Input.id());
    let input = sessions.connect_fixture();
    start(&s, &b, display_for_controls());
    sessions.connect_fixture().pause();
    for (key, _) in Control::SYSTEM_APPS {
        s.pairing
            .host
            .records
            .put(
                &format!("{}{key}", crate::catalog_store::REMOVED_SYSTEM_APPS),
                b"1",
            )
            .unwrap();
    }
    let list = get(&s, &a, "/applist");
    assert!(list.contains("Remote Input") && list.contains("Disconnect Input"));
    let list = get(&s, &b, "/applist");
    assert!(!list.contains("Remote Monitor"));
    assert_eq!(
        list.contains("Disconnect Monitor"),
        !cfg!(target_os = "macos")
    );
    if cfg!(target_os = "macos") {
        // The primary owner resumes through the ordinary Desktop path.
        assert_eq!(field(&get(&s, &b, "/serverinfo"), "currentgame"), "1");
        assert_eq!(
            field(&get(&s, &b, &format!("/resume?{KEYS}")), "resume"),
            "1"
        );
    } else {
        assert!(list.contains("Resume"));
        start(&s, &b, Control::Resume.id());
    }
    sessions.connect_fixture().pause();
    close_display(&s, &b);
    control(&s, &a, Control::DisconnectInput);
    drop(input);
    for control in [Control::Monitor, Control::Input] {
        assert!(!get(&s, &a, "/applist").contains(&control.uuid()));
        refused(
            &s,
            &launch(&s, &a, control.id() + 100),
            ReasonCode::StreamTargetUnavailable,
        );
    }
    assert_eq!(field(&launch(&s, &a, 1), "gamesession"), "1");
}

#[cfg(target_os = "macos")]
#[test]
fn macos_cached_private_screens_cannot_replace_or_borrow_a_visible_desktop() {
    use crate::client::routes::Connection;

    let db = Database::new();
    let (s, owner, other) = fixture(&db);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let usage = || sessions.display_usage(&s.pairing.config.snapshot().unwrap().value);
    let desktop = get(
        &s,
        &owner,
        &format!("/launch?appid=1&virtualDisplay=0&mode=1280x720x60&{KEYS}"),
    );
    assert_eq!(field(&desktop, "gamesession"), "1", "{desktop}");
    let game = sessions.connect_fixture();
    assert!(!game.reused_display);
    let original = game.session();
    assert!(original.remote.is_none() && !original.input_only && original.source.is_none());
    for device in [&other, &owner] {
        for id in [Control::Monitor.id(), 2147483515, 2147483605] {
            unavailable_monitor(&s, &launch(&s, device, id));
        }
        let by_uuid = format!(
            "/launch?appuuid={}&mode=1280x720x60&{KEYS}",
            Control::Monitor.uuid()
        );
        unavailable_monitor(&s, &get(&s, device, &by_uuid));
        assert!(original.live());
        assert_eq!(sessions.current_app(), Some(1));
        assert_eq!(usage().used, 0);
        assert!(usage().clients.is_empty());
    }
    assert!(!s.pairing.connected(&other.cert));
    game.pause();
    start(&s, &owner, Control::Resume.id());
    let resumed = sessions.connect_fixture();
    assert!(resumed.reused_display);
    let current = sessions.connected(&owner.cert).unwrap();
    assert!(current.live() && !original.live());
    assert_ne!(current.handle(), original.handle());
    assert_eq!(current.input_member(), original.input_member());
    assert!(current.remote.is_none() && !current.input_only && current.source.is_none());
    assert_eq!(sessions.current_app(), Some(1));
    resumed.pause();
    close_display(&s, &owner);
    assert_eq!(sessions.current_app(), None);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_hidden_monitor_profiles_cannot_fall_back_to_the_real_desktop_after_edits() {
    let db = Database::new();
    let (s, owner, _) = fixture(&db);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let store = crate::catalog_store::CatalogStore::new(s.pairing.host.database.clone());
    let uuid = "f1a171c5-66eb-4cc1-8d15-9f8d20680845";
    let id = crate::catalog_store::moonlight_app_id(uuid);
    for mute in [true, false] {
        store
            .update(None, |_| {
                Ok(vec![json!({
                    "name": "Work screen", "uuid": uuid, "remote-monitor-profile": true,
                    "cmd": "unused", "virtual-display-mode": "disabled",
                    "config-overrides": {"remote_monitor_mute_audio": mute}
                })])
            })
            .unwrap();
        let list = get(&s, &owner, "/applist");
        assert!(!list.contains("Work screen") && !list.contains(uuid));
        unavailable_monitor(&s, &launch(&s, &owner, id));
        let uri = format!("/launch?appid=-1&appuuid={uuid}&mode=1280x720x60&{KEYS}");
        unavailable_monitor(&s, &get(&s, &owner, &uri));
        assert_eq!(sessions.current_app(), None);
    }
    store.update(None, |_| Ok(Vec::new())).unwrap();
    let stale = format!("/resume?appid={id}&pairedSessionApp={id}&{KEYS}");
    refused(
        &s,
        &get(&s, &owner, &stale),
        ReasonCode::StreamTargetUnavailable,
    );
    start(&s, &owner, 1);
    assert!(sessions.connect_fixture().session().remote.is_none());
}

#[cfg(target_os = "macos")]
#[test]
fn macos_operator_disconnect_and_revocation_retire_only_the_callers_input() {
    let db = Database::new();
    let (s, a, b) = fixture(&db);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    start(&s, &b, Control::Input.id());
    let peer = sessions.connect_fixture();
    start(&s, &a, Control::Input.id());
    let first = sessions.connect_fixture();
    let disconnected = first.session();
    assert!(s.pairing.disconnect(&a.cert));
    assert!(!disconnected.live());
    drop(first);
    assert!(!get(&s, &a, "/applist").contains("Disconnect Input"));
    start(&s, &a, Control::Input.id());
    let active = sessions.connect_fixture();
    let before = active.session();
    s.pairing.forget(&a.cert).unwrap();
    assert!(!before.live());
    drop(active);
    s.pairing.host.trust(&a.cert, None).unwrap();
    assert!(!get(&s, &a, "/applist").contains("Disconnect Input"));
    assert!(peer.session().live());
    control(&s, &b, Control::DisconnectInput);
    assert!(!s.pairing.connected(&b.cert));
}

#[cfg(target_os = "macos")]
#[test]
fn macos_existing_game_and_remote_input_obey_disabled_devices_independently() {
    use crate::client::access::{CONTROLLER, Grants, KEYBOARD, MOUSE, PEN, TOUCH, VIEW};
    let db = Database::new();
    let (s, owner, _) = fixture(&db);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    s.pairing
        .config
        .save(
            &json!({
                "keyboard":false, "mouse":false, "controller":false, "native_pen_touch":true
            }),
            false,
            None,
        )
        .unwrap();
    start(&s, &owner, 1);
    let game = sessions.connect_fixture();
    let primary = game.session();
    start(&s, &owner, Control::Input.id());
    let input = sessions.connect_fixture();
    let remote = input.session();
    assert!(remote.input_only && remote.remote.is_some());
    assert_ne!(primary.input_member(), remote.input_member());
    let denied = KEYBOARD | MOUSE | CONTROLLER | TOUCH | PEN;
    for client in [&primary, &remote] {
        assert!(client.live() && client.can_view());
        assert!(!client.grants().allows(denied));
        client.update(Grants(VIEW | denied | crate::client::access::LAUNCH));
        assert!(!client.grants().uses_input_provider());
        assert!(!client.direct_allowed(MOUSE));
    }
    control(&s, &owner, Control::DisconnectInput);
    drop(input);
    assert!(!remote.live() && primary.live());
    assert_eq!(sessions.current_app(), Some(1));
    game.pause();
    close_display(&s, &owner);
    assert_eq!(sessions.current_app(), None);
}

#[cfg(not(target_os = "macos"))]
#[test]
fn independent_screens_resume_before_allocating_and_do_not_replace_a_game() {
    let db = Database::new();
    let (s, owner, other) = fixture(&db);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let usage = || sessions.display_usage(&s.pairing.config.snapshot().unwrap().value);
    let id = data_encoding::HEXLOWER.encode(&crate::moonlight::certificate_id(&other.cert));
    start(&s, &owner, 1);
    let game = sessions.connect_fixture();
    start(&s, &other, 2147483515);
    assert_eq!(usage().clients[&id].starting, 1);
    let first = sessions.connect_fixture();
    let first_monitor = *sessions
        .connected(&other.cert)
        .unwrap()
        .remote_monitor()
        .unwrap();
    assert_eq!(first_monitor.slot, 0);
    assert_eq!(field(&get(&s, &other, "/serverinfo"), "currentgame"), "0");
    assert_eq!(field(&get(&s, &owner, "/serverinfo"), "currentgame"), "1");
    start(&s, &other, Control::Monitor.id());
    let second = sessions.connect_fixture();
    first.pause();
    let second_monitor = *sessions
        .connected(&other.cert)
        .unwrap()
        .remote_monitor()
        .unwrap();
    assert_eq!(second_monitor.slot, 1);
    assert_eq!(usage().clients[&id].streaming, 1);
    assert_eq!(usage().clients[&id].retained, 1);
    #[cfg(target_os = "linux")]
    assert_ne!(first_monitor.source, second_monitor.source);
    s.pairing
        .config
        .save(&json!({"virtual_display_max_clients":1}), false, None)
        .unwrap();
    let list = get(&s, &other, "/applist");
    assert_eq!(usage().max, 1);
    assert!(
        list.contains("Disconnect Monitor") && list.contains("Resume") && list.contains("Desktop")
    );
    assert!(list.find("Disconnect Monitor").unwrap() < list.find("Desktop").unwrap());
    assert!(!list.contains("Remote Input"));
    refused(
        &s,
        &launch(&s, &other, Control::Input.id()),
        ReasonCode::StreamCapacityExhausted,
    );
    refused(
        &s,
        &get(&s, &other, "/cancel"),
        ReasonCode::AuthorizationDenied,
    );
    // A failed resume never consumes a retained monitor.
    let malformed = get(
        &s,
        &other,
        "/launch?appid=2147483501&mode=1280x720x60&rikey=bad",
    );
    refused(&s, &malformed, ReasonCode::HttpInvalidRequest);
    start(&s, &other, Control::Resume.id());
    let resumed = sessions.connect_fixture();
    second.pause();
    assert_eq!(
        *sessions
            .connected(&other.cert)
            .unwrap()
            .remote_monitor()
            .unwrap(),
        first_monitor
    );
    refused(
        &s,
        &launch(&s, &owner, Control::Monitor.id()),
        ReasonCode::StreamCapacityExhausted,
    );
    control(&s, &owner, Control::DisconnectMonitor);
    assert!(s.pairing.connected(&other.cert));
    control(&s, &other, Control::DisconnectMonitor);
    resumed.pause();
    assert!(!get(&s, &other, "/applist").contains("Disconnect Monitor"));
    assert!(s.pairing.connected(&owner.cert));
    assert_eq!(sessions.current_app(), Some(1));
    game.pause();
    assert_eq!(field(&get(&s, &owner, "/cancel"), "cancel"), "1");
}

#[cfg(not(target_os = "macos"))]
#[test]
fn monitor_profiles_pin_mute_and_ownership_across_edits_and_disconnects() {
    let db = Database::new();
    let (s, a, b) = fixture(&db);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let store = crate::catalog_store::CatalogStore::new(s.pairing.host.database.clone());
    let uuid = "f1a171c5-66eb-4cc1-8d15-9f8d20680845";
    let id = crate::catalog_store::moonlight_app_id(uuid);
    store
        .update(None, |_| {
            Ok(vec![json!({
                "name":"Work screen","uuid":uuid,"remote-monitor-profile":true,
                "cmd":"unused","virtual-display-mode":"disabled","display-output":"not-a-monitor",
                "config-overrides":{"remote_monitor_mute_audio":true}
            })])
        })
        .unwrap();
    let list = get(&s, &a, "/applist");
    assert!(list.contains("Work screen") && list.contains(uuid));
    let stale_uuid = "ea95c623-72f9-4f6f-bc06-135a6191ff46";
    refused(
        &s,
        &get(
            &s,
            &a,
            &format!("/launch?appid={id}&appuuid={stale_uuid}&mode=1280x720x60&{KEYS}"),
        ),
        ReasonCode::StreamTargetUnavailable,
    );
    let reply = get(
        &s,
        &a,
        &format!("/launch?appid=-1&appuuid={uuid}&mode=1280x720x60&{KEYS}"),
    );
    assert_eq!(field(&reply, "gamesession"), "1", "{reply}");
    let first = sessions.connect_fixture();
    let monitor = *sessions
        .connected(&a.cert)
        .unwrap()
        .remote_monitor()
        .unwrap();
    assert!(monitor.policy.mute);
    first.pause();
    let reply = get(
        &s,
        &a,
        &format!("/resume?appid={id}&pairedSessionApp={id}&{KEYS}"),
    );
    assert_eq!(field(&reply, "resume"), "1", "{reply}");
    sessions.connect_fixture().pause();
    store.update(None, |_| Ok(Vec::new())).unwrap();
    let resume = format!("/resume?appid=-1&appuuid={uuid}&pairedSessionApp={id}&{KEYS}");
    refused(
        &s,
        &get(&s, &b, &format!("/resume?appid={id}&appuuid={uuid}&{KEYS}")),
        ReasonCode::StreamTargetUnavailable,
    );
    refused(
        &s,
        &get(&s, &a, &format!("/resume?appid=1&appuuid={uuid}&{KEYS}")),
        ReasonCode::HttpInvalidRequest,
    );
    assert_eq!(field(&get(&s, &a, &resume), "resume"), "1");
    let held = sessions.connect_fixture();
    assert!(held.reused_display);
    assert_eq!(
        sessions.connected(&a.cert).unwrap().remote_monitor(),
        Some(&monitor)
    );
    held.pause();
    refused(
        &s,
        &launch(&s, &a, Control::Monitor.id()),
        ReasonCode::StreamCapacityExhausted,
    );
    start(&s, &a, Control::Resume.id());
    let resumed = sessions.connect_fixture();
    assert_eq!(
        *sessions
            .connected(&a.cert)
            .unwrap()
            .remote_monitor()
            .unwrap(),
        monitor
    );
    resumed.pause();
    assert!(get(&s, &a, "/applist").contains("Disconnect Monitor"));
    assert!(!get(&s, &b, "/applist").contains("Disconnect Monitor"));
    control(&s, &a, Control::DisconnectMonitor);
    s.pairing
        .config
        .save(
            &json!({"remote_monitor_disconnect_on_stream_end":true}),
            false,
            None,
        )
        .unwrap();
    start(&s, &a, Control::Monitor.id());
    sessions.connect_fixture().pause();
    assert!(!get(&s, &a, "/applist").contains("Disconnect Monitor"));
    s.pairing
        .config
        .save(
            &json!({"remote_monitor_disconnect_on_stream_end":false,
        "remote_monitor_disconnect_on_client_disconnect":true}),
            false,
            None,
        )
        .unwrap();
    start(&s, &a, Control::Monitor.id());
    let last = sessions.connect_fixture();
    assert!(s.pairing.disconnect(&a.cert));
    last.pause();
    assert!(!get(&s, &a, "/applist").contains("Disconnect Monitor"));
}

#[test]
fn confirmed_terminate_is_bound_to_the_caller_and_game_and_leaves_input_alive() {
    let db = Database::new();
    let (s, a, b) = fixture(&db);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    start(&s, &a, 1);
    let first = sessions.connect_fixture();
    start(&s, &b, Control::Input.id());
    let input = sessions.connect_fixture();
    assert!(control(&s, &b, Control::Terminate).contains("60 seconds"));
    assert!(s.pairing.connected(&a.cert));
    first.pause();
    assert_eq!(field(&get(&s, &a, "/cancel"), "cancel"), "1");
    assert!(s.pairing.connected(&b.cert));
    start(&s, &a, 1);
    let second = sessions.connect_fixture();
    assert!(control(&s, &b, Control::Terminate).contains("60 seconds"));
    assert!(s.pairing.connected(&a.cert));
    second.pause();
    assert!(control(&s, &b, Control::Terminate).contains("Active stream terminated"));
    assert_eq!(sessions.current_app(), None);
    assert!(s.pairing.connected(&b.cert));
    control(&s, &b, Control::DisconnectInput);
    drop(input);
}

struct Restricted(&'static [&'static str]);
impl Protocol for Restricted {
    fn manifest(&self) -> api::Manifest {
        use vibeshine_sdk::settings::{Field, FieldKind, Schema};
        let mut m = api::Manifest::default();
        m.device.schema = Some(
            Schema::from_fields(
                "Device test",
                [Field::new(
                    "enabled",
                    "Allow",
                    FieldKind::Boolean { default: false },
                )],
            )
            .unwrap(),
        );
        m.device.rules = self
            .0
            .iter()
            .map(|op| api::Rule {
                operation: (*op).into(),
                field: "enabled".into(),
                require: api::Check::Equals(true.into()),
            })
            .collect();
        m
    }
}

#[test]
fn input_checks_the_effective_operation_even_for_a_cached_id() {
    let db = Database::new();
    let mut s = Service::configure(&db, |p| {
        p.with_client_extension("test.no-input", Restricted(&[api::operations::INPUT]))
            .unwrap()
    });
    s.enable_streaming();
    let a = Device::new();
    s.pairing.host.trust(&a.cert, None).unwrap();
    let reply = launch(&s, &a, Control::Input.id());
    refused(&s, &reply, ReasonCode::AuthorizationDenied);
    start(&s, &a, display_for_controls());
    s.server
        .handler
        .sessions
        .as_ref()
        .unwrap()
        .connect_fixture()
        .pause();
    close_display(&s, &a);
}

#[cfg(target_os = "linux")]
mod worker_playback;

fn receiver_service(db: &Database, disposable: bool) -> Service {
    configure_receiver(db, disposable, |p| p)
}

fn configure_receiver(
    db: &Database,
    disposable: bool,
    configure: impl FnOnce(Pairing) -> Pairing,
) -> Service {
    let mut s = Service::configure(db, |p| {
        let denied: &'static [&str] = if disposable {
            &[
                api::operations::CONTROLLER,
                api::operations::TOUCH,
                api::operations::PEN,
            ]
        } else {
            &[
                api::operations::KEYBOARD,
                api::operations::MOUSE,
                api::operations::CONTROLLER,
                api::operations::TOUCH,
                api::operations::PEN,
            ]
        };
        configure(
            p.with_client_extension("test.no-devices", Restricted(denied))
                .unwrap(),
        )
    });
    s.enable_streaming();
    s
}

#[test]
#[ignore = "requires a Moonlight Common C receiver and FFmpeg"]
fn vibeshine_input_delivers_continuous_black_video_without_a_desktop() {
    // Opt-in loopback qualification of the real host recorder. Run this
    // fixture alone because the SDK installs one collector per process.
    if let Some(dir) = std::env::var_os("VIBESHINE_TEST_VIDEO_TRACE_DIR") {
        crate::logging::diagnostics::Diagnostics::start(std::path::Path::new(&dir)).unwrap();
    }
    let db = Database::new();
    // Only the opt-in private Windows desktop checks injected events. The
    // ordinary video test never grants any local device access.
    let disposable =
        cfg!(windows) && std::env::var("VIBESHINE_TEST_PRIVATE_DESKTOP").as_deref() == Ok("1");
    let s = receiver_service(&db, disposable);
    let pixels = receive_input_video(&s, &db, disposable, |_| {});
    assert!(pixels.iter().all(|v| *v <= 3));
}

fn receive_input_video(
    s: &Service,
    db: &Database,
    disposable: bool,
    observe: impl FnOnce(Duration),
) -> Vec<u8> {
    use std::process::Command;
    s.pairing
        .config
        .save(
            &json!({"encoder":"software","sw_preset":"ultrafast","stream_audio":true}),
            false,
            None,
        )
        .unwrap();
    let device = Device::new();
    s.pairing.host.trust(&device.cert, None).unwrap();
    let reply = get(
        s,
        &device,
        &format!(
            "/launch?appid={}&mode=640x480x60&{KEYS}",
            Control::Input.id()
        ),
    );
    assert!(reply.contains("<gamesession>1</gamesession>"), "{reply}");
    let path = db.0.with_extension("input.h264");
    let start = Instant::now();
    let process = Command::new(std::env::var_os("VIBESHINE_TEST_MOONLIGHT_CODEC_ORACLE").unwrap())
        .args([
            field(&reply, "sessionUrl0"),
            "640x480x60",
            "81",
            if disposable {
                "vibeshine-input-keys"
            } else {
                "vibeshine-input"
            },
            "sdr",
            "1",
            "2",
        ])
        .arg(&path)
        .spawn()
        .unwrap();
    let mut receiver = ActiveReceiver {
        device,
        process,
        path,
    };
    receiver.first_picture();
    observe(start.elapsed());
    receiver.stopped();
    let decoded =
        Command::new(std::env::var_os("VIBESHINE_TEST_FFMPEG").unwrap_or_else(|| "ffmpeg".into()))
            .args(["-v", "error", "-xerror", "-f", "h264", "-i"])
            .arg(&receiver.path)
            .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"])
            .output()
            .unwrap();
    assert!(
        decoded.status.success(),
        "{}",
        String::from_utf8_lossy(&decoded.stderr)
    );
    const FRAME_BYTES: usize = 640 * 480 * 3;
    assert_eq!(decoded.stdout.len() % FRAME_BYTES, 0);
    let frames = decoded.stdout.len() / FRAME_BYTES;
    assert!((10..=150).contains(&frames), "{frames} frames");
    assert_eq!(
        s.server.handler.sessions.as_ref().unwrap().current_app(),
        None
    );
    decoded.stdout
}

struct ActiveReceiver {
    device: Device,
    process: std::process::Child,
    path: PathBuf,
}

impl ActiveReceiver {
    fn start(s: &Service, db: &Database, key: &str, app: u32) -> Self {
        use std::process::{Command, Stdio};
        let device = Device::new();
        s.pairing.host.trust(&device.cert, None).unwrap();
        let launch = get(
            s,
            &device,
            &format!(
                "/launch?appid={app}&mode=320x240x60&rikey={}&rikeyid=7&localAudioPlayMode=0",
                key.repeat(16)
            ),
        );
        assert!(launch.contains("sessionUrl0"), "{launch}");
        let path = db.0.with_extension(format!("{key}.h264"));
        let input = app == Control::Input.id();
        let process =
            Command::new(std::env::var_os("VIBESHINE_TEST_MOONLIGHT_CODEC_ORACLE").unwrap())
                .args([
                    field(&launch, "sessionUrl0"),
                    "320x240x60",
                    key,
                    if input {
                        "vibeshine-input-stop"
                    } else {
                        "desktop-stop"
                    },
                    "sdr",
                    "1",
                    "1",
                ])
                .arg(&path)
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
        let mut receiver = Self {
            device,
            process,
            path,
        };
        if input {
            let mut ready = [0; 1];
            receiver
                .process
                .stdout
                .take()
                .unwrap()
                .read_exact(&mut ready)
                .unwrap();
            assert_eq!(&ready, b"R");
        } else {
            receiver.first_picture();
        }
        assert!(s.pairing.connected(&receiver.device.cert));
        receiver
    }

    fn first_picture(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !self.path.metadata().is_ok_and(|m| m.len() > 0) {
            assert!(
                self.process.try_wait().unwrap().is_none() && Instant::now() < deadline,
                "the receiver did not deliver its first picture"
            );
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn more_pictures(&self) {
        let size = || self.path.metadata().unwrap().len();
        let before = size();
        let deadline = Instant::now() + Duration::from_secs(3);
        while size() == before {
            assert!(
                Instant::now() < deadline,
                "the other stream stopped producing pictures"
            );
            thread::sleep(Duration::from_millis(15));
        }
    }

    fn stopped(&mut self) {
        assert!(self.process.wait().unwrap().success());
    }

    #[cfg(windows)]
    fn decode(mut self) -> Vec<u8> {
        self.stopped();
        let decoded =
            std::process::Command::new(std::env::var_os("VIBESHINE_TEST_FFMPEG").unwrap())
                .args(["-v", "error", "-xerror", "-f", "h264", "-i"])
                .arg(&self.path)
                .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"])
                .output()
                .unwrap();
        assert!(
            decoded.status.success(),
            "{}",
            String::from_utf8_lossy(&decoded.stderr)
        );
        assert!(!decoded.stdout.is_empty());
        assert_eq!(decoded.stdout.len() % (320 * 240 * 3), 0);
        decoded.stdout
    }
}

impl Drop for ActiveReceiver {
    fn drop(&mut self) {
        if matches!(self.process.try_wait(), Ok(None)) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

fn independent_receivers(db: &Database) -> Service {
    let s = receiver_service(db, false);
    s.pairing
        .config
        .save(
            &json!({"encoder":"software","sw_preset":"ultrafast","stream_audio":false, "virtual_display_mode":"disabled", "pyrowave":false}),
            false,
            None,
        )
        .unwrap();
    s
}

#[test]
#[ignore = "requires two Moonlight Common C receivers"]
fn disconnect_input_closes_only_its_own_receiver() {
    let db = Database::new();
    let s = independent_receivers(&db);
    let mut first = ActiveReceiver::start(&s, &db, "31", Control::Input.id());
    let mut second = ActiveReceiver::start(&s, &db, "32", Control::Input.id());
    control(&s, &first.device, Control::DisconnectInput);
    first.stopped();
    assert!(!s.pairing.connected(&first.device.cert));
    assert!(s.pairing.connected(&second.device.cert));
    second.more_pictures();
    assert!(s.pairing.disconnect(&second.device.cert));
    second.stopped();
    let stops: Vec<_> = s
        .audit
        .snapshot()
        .unwrap()
        .into_iter()
        .filter(|e| {
            e.decision == Decision::Terminate
                && e.condition.reason == ReasonCode::AuthorizationDenied
        })
        .collect();
    assert_eq!(stops.len(), 2);
    assert_ne!(stops[0].target, stops[1].target);
}

#[cfg(windows)]
#[test]
#[ignore = "requires a disposable nonblack Windows desktop, two Moonlight receivers and FFmpeg"]
fn terminating_a_visible_game_keeps_remote_input_black_and_connected() {
    assert_eq!(
        std::env::var("VIBESHINE_TEST_PRIVATE_DESKTOP").as_deref(),
        Ok("1")
    );
    let db = Database::new();
    let s = independent_receivers(&db);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let input = ActiveReceiver::start(&s, &db, "33", Control::Input.id());
    let game = ActiveReceiver::start(&s, &db, "34", 1);
    input.more_pictures();
    assert_eq!(sessions.current_app(), Some(1));
    control(&s, &game.device, Control::Terminate);
    let desktop = game.decode();
    assert!(
        desktop.iter().any(|c| *c > 32),
        "the disposable desktop must be visible"
    );
    assert_eq!(sessions.current_app(), None);
    assert!(s.pairing.connected(&input.device.cert));
    input.more_pictures();
    control(&s, &input.device, Control::DisconnectInput);
    let blank = input.decode();
    assert!(blank.len() >= 12 * 320 * 240 * 3);
    assert!(
        blank.iter().all(|c| *c <= 3),
        "a Remote Input frame contained desktop content"
    );
}

#[test]
fn monitor_play_requires_an_owned_output_and_keeps_the_other_client_available() {
    let db = Database::new();
    let (s, a, b) = fixture(&db);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    // No virtual display can be created here. The ordinary physical preference
    // and a client-supplied virtualDisplay=0 cannot authorize desktop capture.
    s.pairing
        .config
        .save(
            &json!({"dd_use_sunshine_virtual_display_driver":false,
            "virtual_display_mode":"disabled", "stream_audio":false}),
            false,
            None,
        )
        .unwrap();
    #[cfg(target_os = "linux")]
    {
        let settings = s.pairing.plugin_settings();
        let catalog = serde_json::to_value(settings.catalog().unwrap()).unwrap();
        for (module, key, value) in [
            (vibeshine_display_engine::MODULE_ID, "manage", json!(false)),
            ("vibeshine.virtual-screen", "card", json!((1 << 20) - 1)),
        ] {
            let revision = catalog
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["id"] == module)
                .unwrap()["revision"]
                .as_u64()
                .unwrap();
            settings
                .save(module, revision, [(key.into(), value)].into())
                .unwrap();
        }
    }
    start(&s, &b, Control::Input.id());
    let independent = sessions.connect_fixture();
    let launch = get(
        &s,
        &a,
        &format!(
            "/launch?appid={}&virtualDisplay=0&mode=640x480x60&{KEYS}",
            Control::Monitor.id()
        ),
    );
    // A platform with no private displays can reject before opening RTSP.
    #[cfg(target_os = "macos")]
    unavailable_monitor(&s, &launch);
    #[cfg(not(target_os = "macos"))]
    {
        let reply = encrypted_h264_play(&launch, &[0x81; 16]);
        assert!(reply.starts_with("RTSP/1.0 503"), "{reply}");
        let id: u64 = reply
            .lines()
            .find_map(|line| line.strip_prefix("X-Vibeshine-Audit-ID: "))
            .unwrap()
            .parse()
            .unwrap();
        let events = s.audit.snapshot().unwrap();
        let refusal = events.iter().find(|e| e.id.get() == id).unwrap();
        assert_eq!(refusal.target.kind(), TargetKind::Request);
        assert_eq!(refusal.decision, Decision::Reject);
        assert!(reply.contains(&format!(
            "X-Vibeshine-Reason: {}",
            refusal.condition.reason.as_str()
        )));
        #[cfg(windows)]
        assert_eq!(refusal.condition.reason, ReasonCode::CaptureNoViableBackend);
        #[cfg(target_os = "linux")]
        {
            assert_eq!(
                refusal.condition.reason,
                ReasonCode::StreamPreparationDeadlineExceeded
            );
            assert!(events.iter().any(|e| e.target == refusal.target
                && e.decision == Decision::NeedsEvidence
                && e.condition.reason == ReasonCode::CaptureNoViableBackend));
        }
    }
    assert!(!get(&s, &a, "/applist").contains("Disconnect Monitor"));
    assert!(s.pairing.connected(&b.cert));
    start(&s, &a, Control::Input.id());
    let recovered = sessions.connect_fixture();
    assert!(s.pairing.connected(&a.cert) && s.pairing.connected(&b.cert));
    drop((independent, recovered));
}

#[test]
fn cached_game_copy_resumes_only_the_listed_game_without_owning_it() {
    let db = Database::new();
    let (s, owner, viewer) = fixture(&db);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let id = 1 ^ 0x4000_0000;
    start(&s, &owner, 1);
    let primary = sessions.connect_fixture();
    let by_uuid = format!(
        "/launch?appuuid={}&mode=640x480x60&{KEYS}",
        Control::RunningGame.uuid()
    );
    refused(
        &s,
        &get(&s, &viewer, &by_uuid),
        ReasonCode::StreamTargetUnavailable,
    );
    // Either copy on a secondary client's page must join the same game.
    start(&s, &viewer, 1);
    let original = sessions.connect_fixture();
    assert!(original.reused_display);
    assert!(sessions.connected(&viewer.cert).unwrap().source.is_some());
    original.pause();
    assert_eq!(sessions.current_app(), Some(1));
    let list = get(&s, &viewer, "/applist");
    assert!(list.contains(&format!("<ID>{id}</ID>")) && list.contains("     Desktop"));
    let position = |title: &str| list.find(&format!("<AppTitle>{title}</AppTitle>")).unwrap();
    assert!(position("     Desktop") < position("  Resume"));
    assert!(position(" Terminate") < position("Desktop"));
    assert!(position("Desktop") < position("   Remote Input"));
    assert!(list.contains(&Control::RunningGame.uuid()));
    assert!(!get(&s, &owner, "/applist").contains(&Control::RunningGame.uuid()));
    refused(
        &s,
        &get(
            &s,
            &owner,
            &format!("/cancel?appuuid={}", Control::Input.uuid()),
        ),
        ReasonCode::StreamTargetUnavailable,
    );
    refused(
        &s,
        &get(
            &s,
            &owner,
            "/cancel?appuuid=ea95c623-72f9-4f6f-bc06-135a6191ff46",
        ),
        ReasonCode::StreamTargetUnavailable,
    );
    assert!(s.pairing.connected(&owner.cert));
    let uri = format!(
        "/launch?appuuid={}&appid={id}&mode=640x480x60&{KEYS}",
        Control::RunningGame.uuid()
    );
    assert_eq!(field(&get(&s, &viewer, &uri), "gamesession"), "1");
    let joined = sessions.connect_fixture();
    let guest = sessions.connected(&viewer.cert).unwrap();
    assert!(guest.source.is_some() && !guest.input_only && guest.remote.is_none());
    joined.pause();
    assert_eq!(field(&get(&s, &viewer, &by_uuid), "gamesession"), "1");
    sessions.connect_fixture().pause();
    primary.pause();
    assert_eq!(field(&get(&s, &owner, "/cancel"), "cancel"), "1");
    assert!(guest.source_retired());
    // An unrelated later launch must not be resumable with this stale tile.
    let store = crate::catalog_store::CatalogStore::new(s.pairing.host.database.clone());
    store
        .update(None, |_| {
            Ok(vec![
                json!({"name":"Next","uuid":"another","cmd":"fixture-only"}),
            ])
        })
        .unwrap();
    start(
        &s,
        &owner,
        crate::catalog_store::moonlight_app_id("another"),
    );
    let next = sessions.connect_fixture();
    refused(
        &s,
        &launch(&s, &viewer, id),
        ReasonCode::StreamCapacityExhausted,
    );
    refused(&s, &get(&s, &viewer, &uri), ReasonCode::HttpInvalidRequest);
    refused(
        &s,
        &get(&s, &viewer, &by_uuid),
        ReasonCode::StreamTargetUnavailable,
    );
    refused(
        &s,
        &launch(&s, &viewer, Control::RunningGame.id()),
        ReasonCode::StreamTargetUnavailable,
    );
    assert!(s.pairing.connected(&owner.cert));
    drop(next);
}

#[cfg(not(target_os = "macos"))]
#[test]
fn pending_operator_disconnect_and_revocation_cannot_restore_retired_screens() {
    let db = Database::new();
    let (s, a, b) = fixture(&db);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    s.pairing
        .config
        .save(
            &json!({"remote_monitor_disconnect_on_client_disconnect":true}),
            false,
            None,
        )
        .unwrap();
    start(&s, &a, Control::Monitor.id());
    sessions.connect_fixture().pause();
    let reply = get(&s, &a, &format!("/resume?{KEYS}"));
    assert_eq!(field(&reply, "resume"), "1", "{reply}");
    assert!(s.pairing.disconnect(&a.cert));
    assert!(!get(&s, &a, "/applist").contains("Disconnect Monitor"));
    start(&s, &b, Control::Monitor.id());
    let peer = sessions.connect_fixture();
    start(&s, &a, Control::Monitor.id());
    let active = sessions.connect_fixture();
    start(&s, &a, Control::Monitor.id());
    sessions.connect_fixture().pause();
    s.pairing.forget(&a.cert).unwrap();
    active.pause();
    s.pairing.host.trust(&a.cert, None).unwrap();
    assert!(!get(&s, &a, "/applist").contains("Disconnect Monitor"));
    assert!(s.pairing.connected(&b.cert));
    peer.pause();
    assert!(s.pairing.disconnect(&b.cert));
    assert!(!get(&s, &b, "/applist").contains("Disconnect Monitor"));
}

#[test]
fn resume_and_cancel_require_the_actual_operation_even_via_launch_tiles() {
    let db = Database::new();
    let mut s = Service::configure(&db, |p| {
        p.with_client_extension(
            "test.protected",
            Restricted(&[api::operations::RESUME, api::operations::CANCEL]),
        )
        .unwrap()
    });
    s.enable_streaming();
    let a = Device::new();
    s.pairing.host.trust(&a.cert, None).unwrap();
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    start(&s, &a, display_for_controls());
    sessions.connect_fixture().pause();
    let list = get(&s, &a, "/applist");
    assert!(!list.contains("Disconnect Monitor") && !list.contains("Resume"));
    refused(
        &s,
        &launch(&s, &a, Control::Resume.id()),
        ReasonCode::AuthorizationDenied,
    );
    #[cfg(not(target_os = "macos"))]
    for id in [Control::Monitor.id(), Control::DisconnectMonitor.id()] {
        refused(&s, &launch(&s, &a, id), ReasonCode::AuthorizationDenied);
    }
    #[cfg(target_os = "macos")]
    {
        assert!(!list.contains(&Control::Terminate.uuid()));
        refused(
            &s,
            &launch(&s, &a, Control::Terminate.id()),
            ReasonCode::AuthorizationDenied,
        );
        refused(&s, &get(&s, &a, "/cancel"), ReasonCode::AuthorizationDenied);
        assert_eq!(sessions.current_app(), Some(1));
    }
    refused(
        &s,
        &get(&s, &a, &format!("/resume?{KEYS}")),
        ReasonCode::AuthorizationDenied,
    );
    s.pairing.forget(&a.cert).unwrap();
}

#[test]
fn legacy_protocol_switch_does_not_replace_vibeshine_input_or_monitor() {
    let db = Database::new();
    let mut s = Service::configure(&db, super::apollo::install);
    s.enable_streaming();
    super::apollo::configure_plugin(&s.pairing, json!({"mode":"enabled","input_only":true}));
    let a = Device::new();
    s.pairing.host.trust(&a.cert, None).unwrap();
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let list = get(&s, &a, "/applist");
    assert!(list.contains(&Control::Input.uuid()), "{list}");
    assert_eq!(
        list.contains(&Control::Monitor.uuid()),
        !cfg!(target_os = "macos"),
        "{list}"
    );
    assert_eq!(list.matches("<AppTitle>Remote Input</AppTitle>").count(), 1);
    start(&s, &a, Control::Input.id());
    let input = sessions.connect_fixture();
    let session = sessions.connected(&a.cert).unwrap();
    assert!(session.input_only && session.remote.is_some());
    assert!(session.environment.is_empty() && !session.client_commands);
    control(&s, &a, Control::DisconnectInput);
    drop(input);
    #[cfg(target_os = "macos")]
    {
        unavailable_monitor(&s, &launch(&s, &a, Control::Monitor.id()));
        assert!(!s.pairing.connected(&a.cert));
    }
    #[cfg(not(target_os = "macos"))]
    {
        start(&s, &a, Control::Monitor.id());
        let screen = sessions.connect_fixture();
        let session = sessions.connected(&a.cert).unwrap();
        assert!(session.remote_monitor().is_some());
        assert_eq!(session.plan.as_ref().unwrap().virtual_display, Some(true));
        assert!(session.environment.is_empty() && !session.client_commands);
        screen.pause();
        control(&s, &a, Control::DisconnectMonitor);
    }
}

#[test]
fn invalid_monitor_profiles_are_never_treated_as_executable_apps() {
    let db = Database::new();
    let (s, a, _) = fixture(&db);
    let store = crate::catalog_store::CatalogStore::new(s.pairing.host.database.clone());
    let uuid = "c2f1b9cc-f3b8-499e-aac6-63673ab12e11";
    let reserved = Control::Monitor.uuid().to_uppercase();
    let nil = "00000000-0000-0000-0000-000000000000";
    store.update(None, |_| Ok(vec![
        json!({"name":"Reserved","uuid":reserved,"remote-monitor-profile":true,"cmd":"unused"}),
        json!({"name":"Missing","remote-monitor-profile":true}),
        json!({"name":"  remote INPUT","uuid":"stale-input","cmd":"fixture-only"}),
        json!({"name":"REMOTE MONITOR","uuid":"stale-monitor","cmd":"fixture-only"}),
        json!({"name":"Terminate","uuid":"stale-close","cmd":"fixture-only"}),
        json!({"name":"Nil","uuid":nil,"remote-monitor-profile":true}),
        json!({"name":"Conflicting","uuid":uuid,"remote-monitor-profile":true}),
        json!({"name":"Ordinary","uuid":uuid.to_uppercase(),"cmd":"fixture-only"})
    ])).unwrap();
    let list = get(&s, &a, "/applist");
    assert!(list.contains("Ordinary"));
    assert_eq!(list.contains("Remote Monitor"), !cfg!(target_os = "macos"));
    assert!(list.contains("<ArtVersion>remote-session-v6</ArtVersion>"));
    for title in ["  remote INPUT", "REMOTE MONITOR", "Terminate"] {
        assert!(!list.contains(&format!("<AppTitle>{title}</AppTitle>")));
    }
    for name in ["Reserved", "Missing", "Nil", "Conflicting"] {
        assert!(!list.contains(name), "{list}");
    }
    for bad in [&reserved[..], nil, uuid] {
        refused(
            &s,
            &launch(&s, &a, crate::catalog_store::moonlight_app_id(bad)),
            ReasonCode::StreamTargetUnavailable,
        );
    }
    #[cfg(target_os = "macos")]
    unavailable_monitor(&s, &launch(&s, &a, Control::Monitor.id()));
    #[cfg(not(target_os = "macos"))]
    {
        start(&s, &a, Control::Monitor.id());
        s.server
            .handler
            .sessions
            .as_ref()
            .unwrap()
            .connect_fixture()
            .pause();
        control(&s, &a, Control::DisconnectMonitor);
    }
}

#[test]
fn replacement_requires_a_second_request_for_the_same_app_and_caller() {
    let db = Database::new();
    let (s, a, b) = fixture(&db);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let store = crate::catalog_store::CatalogStore::new(s.pairing.host.database.clone());
    store
        .update(None, |_| {
            Ok(vec![
                json!({"uuid":"one","name":"One","cmd":"fixture-only"}),
                json!({"uuid":"two","name":"Two","cmd":"fixture-only"}),
            ])
        })
        .unwrap();
    let one = crate::catalog_store::moonlight_app_id("one");
    let two = crate::catalog_store::moonlight_app_id("two");
    start(&s, &a, 1);
    sessions.connect_fixture().pause();
    for (client, id) in [(&b, one), (&a, one), (&b, two)] {
        let reply = launch(&s, client, id);
        assert!(
            reply.contains("60 seconds") && !reply.contains("sessionUrl0"),
            "{reply}"
        );
        assert_eq!(sessions.current_app(), Some(1));
    }
    // Entering a different role clears this caller's pending confirmation.
    start(&s, &b, Control::Input.id());
    let input = sessions.connect_fixture();
    control(&s, &b, Control::DisconnectInput);
    drop(input);
    assert!(launch(&s, &b, two).contains("60 seconds"));
    assert_eq!(sessions.current_app(), Some(1));
    start(&s, &b, two);
    sessions.connect_fixture().pause();
    assert_eq!(sessions.current_app(), Some(two));
    start(&s, &b, Control::Input.id());
    let input = sessions.connect_fixture();
    refused(
        &s,
        &launch(&s, &a, one),
        ReasonCode::StreamCapacityExhausted,
    );
    assert_eq!(sessions.current_app(), Some(two));
    control(&s, &b, Control::DisconnectInput);
    drop(input);
    s.pairing
        .config
        .save(
            &json!({"remote_monitor_confirm_app_replacement":false}),
            false,
            None,
        )
        .unwrap();
    start(&s, &a, one);
    sessions.connect_fixture().pause();
    assert_eq!(sessions.current_app(), Some(one));
    s.pairing
        .config
        .save(
            &json!({"remote_monitor_terminate_on_first_request":true}),
            false,
            None,
        )
        .unwrap();
    assert!(control(&s, &b, Control::Terminate).contains("Active stream terminated"));
    assert_eq!(sessions.current_app(), None);
}

#[test]
fn replacing_live_game_checks_preparation_before_retiring_the_current_owner() {
    let db = Database::new();
    let (s, a, b) = fixture(&db);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let store = crate::catalog_store::CatalogStore::new(s.pairing.host.database.clone());
    store
        .update(None, |_| {
            Ok(vec![
                json!({"uuid":"next","name":"Next","cmd":"fixture-only"}),
            ])
        })
        .unwrap();
    let id = crate::catalog_store::moonlight_app_id("next");
    start(&s, &a, 1);
    let game = sessions.connect_fixture();
    let primary = sessions.connected(&a.cert).unwrap();
    s.pairing
        .config
        .save(
            &json!({
                "remote_monitor_confirm_app_replacement":false,
                "global_prep_cmd":[{"do":"unused","elevated":true}]
            }),
            false,
            None,
        )
        .unwrap();
    let server = &s.server;
    thread::scope(|scope| {
        let serving = scope.spawn(|| server.serve_https());
        let response = exchange_tls(
            server.https_addr(),
            &s.pairing.host.cert,
            Some(&b),
            &format!("/launch?appid={id}&mode=1280x720x60&{KEYS}"),
        );
        let error = serving.join().unwrap().unwrap_err();
        let reason = ReasonCode::StreamPrerequisiteUnavailable;
        refused(&s, &response, reason);
        let denial = &error
            .downcast_ref::<crate::http::RefusedRequest>()
            .unwrap()
            .denial;
        assert!(
            matches!(denial, vibeshine_sdk::network::NetworkError::Denied{reason: code, audit_id}
            if *code == reason.as_str() && audit_id.to_string() == field(&response,"audit_id"))
        );
    });
    assert!(primary.live());
    assert_eq!(sessions.current_app(), Some(1));

    s.pairing
        .config
        .save(&json!({"global_prep_cmd":[]}), false, None)
        .unwrap();
    thread::scope(|scope| {
        scope.spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(4);
            while primary.live() {
                assert!(
                    Instant::now() < deadline,
                    "the original owner did not receive cancellation"
                );
                thread::sleep(Duration::from_millis(2));
            }
            drop(game);
        });
        start(&s, &b, id);
    });
    let next = sessions.connect_fixture();
    assert_eq!(sessions.current_app(), Some(id));
    assert!(!s.pairing.connected(&a.cert) && s.pairing.connected(&b.cert));
    drop(next);
}

#[test]
fn replacement_never_bypasses_cancellation_policy_or_invalid_keys() {
    let db = Database::new();
    let mut s = Service::configure(&db, |p| {
        p.with_client_extension("test.no-cancel", Restricted(&[api::operations::CANCEL]))
            .unwrap()
    });
    s.enable_streaming();
    let a = Device::new();
    s.pairing.host.trust(&a.cert, None).unwrap();
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let store = crate::catalog_store::CatalogStore::new(s.pairing.host.database.clone());
    store
        .update(None, |_| {
            Ok(vec![
                json!({"uuid":"current","name":"Original","cmd":"fixture-only"}),
                json!({"uuid":"next","name":"Next","cmd":"fixture-only"}),
            ])
        })
        .unwrap();
    let original = crate::catalog_store::moonlight_app_id("current");
    let id = crate::catalog_store::moonlight_app_id("next");
    s.pairing
        .config
        .save(
            &json!({"remote_monitor_confirm_app_replacement":false}),
            false,
            None,
        )
        .unwrap();
    start(&s, &a, original);
    sessions.connect_fixture().pause();
    refused(
        &s,
        &get(
            &s,
            &a,
            &format!("/launch?appid={id}&mode=1280x720x60&rikey=bad"),
        ),
        ReasonCode::HttpInvalidRequest,
    );
    refused(&s, &launch(&s, &a, id), ReasonCode::AuthorizationDenied);
    assert_eq!(sessions.current_app(), Some(original));
    // Selecting the configured copy is a resume and does not terminate it.
    start(&s, &a, original);
    sessions.connect_fixture().pause();
    assert_eq!(sessions.current_app(), Some(original));
}

#[cfg(windows)]
#[test]
fn only_an_automatic_game_can_fall_back_at_the_screen_limit() {
    let db = Database::new();
    let (s, a, b) = fixture(&db);
    s.pairing
        .config
        .save(&json!({"virtual_display_max_clients":1}), false, None)
        .unwrap();
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    start(&s, &a, Control::Monitor.id());
    sessions.connect_fixture().pause();
    refused(
        &s,
        &launch(&s, &b, Control::Monitor.id()),
        ReasonCode::StreamCapacityExhausted,
    );
    refused(
        &s,
        &get(
            &s,
            &b,
            &format!("/launch?appid=1&mode=640x480x60&virtualDisplay=1&{KEYS}"),
        ),
        ReasonCode::StreamCapacityExhausted,
    );
    start(&s, &b, 1);
    let game = sessions.connect_fixture();
    assert!(!game.reused_display);
    assert!(get(&s, &a, "/applist").contains("Disconnect Monitor"));
}

#[cfg(not(target_os = "macos"))]
#[test]
fn game_and_first_monitor_share_one_lease_but_release_their_roles_independently() {
    let db = Database::new();
    let (s, a, b) = fixture(&db);
    s.pairing
        .config
        .save(&json!({"virtual_display_max_clients":1}), false, None)
        .unwrap();
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let game_uri = format!("/launch?appid=1&mode=640x480x60&virtualDisplay=1&{KEYS}");
    start(&s, &a, Control::Monitor.id());
    let first = sessions.connect_fixture();
    assert!(!first.reused_display);
    let first_session = sessions.connected(&a.cert).unwrap();
    let monitor = *first_session.remote_monitor().unwrap();
    first.pause();
    refused(
        &s,
        &get(&s, &b, &game_uri),
        ReasonCode::StreamCapacityExhausted,
    );
    assert_eq!(field(&get(&s, &a, &game_uri), "gamesession"), "1");
    let game = sessions.connect_fixture();
    assert!(game.reused_display);
    let usage = || sessions.display_usage(&s.pairing.config.snapshot().unwrap().value);
    assert_eq!(usage().used, 1);
    let id = data_encoding::HEXLOWER.encode(&crate::moonlight::certificate_id(&a.cert));
    assert_eq!(usage().clients[&id].streaming, 1);
    assert_eq!(usage().clients[&id].retained, 0);
    let primary = sessions.connected(&a.cert).unwrap();
    assert!(primary.source.is_none() && primary.remote.is_none());
    #[cfg(windows)]
    {
        assert_ne!(primary.input_member(), first_session.input_member());
        assert_eq!(
            primary.monitor().unwrap().display_id,
            first_session.monitor().unwrap().display_id
        );
    }
    control(&s, &a, Control::DisconnectMonitor);
    assert!(s.pairing.connected(&a.cert));
    start(&s, &a, Control::Monitor.id());
    let second = sessions.connect_fixture();
    assert!(second.reused_display);
    assert_eq!(usage().used, 1);
    assert_eq!(usage().clients[&id].streaming, 1);
    refused(
        &s,
        &launch(&s, &a, Control::Monitor.id()),
        ReasonCode::StreamCapacityExhausted,
    );
    game.pause();
    assert_eq!(field(&get(&s, &a, "/cancel"), "cancel"), "1");
    let extension = sessions.connected(&a.cert).unwrap();
    assert_eq!(extension.remote_monitor(), Some(&monitor));
    assert!(extension.source.is_none() && extension.live());
    second.pause();
    assert!(get(&s, &a, "/applist").contains("Disconnect Monitor"));
    control(&s, &a, Control::DisconnectMonitor);
    assert_eq!(usage().used, 0);
    assert_eq!(field(&get(&s, &b, &game_uri), "gamesession"), "1");
    let unrelated = sessions.connect_fixture();
    assert!(!unrelated.reused_display);
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires the built console, Playwright and Chromium"]
fn profile_in_browser() {
    let db = Database::new();
    let (s, device, other) = fixture(&db);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    start(&s, &other, Control::Monitor.id());
    let first = sessions.connect_fixture();
    start(&s, &other, Control::Monitor.id());
    let second = sessions.connect_fixture();
    first.pause();
    let web = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web");
    let assets = std::env::var_os("VIBESHINE_WEB_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| web.join("dist"));
    let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    let mut grants = PluginNetworkGrants::default();
    grants.allow_tcp_listen(bind, [bind.ip()]);
    let network = NetworkHost::new(s.audit.clone(), Arc::new(StderrEmergencyLog))
        .plugin_network("remote-profile-test", grants);
    let admin = AdminService::start(
        s.pairing.clone(),
        Arc::new(TestVault::default()),
        &network,
        bind,
        &assets,
        s.server.http_addr().port(),
    )
    .unwrap();
    let result = std::process::Command::new(web.join("node_modules/.bin/playwright"))
        .args([
            "test",
            "remote-sessions.spec.ts",
            "--reporter=line",
            "--output",
        ])
        .arg(db.0.with_extension("playwright"))
        .current_dir(&web)
        .env(
            "VIBESHINE_REMOTE_TEST_URL",
            format!("https://{}", admin.local_addr()),
        )
        .status()
        .unwrap();
    assert!(result.success());
    second.pause();
    control(&s, &other, Control::DisconnectMonitor);
    let list = get(&s, &device, "/applist");
    assert!(list.contains("Work screen"), "{list}");
    assert!(!list.contains(&Control::Monitor.uuid()));
    assert!(list.contains(&Control::Input.uuid()));
    refused(
        &s,
        &launch(&s, &device, Control::Monitor.id()),
        ReasonCode::StreamTargetUnavailable,
    );
    let store = crate::catalog_store::CatalogStore::new(s.pairing.host.database.clone());
    let record = &store.snapshot().unwrap().value[0];
    let id = crate::catalog_store::moonlight_app_id(record["uuid"].as_str().unwrap());
    start(&s, &device, id);
    let monitor = sessions.connect_fixture();
    let session = sessions.connected(&device.cert).unwrap();
    let policy = session.remote_monitor().unwrap().policy;
    assert!(policy.mute && policy.release_on_disconnect && !policy.release_on_end);
    monitor.pause();
    control(&s, &device, Control::DisconnectMonitor);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires an explicitly selected vacant Vibeshine connector and a running compositor"]
fn live_private_connector() {
    use std::process::{Command, Stdio};
    use vibeshine_remote_sessions::Slot;
    // Pin both the machine-specific card and the expected first free output.
    // A changed layout or another owner must stop this test before PLAY.
    let target = std::env::var("VIBESHINE_TEST_REMOTE_MONITOR").expect("expected cardN-Virtual-M");
    let (card, connector) = target
        .strip_prefix("card")
        .unwrap()
        .split_once("-Virtual-")
        .unwrap();
    let card: u32 = card.parse().unwrap();
    let connector: u32 = connector.parse().unwrap();
    assert!((1..=8).contains(&connector));
    let source = crate::capture::VirtualScreenSource {
        card: Some(card),
        connector,
    };
    let status = format!("/sys/class/drm/card{card}-Virtual-{connector}/status");
    let connector_state = || std::fs::read_to_string(&status).unwrap().trim().to_owned();
    assert_eq!(connector_state(), "disconnected");
    let receiver = std::env::var_os("VIBESHINE_TEST_MOONLIGHT_CODEC_ORACLE").unwrap();
    let db = Database::new();
    let s = receiver_service(&db, false);
    let device = Device::new();
    s.pairing.host.trust(&device.cert, None).unwrap();
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    s.pairing
        .config
        .save(
            &json!({
                "stream_audio":false, "remote_monitor_mute_audio":true,
                "dd_hdr_option":"disabled", "virtual_display_max_clients":1
            }),
            false,
            None,
        )
        .unwrap();
    let settings = s.pairing.plugin_settings();
    for (module, values) in [
        (
            "vibeshine.virtual-screen",
            [
                ("card", json!(card)),
                ("connector", json!(if connector == 1 { 8 } else { 1 })),
            ],
        ),
        (
            vibeshine_display_engine::MODULE_ID,
            [("manage", json!(true)), ("exclusive", json!(false))],
        ),
    ] {
        let catalog = serde_json::to_value(settings.catalog().unwrap()).unwrap();
        let revision = catalog
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == module)
            .unwrap()["revision"]
            .as_u64()
            .unwrap();
        settings
            .save(
                module,
                revision,
                values.into_iter().map(|(k, v)| (k.into(), v)).collect(),
            )
            .unwrap();
    }
    let wait = |condition: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !condition() {
            assert!(
                Instant::now() < deadline,
                "monitor did not reach the expected state"
            );
            thread::sleep(Duration::from_millis(50));
        }
    };
    for (method, key) in [("launch", "81"), ("resume", "82")] {
        let xml = get(
            &s,
            &device,
            &format!(
                "/{method}?appid={}&mode=1280x720x60&virtualDisplay=0&rikey={}&rikeyid=7&localAudioPlayMode=0",
                Control::Monitor.id(),
                key.repeat(16)
            ),
        );
        assert!(xml.contains("sessionUrl0"), "{xml}");
        assert_eq!(
            sessions.first_monitor_source(&device.cert),
            Some((Slot::Starting, source))
        );
        assert_eq!(
            connector_state(),
            if method == "resume" {
                "connected"
            } else {
                "disconnected"
            }
        );
        let output = Command::new(&receiver)
            .args([
                field(&xml, "sessionUrl0"),
                "1280x720x60",
                key,
                "vibeshine-monitor",
                "sdr",
                "1",
                "1",
                "-",
            ])
            .stderr(Stdio::inherit())
            .output()
            .unwrap();
        assert!(output.status.success());
        let mut decoder = Command::new(
            std::env::var_os("VIBESHINE_TEST_FFMPEG").unwrap_or_else(|| "ffmpeg".into()),
        )
        .args([
            "-v",
            "error",
            "-xerror",
            "-abort_on",
            "empty_output",
            "-f",
            "h264",
            "-i",
            "pipe:0",
            "-frames:v",
            "1",
            "-f",
            "framecrc",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
        decoder
            .stdin
            .take()
            .unwrap()
            .write_all(&output.stdout)
            .unwrap();
        let decoded = decoder.wait_with_output().unwrap();
        assert!(
            decoded.status.success()
                && String::from_utf8_lossy(&decoded.stdout).contains("1280x720")
        );
        wait(&|| sessions.first_monitor_source(&device.cert) == Some((Slot::Retained, source)));
        assert_eq!(connector_state(), "connected");
        // Independently check the real compositor state while the same
        // display is retained. An owned connector can still shadow a peer.
        let report = Command::new("/usr/bin/kscreen-doctor")
            .arg("--json")
            .output()
            .unwrap();
        assert!(report.status.success());
        let layout: serde_json::Value = serde_json::from_slice(&report.stdout).unwrap();
        let active: Vec<_> = layout["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|o| o["connected"] == true && o["enabled"] == true)
            .collect();
        let name = format!("Virtual-{connector}");
        let screen = active.iter().copied().find(|o| o["name"] == name).unwrap();
        assert_eq!(screen["replicationSource"], 0);
        let x = screen["pos"]["x"].as_i64().unwrap();
        let y = screen["pos"]["y"].as_i64().unwrap();
        for peer in active.iter().filter(|o| o["name"] != name) {
            let edge = |axis: &str, dimension: &str| {
                peer["pos"][axis].as_i64().unwrap()
                    + (peer["size"][dimension].as_f64().unwrap() / peer["scale"].as_f64().unwrap())
                        .ceil() as i64
            };
            assert!(screen["priority"].as_u64().unwrap() > 1);
            assert_ne!(peer["replicationSource"], screen["id"]);
            assert!(
                x >= edge("x", "width")
                    || y >= edge("y", "height")
                    || x + 1280 <= peer["pos"]["x"].as_i64().unwrap()
                    || y + 720 <= peer["pos"]["y"].as_i64().unwrap(),
                "Remote Monitor overlaps another active screen"
            );
        }
        eprintln!(
            "{name} at {x},{y} with priority {}, {} other active outputs",
            screen["priority"],
            active.len() - 1
        );
        assert!(get(&s, &device, "/applist").contains("Disconnect Monitor"));
        assert_eq!(sessions.current_app(), None);
        eprintln!("{method} decoded 1280x720 and retained {target}");
    }
    control(&s, &device, Control::DisconnectMonitor);
    wait(&|| {
        connector_state() == "disconnected" && sessions.first_monitor_source(&device.cert).is_none()
    });
    eprintln!("Disconnect Monitor released {target}");
}

#[test]
fn ordinary_resume_joins_a_live_desktop_without_displacing_its_owner() {
    let db = Database::new();
    let (s, owner, viewer) = fixture(&db);
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    start(&s, &owner, 1);
    let resume = format!("/resume?appid=1&mode=1920x1080x120&{KEYS}");
    refused(
        &s,
        &get(&s, &viewer, &resume),
        ReasonCode::StreamCapacityExhausted,
    );
    let primary = sessions.connect_fixture();
    refused(
        &s,
        &get(&s, &owner, &resume),
        ReasonCode::StreamCapacityExhausted,
    );
    for uri in [resume, format!("/resume?{KEYS}")] {
        let reply = get(&s, &viewer, &uri);
        assert_eq!(field(&reply, "resume"), "1", "{reply}");
        assert!(field(&reply, "sessionUrl0").starts_with("rtspenc://"));
        let guest = sessions.connect_fixture();
        assert!(guest.reused_display);
        assert!(sessions.connected(&viewer.cert).unwrap().source.is_some());
        guest.pause();
        assert!(sessions.connected(&owner.cert).unwrap().source.is_none());
    }
    primary.pause();
    assert_eq!(sessions.current_app(), Some(1));
}
