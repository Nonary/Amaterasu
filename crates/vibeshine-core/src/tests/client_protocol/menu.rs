//! Session bindings can be absent or independently replaced. Exercise the
//! authenticated wire, including aliases, visibility and a second peer.
use super::*;
use api::{Protocol, SessionAction};

pub(super) fn install(pairing: Pairing) -> Pairing {
    if let Some(path) = std::env::var_os("VIBESHINE_TEST_CLIENT_MENU") {
        signed::install_menu(pairing, &path, "example.slate")
    } else {
        pairing
            .with_session_menu("example.slate", slate::Slate)
            .unwrap()
    }
}

fn fixture(db: &Database, install: impl FnOnce(Pairing) -> Pairing) -> (Service, Device) {
    let mut s = Service::minimal(db, install);
    s.enable_streaming();
    let d = Device::new();
    s.pairing.host.trust(&d.cert, None).unwrap();
    (s, d)
}

#[test]
fn empty_distribution_has_no_implicit_session_actions() {
    let db = Database::new();
    let (s, d) = fixture(&db, |p| p);
    assert!(s.pairing.protocol.buttons.buttons.is_empty());
    assert_eq!(s.pairing.protocol.console()["monitor_profiles"], false);
    let list = get(&s, &d, "/applist");
    assert!(
        list.contains("Desktop") && !list.contains("Remote Input") && !list.contains("Slate"),
        "{list}"
    );
    let old = get(&s, &d, &START.replace("appid=1", "appid=2147483506"));
    assert!(!old.contains("<gamesession>1</gamesession>"), "{old}");
    assert!(get(&s, &d, START).contains("<gamesession>1</gamesession>"));
}

#[test]
fn replacement_menu_owns_aliases_and_the_host_binds_release_to_the_calling_device() {
    let db = Database::new();
    let (s, d) = fixture(&db, install);
    let other = Device::new();
    s.pairing.host.trust(&other.cert, None).unwrap();
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    let catalog = |dev: &Device| get(&s, dev, "/applist");
    let list = catalog(&d);
    assert!(
        list.contains("<ID>7012</ID>") && !list.contains("Remote Monitor"),
        "{list}"
    );
    assert!(list.find("Slate controller").unwrap() < list.find("Desktop").unwrap());
    let launch = |dev: &Device, tag: &str| get(&s, dev, &START.replace("appid=1", tag));
    let mismatch = launch(&d, "appid=7014&slide=5890538d-44f2-42c7-aa55-cdf7384840e7");
    assert!(mismatch.contains("status_code=\"400\""), "{mismatch}");
    let key = format!(
        "{}slate-controller",
        crate::catalog_store::REMOVED_SYSTEM_APPS
    );
    s.pairing.host.records.put(&key, b"1").unwrap();
    assert!(!catalog(&d).contains("Slate controller"));
    let hidden = launch(&d, "appid=7014");
    assert!(!hidden.contains("<gamesession>1</gamesession>"), "{hidden}");
    s.pairing.host.records.delete(&key).unwrap();
    let start = launch(&d, "appid=7014&slide=31dabab3-4004-4488-82da-3ef164802d23");
    assert!(start.contains("<gamesession>1</gamesession>"), "{start}");
    let input = sessions.connect_fixture();
    assert!(sessions.connected(&d.cert).unwrap().input_only);
    let list = catalog(&d);
    assert!(
        list.contains("Release controller") && !list.contains("Slate controller"),
        "{list}"
    );
    assert!(!catalog(&other).contains("Release controller"));
    launch(&other, "appid=7013");
    assert!(s.pairing.connected(&d.cert));
    let stop = launch(&d, "slide=5890538d-44f2-42c7-aa55-cdf7384840e7");
    assert!(stop.contains("status_code=\"410\""), "{stop}");
    assert!(!s.pairing.connected(&d.cert));
    drop(input);
    assert!(catalog(&d).contains("Slate controller"));
}

