use super::*;

#[test]
fn signed_pacing_parameters_tune_response_without_reassigning_work() {
    let mut c = Controller::new(120., 50, false);
    c.policy = PacingPolicy::decode(&[1, 3, 4, 75, 85, 15]).unwrap();
    let high = Load {
        game: 90.,
        seat: 90.,
        total: 95.,
    };
    assert_eq!(c.update(high, 120.), 90.);
    let low = Load {
        game: 25.,
        seat: 25.,
        total: 35.,
    };
    for _ in 0..3 {
        assert_eq!(c.update(low, 90.), 90.);
    }
    assert!((c.update(low, 90.) - 91.35).abs() < 1e-6);
    for _ in 0..200 {
        c.update(low, 120.);
    }
    assert_eq!(c.cap, 120.);
    assert_eq!(c.budget, 50.);
    assert!(!c.borrow);
}

fn trace(primary: f64, own: f64, fps: f64, borrow: bool) -> Vec<f64> {
    let mut controller = Controller::new(120., 60, borrow);
    controller.cap = 100.;
    controller.update(
        Load {
            game: 60.,
            seat: 60.,
            total: 70.,
        },
        100.,
    );
    let load = Load {
        game: own,
        seat: own,
        total: primary + own,
    };
    (0..6).map(|_| controller.update(load, fps)).collect()
}

#[test]
fn independent_budgets_and_sustained_contention() {
    assert_eq!(trace(10., 60., 100., false), [100.; 6]);
    assert_eq!(trace(10., 75., 100., false)[..2], [100., 80.]);
    assert!(trace(50., 30., 100., false)[2] > 100.);
    assert_eq!(trace(60., 35., 100., false), [100.; 6]);
    assert_eq!(trace(70., 30., 100., false), [100.; 6]);
    assert_eq!(
        trace(70., 30., 75., false),
        [100., 100., 85., 85., 85., 85.]
    );
    assert_eq!(trace(0., 90., 100., true), [100.; 6]);
    assert!(trace(0., 90., 100., false)[1] < 70.);
}

#[test]
fn local_background_cost_and_borrow_recall() {
    let mut c = Controller::new(100., 60, true);
    let mut load = Load {
        game: 70.,
        seat: 80.,
        total: 80.,
    };
    for _ in 0..5 {
        assert_eq!(c.update(load, 100.), 100.);
    }
    load.total = 95.;
    assert_eq!(c.update(load, 100.), 100.);
    assert!((c.update(load, 100.) - 100. * 50. / 70.).abs() < 0.001);
    let reduced = c.cap;
    for _ in 0..20 {
        assert_eq!(
            c.update(
                Load {
                    game: 15.,
                    seat: 20.,
                    total: 70.
                },
                25.
            ),
            reduced
        );
    }
}

#[test]
fn invalid_samples_stalls_deadband_and_gradual_recovery() {
    let mut c = Controller::new(120., 60, false);
    let load = Load {
        game: 75.,
        seat: 75.,
        total: 85.,
    };
    for fps in [0., f64::NAN, f64::INFINITY, 1.] {
        assert_eq!(c.update(load, 120.), 120.);
        assert_eq!(c.update(load, fps), 120.);
    }
    c.update(load, 120.);
    assert_eq!(c.update(load, 120.), 96.);
    for v in [59., 61., 58., 62.].into_iter().cycle().take(40) {
        assert_eq!(
            c.update(
                Load {
                    game: v,
                    seat: v,
                    total: v + 5.
                },
                96.
            ),
            96.
        );
    }
    for _ in 0..100 {
        let before = c.cap;
        let after = c.update(
            Load {
                game: 40.,
                seat: 40.,
                total: 50.,
            },
            before,
        );
        assert!((before..=before * 1.025).contains(&after));
    }
    assert_eq!(c.cap, 120.);
}

