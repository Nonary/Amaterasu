use super::*;
use std::num::NonZeroUsize;
use vibeshine::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog};
use vibeshine_portable_session::media::Observers;
use vibeshine_sdk::logging::FailureAction;

#[test]
#[ignore = "requires the prebuilt portable media fixture and the software H.264 encoder"]
fn portable_media_preserves_packets_and_reports_granted_sources() -> Result<(), crate::Error> {
    let path = plugin_path("VIBESHINE_TEST_PORTABLE_MEDIA");
    let (logger, records) = dropped_log();
    let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
    let observers = Observers::new(move || bindings::Host::load_trusted(trusted_fixture(&path)))
        .with_logger(&logger)
        .raw_video()
        .coded_video()
        .opus();
    let pairing = Arc::into_inner(pairing)
        .unwrap()
        .with_stream_hooks(observers);
    let scope = ProviderScope::new(Logger::stderr("audio"));
    let mut config = config();
    config.mode = Mode::parse("320x180x60").unwrap();
    let begin = |audio| {
        pairing.extensions.begin(
            config,
            &StreamSettings {
                audio,
                ..settings()
            },
            1,
            None,
            Instant::now() + Duration::from_secs(2),
        )
    };
    let (silent, watch) = begin(false);
    assert!(silent.audio(&scope.context()).is_empty());
    drop(watch);
    let (hooks, mut watch) = begin(true);
    watch.activate();
    watch.connected();
    let mut audio = hooks.audio(&scope.context()).wrap(Device::default());
    for _ in 0..2 {
        let mut decision = Decision::default();
        let packet = audio.next_packet(Duration::ZERO, &mut decision)?.unwrap();
        assert_eq!((packet.sequence, packet.data), (51, vec![1, 2]));
        assert_eq!(decision, Decision::fulfilled());
    }
    let network = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    // Compare the actual H.264 bytes against the same encoder without observers.
    let plain = frame_plan::encode_keyframe(Bindings::default(), &network)?;
    assert!(!plain.is_empty());
    assert_eq!(frame_plan::encode_keyframe(hooks, &network)?, plain);
    // The C fixture reports a degraded result once per instance. Providers
    // may deliver their diagnostics out of order, even after close.
    let mut receipts = BTreeMap::new();
    while receipts.len() < 3 {
        let warning = records.recv_timeout(Duration::from_secs(2))?;
        if warning.reason == "Media fixture observed the first sample" {
            assert_eq!(warning.action, FailureAction::Degrade);
            assert_eq!(
                warning.outcome,
                "The host continues with the original media"
            );
            let id = warning.audit_id.unwrap();
            assert!(receipts.insert(id, warning.operation).is_none());
        }
    }
    assert_eq!(
        receipts,
        BTreeMap::from([
            (1001, "media.raw_video".into()),
            (1002, "media.coded_video".into()),
            (1003, "media.opus".into()),
        ])
    );
    Ok(())
}