#[test]
fn installed_session_provider_uses_the_same_declared_ids_and_cover() {
    let db = Database::new();
    let (s, d) = fixture(&db, |pairing| {
        let id = vibeshine_remote_sessions::MODULE_ID;
        if let Some(path) = std::env::var_os("VIBESHINE_TEST_REMOTE_MENU") {
            signed::install_menu(pairing, &path, id)
        } else {
            pairing
                .with_session_menu(id, vibeshine_remote_sessions::RemoteSessions)
                .unwrap()
        }
    });
    let menu = s
        .pairing
        .protocol
        .buttons
        .button(SessionAction::Monitor)
        .unwrap();
    let list = get(&s, &d, "/applist");
    assert!(
        list.contains(&menu.entry.uuid) && list.contains(&menu.entry.name),
        "{list}"
    );
    let original = vibeshine_remote_sessions::RemoteSessions;
    let cover = crate::moonlight::monitor_cover(&s.pairing).unwrap();
    assert_eq!(cover.bytes, original.artwork(menu.entry.id).unwrap());
    assert_eq!(s.pairing.protocol.console()["monitor_profiles"], true);
}

#[test]
fn private_monitor_and_protocol_plans_recover_independently() {
    use vibeshine_remote_sessions::{Control, RemoteSessions};
    struct Display(AtomicUsize);
    impl Protocol for Display {
        fn manifest(&self) -> api::Manifest {
            RemoteSessions.manifest()
        }
        fn menu(&self, f: &api::SessionFacts, logger: &Logger, d: &mut Reply) -> api::SessionMenu {
            RemoteSessions.menu(f, logger, d)
        }
        fn plan(&self, f: &api::Launch, _: &Logger, d: &mut Reply) -> api::Plan {
            assert!(f.fields.is_empty() && f.attributes.is_empty() && f.context.is_empty());
            let plan = api::Plan {
                display: Some(f.requested),
                virtual_display: Some(true),
                virtual_refresh_millihz: Some(75_000),
                observe_stream: true, // the menu cannot subscribe the protocol
                ..Default::default()
            };
            if self.0.fetch_add(1, Ordering::Relaxed) == 1 {
                return plan; // missing disposition
            }
            d.fulfill(plan)
        }
    }

    struct Media(AtomicUsize);
    impl Protocol for Media {
        fn manifest(&self) -> api::Manifest {
            workshop::Workshop::default().manifest()
        }
        fn interpret(&self, _: &api::Request, _: &Logger, d: &mut Reply) -> api::Profile {
            let mut profile = api::Profile {
                active: true,
                ..Default::default()
            };
            profile.context.insert("private".into(), true.into());
            d.fulfill(profile)
        }
        fn plan(&self, f: &api::Launch, _: &Logger, d: &mut Reply) -> api::Plan {
            assert_eq!(f.context.get("private"), Some(&json!(true)));
            assert_eq!(f.fields.get("pane").map(String::as_str), Some("1"));
            let plan = api::Plan {
                display: f.requested.scaled(50),
                virtual_display: Some(false),
                observe_stream: true,
                ..Default::default()
            };
            if self.0.fetch_add(1, Ordering::Relaxed) == 0 {
                return plan; // missing disposition
            }
            d.fulfill(plan)
        }
    }

    let db = Database::new();
    let (s, d) = fixture(&db, |p| {
        p.with_session_menu("example.output", Display(AtomicUsize::new(0)))
            .unwrap()
            .with_client_dialect("example.media", Media(AtomicUsize::new(0)))
            .unwrap()
    });
    let monitor = START.replace("appid=1", &format!("appid={}", Control::Monitor.id()));
    let sessions = s.server.handler.sessions.as_ref().unwrap();
    for (observe, refresh) in [(false, Some(75_000)), (true, None), (true, Some(75_000))] {
        let launch = get(&s, &d, &format!("{monitor}&workshop=1&pane=1"));
        assert_eq!(field(&launch, "gamesession"), "1", "{launch}");
        let stream = sessions.connect_fixture();
        let session = stream.session();
        let plan = session.plan.as_ref().unwrap();
        assert_eq!(plan.virtual_display, Some(true));
        assert_eq!(plan.display.width, 1280);
        assert_eq!(plan.virtual_refresh_millihz, refresh);
        assert_eq!(session.observe_stream, observe);
        assert!(session.live());
        stream.pause();
    }
}