#[test]
fn only_concurrent_work_on_the_same_physical_engine_counts() {
    let (pid, engine) =
        Engine::parse("pid_42_luid_0x00000001_0x00000123_phys_1_eng_2_engtype_3D").unwrap();
    assert_eq!(engine.luid, 0x100000123);
    for bad in [
        "",
        "pid_4_luid_0x0_0x1_phys_0_eng_1_engtype_Copy",
        "pid_4_luid_0x0_0x1_phys_0_eng_1_engtype_VideoEncode",
    ] {
        assert!(Engine::parse(bad).is_none());
    }
    let game = Process {
        pid,
        born: 99,
        session: 3,
        billable: true,
    };
    let peer = Process {
        pid: 1,
        session: 1,
        ..game
    };
    let helper = Process { pid: 4, ..game };
    let mut after = Snapshot::from([
        ((engine, game), 1_500_000),
        ((engine, peer), 2_500_000),
        ((engine, helper), 250_000),
        ((Engine { node: 3, ..engine }, game), 1_000_000),
        (
            (
                Engine {
                    physical: 0,
                    ..engine
                },
                peer,
            ),
            5_000_000,
        ),
        ((Engine { luid: 8, ..engine }, peer), 5_000_000),
    ]);
    let before = after.keys().map(|k| (*k, 0)).collect();
    let (selected, load) = measure(&before, &after, game, 0.5).unwrap();
    assert_eq!(selected, engine);
    assert_eq!((load.game, load.seat, load.total), (30., 35., 85.));
    assert!(measure(&before, &after, game, 2.).is_none());
    assert!(measure(&before, &Snapshot::new(), game, 0.5).is_none());
    let reused = Process { born: 101, ..game };
    after.insert((engine, reused), 2_000_000);
    assert!(measure(&before, &after, reused, 0.5).is_none());
    assert!(measure(&after, &before, game, 0.5).is_none());
}

#[test]
fn persistent_cpu_limit_is_not_a_delivery_regression() {
    let mut controller = Controller::new(120., 60, false);
    for total in [60., 75., 100., 100., 100., 100.] {
        assert_eq!(
            controller.update(
                Load {
                    game: 30.,
                    seat: 30.,
                    total
                },
                40.
            ),
            120.
        );
    }
}

#[test]
fn repeated_contention_cannot_compound_the_same_concession() {
    let mut c = Controller::new(100., 60, false);
    let spare = Load {
        game: 30.,
        seat: 30.,
        total: 80.,
    };
    let full = Load {
        total: 100.,
        ..spare
    };
    c.update(spare, 100.);
    for _ in 0..20 {
        for _ in 0..3 {
            assert!(c.update(full, 50.) >= 85.);
        }
        for _ in 0..3 {
            assert!(c.update(spare, c.cap) >= 85.);
        }
    }
    for _ in 0..30 {
        c.update(spare, c.cap);
    }
    assert_eq!(c.cap, 100.);
    for _ in 0..3 {
        c.update(full, 50.);
    }
    assert_eq!(c.cap, 85.);
}

#[test]
fn two_profiles_in_one_session_charge_only_verified_player_work() {
    let engine = Engine {
        luid: 1,
        physical: 0,
        node: 0,
    };
    // Two games, a background process for each, and an unknown process.
    for (owner, game, seat) in [(0, 20., 25.), (1, 40., 50.)] {
        let mut before = Snapshot::new();
        let mut after = Snapshot::new();
        let mut target = None;
        for (i, ticks) in [1_000_000, 2_000_000, 250_000, 500_000, 300_000]
            .into_iter()
            .enumerate()
        {
            let process = Process {
                pid: i as u32 + 1,
                born: 77,
                session: 1,
                billable: i < 4 && i % 2 == owner,
            };
            if i == owner {
                target = Some(process);
            }
            before.insert((engine, process), 0);
            after.insert((engine, process), ticks);
        }
        let target = target.unwrap();
        let (_, load) = measure(&before, &after, target, 0.5).unwrap();
        assert_eq!((load.game, load.seat, load.total), (game, seat, 81.));
        assert!(
            measure(
                &before,
                &after,
                Process {
                    billable: false,
                    ..target
                },
                0.5
            )
            .is_none()
        );
    }
}