#[test]
fn session_bindings_require_an_explicit_owner_and_unique_names_and_ids() {
    struct Bind(api::Manifest);
    impl Protocol for Bind {
        fn manifest(&self) -> api::Manifest {
            self.0.clone()
        }
    }
    let db = Database::new();
    let open = || Pairing::open_with_protected(&db.0, &db.1, |_| {}).unwrap();
    assert!(
        open()
            .with_client_protocol("example.slate", slate::Slate)
            .is_err()
    );
    assert!(
        open()
            .with_client_extension("example.slate", slate::Slate)
            .is_err()
    );
    assert!(
        open()
            .with_session_menu("example.invalid", Bind(api::Manifest::default()))
            .is_err()
    );
    assert!(
        open()
            .with_session_menu("example.one", slate::Slate)
            .unwrap()
            .with_session_menu("example.two", slate::Slate)
            .is_err()
    );
    for change in 0..6 {
        let mut m = slate::Slate.manifest();
        let buttons = &mut m.sessions.as_mut().unwrap().buttons;
        match change {
            0 => buttons[0].aliases.push(1),
            1 => buttons[1].entry.id = 7014,
            2 => buttons[1].entry.uuid = buttons[0].entry.uuid.to_uppercase(),
            3 => buttons[1].action = buttons[0].action,
            4 => buttons[0].visibility = Some("../library".into()),
            _ => buttons[1].visibility = Some("hide_release".into()),
        }
        assert!(
            open()
                .with_session_menu("example.invalid", Bind(m))
                .is_err()
        );
    }
}

#[test]
fn invalid_or_unconfirmed_menus_degrade_once_then_recover() {
    struct Changing(AtomicUsize);
    impl Protocol for Changing {
        fn manifest(&self) -> api::Manifest {
            slate::Slate.manifest()
        }
        fn menu(
            &self,
            facts: &api::SessionFacts,
            logger: &Logger,
            d: &mut Reply,
        ) -> api::SessionMenu {
            let mut result = slate::Slate.menu(facts, logger, d);
            match self.0.fetch_add(1, Ordering::Relaxed) {
                0 => result.entries[0].id = 7013,
                1 => *d = Reply::default(),
                2 => result.leading = 2,
                _ => {}
            }
            result
        }
    }
    let db = Database::new();
    let (s, d) = fixture(&db, |p| {
        p.with_session_menu("example.invalid", Changing(AtomicUsize::default()))
            .unwrap()
    });
    for _ in 0..3 {
        let list = get(&s, &d, "/applist");
        assert!(
            list.contains("Desktop") && !list.contains("Slate"),
            "{list}"
        );
    }
    assert!(get(&s, &d, "/applist").contains("Slate controller"));
}

#[test]
fn menu_removal_keeps_imported_commands_inert_without_hiding_an_unrelated_game() {
    let db = Database::new();
    let ids = vibeshine_remote_sessions::legacy_session_uuids();
    let id = vibeshine_remote_sessions::Control::Monitor
        .uuid()
        .to_ascii_uppercase();
    let legacy = json!({"uuid":id,"name":"Migrated action","cmd":"unused"});
    let game = json!({"uuid":"ab8146cd-9b5a-48c7-b734-68d725a6ea3a","name":"Playable","cmd":"unused-game"});
    let records = vec![legacy, game];
    {
        let pairing = Pairing::open_with_protected(&db.0, &db.1, |_| {}).unwrap();
        let store = crate::catalog_store::CatalogStore::new(pairing.host.database.clone());
        store.update(None, |_| Ok(records.clone())).unwrap();
        assert!(
            pairing
                .with_session_menu(
                    "fixture.conflict",
                    vibeshine_remote_sessions::RemoteSessions
                )
                .is_err()
        );
    }
    {
        let (s, d) = fixture(&db, |p| {
            p.protect_legacy_session_records(&ids)
                .unwrap()
                .with_session_menu("fixture.default", vibeshine_remote_sessions::RemoteSessions)
                .unwrap()
        });
        let list = get(&s, &d, "/applist");
        assert!(
            list.contains("Remote Monitor")
                && list.contains("Playable")
                && !list.contains("Migrated action"),
            "{list}"
        );
    }
    for replace in [false, true] {
        let (s, d) = fixture(&db, |p| if replace { install(p) } else { p });
        let list = get(&s, &d, "/applist");
        assert!(
            list.contains("Playable")
                && !list.contains("Migrated action")
                && !list.contains("Remote Monitor"),
            "{list}"
        );
        assert_eq!(list.contains("Slate controller"), replace);
        let request = START.replace(
            "appid=1",
            &format!("appid={}", crate::catalog_store::moonlight_app_id(&id)),
        );
        let denied = get(&s, &d, &request);
        assert!(!denied.contains("<gamesession>1</gamesession>"), "{denied}");
        let store = crate::catalog_store::CatalogStore::new(s.pairing.host.database.clone());
        assert_eq!(store.snapshot().unwrap().value, records);
    }
}
