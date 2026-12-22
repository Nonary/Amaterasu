//! Host boundary for native library providers. This grants no worker capabilities.
use crate::{Error, artwork::MAX_COVER_INPUT_BYTES};
use std::{collections::HashSet, io};
use vibeshine_sdk::{
    library::{
        ArtworkMime, ArtworkWithProvenance, LibraryCoverage, LibraryProvider, LibrarySnapshot,
    },
    logging::{FailureAction, Logger, Warning},
    outcome::{Completion, Disposition, report_violation},
    trace::Trace,
};

fn invalid(logger: &Logger, operation: &'static str, reason: &'static str) -> Error {
    report_violation(
        logger,
        operation,
        reason,
        "The host retains existing library data and skips this result",
    );
    io::Error::new(io::ErrorKind::InvalidData, reason).into()
}

fn valid_id(id: &str) -> bool {
    id.parse::<u32>()
        .is_ok_and(|n| n != 0 && n.to_string() == id)
}

pub(crate) fn discover(
    provider: &dyn LibraryProvider,
    logger: &Logger,
) -> Result<LibrarySnapshot, Error> {
    let trace = Trace::bind(logger.owner().unwrap_or("library"));
    let activity = trace.action("library.discover", std::time::Duration::from_secs(1));
    let _scope = activity.enter();
    let completion = Completion::run(|decision| provider.discover(logger, decision));
    activity.result(&completion.result);
    if let Err(reason) = completion.decision.check_result(completion.result.is_ok()) {
        report_violation(
            logger,
            "library.discover",
            reason,
            "The host retains existing library data and skips an unconfirmed snapshot",
        );
        return match completion.result {
            Err(err) => Err(err),
            Ok(_) => Err(io::Error::new(io::ErrorKind::InvalidData, reason).into()),
        };
    }
    let snapshot = completion.result?;
    if snapshot.coverage != LibraryCoverage::Complete
        && completion.decision.disposition() == Disposition::Fulfilled
    {
        return Err(invalid(
            logger,
            "library.discover",
            "Incomplete library coverage was reported as fulfilled",
        ));
    }
    let mut seen = HashSet::new();
    if (snapshot.coverage == LibraryCoverage::Absent && !snapshot.entries.is_empty())
        || snapshot.entries.len() > 100_000
        || snapshot.entries.iter().any(|entry| {
            !valid_id(&entry.id)
                || !seen.insert(&entry.id)
                || entry.name.trim().is_empty()
                || entry.name.len() > 512
                || entry.name.chars().any(char::is_control)
        })
    {
        return Err(invalid(
            logger,
            "library.discover",
            "The returned library inventory is invalid",
        ));
    }
    Ok(snapshot)
}

pub(crate) fn artwork(
    provider: &dyn LibraryProvider,
    id: &str,
    logger: &Logger,
) -> Result<Option<ArtworkWithProvenance>, Error> {
    if !valid_id(id) {
        let _ = logger.record_warning(
            Warning::new(
                "Library artwork was skipped",
                "The application identifier is invalid",
                "The application has no provider artwork",
            )
            .for_operation("library.artwork", FailureAction::UseFallback),
        );
        return Err(
            io::Error::new(io::ErrorKind::InvalidInput, "invalid library identifier").into(),
        );
    }
    let trace = Trace::bind(logger.owner().unwrap_or("library"));
    let activity = trace.action("library.artwork", std::time::Duration::from_secs(1));
    let _scope = activity.enter();
    let completion = Completion::run(|decision| {
        provider.artwork_with_provenance(id, MAX_COVER_INPUT_BYTES, logger, decision)
    });
    activity.result(&completion.result);
    if let Err(reason) = completion.decision.check_result(completion.result.is_ok()) {
        report_violation(
            logger,
            "library.artwork",
            reason,
            "The host verifies any returned image before serving it",
        );
        if matches!(completion.result, Ok(None)) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, reason).into());
        }
    }
    let result = completion.result?;
    if let Some(art) = &result {
        let art = &art.artwork;
        let valid = !art.bytes.is_empty()
            && art.bytes.len() <= MAX_COVER_INPUT_BYTES
            && match art.mime {
                ArtworkMime::Png => art.bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                ArtworkMime::Jpeg => {
                    art.bytes.starts_with(b"\xff\xd8\xff") && art.bytes.ends_with(b"\xff\xd9")
                }
                ArtworkMime::Webp => {
                    art.bytes.len() >= 12
                        && art.bytes.starts_with(b"RIFF")
                        && &art.bytes[8..12] == b"WEBP"
                }
            };
        if !valid {
            return Err(invalid(
                logger,
                "library.artwork",
                "The artwork exceeds its bound or does not match its declared format",
            ));
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use vibeshine_sdk::{
        library::Artwork,
        library::{LibraryEntry, LibraryEntryKind},
        outcome::{
            Decision,
            contract::{self, Effect, Scenario},
        },
        stream::ProviderResult,
    };

    struct Fixture(Scenario);
    #[test]
    fn legacy_provider_artwork_literal_and_default_extension_work_once() {
        struct Legacy(AtomicUsize);
        impl LibraryProvider for Legacy {
            fn discover(&self, _: &Logger, _: &mut Decision) -> ProviderResult<LibrarySnapshot> {
                unreachable!()
            }
            fn artwork(
                &self,
                _: &str,
                _: usize,
                _: &Logger,
                decision: &mut Decision,
            ) -> ProviderResult<Option<Artwork>> {
                self.0.fetch_add(1, Ordering::SeqCst);
                *decision = Decision::fulfilled();
                Ok(Some(Artwork {
                    bytes: b"\x89PNG\r\n\x1a\nfixture".to_vec(),
                    mime: ArtworkMime::Png,
                }))
            }
        }
        let provider = Legacy(AtomicUsize::new(0));
        let (logger, _) = test_logger();
        let image = artwork(&provider, "42", &logger).unwrap().unwrap();
        assert_eq!(
            image.provenance,
            vibeshine_sdk::library::ArtworkProvenance::Provider
        );
        assert_eq!(image.artwork.mime, ArtworkMime::Png);
        assert_eq!(provider.0.load(Ordering::SeqCst), 1);
    }
    fn decide(s: Scenario, logger: &Logger, decision: &mut Decision) {
        let warning = |reason: &str, action| {
            Warning::new(
                "Fixture operation changed",
                reason,
                "The requested result is unavailable",
            )
            .for_operation("library.fixture", action)
        };
        *decision = match s {
            Scenario::Unanswered => Decision::default(),
            Scenario::UnexplainedFallback => {
                Decision::with_explanation(warning("", FailureAction::UseFallback))
            }
            Scenario::ContradictoryDisposition | Scenario::Failed => Decision::explained(
                logger,
                warning("Fixture failure", FailureAction::FailOperation),
            ),
            Scenario::ExplainedFallback => Decision::explained(
                logger,
                warning("Fixture fallback", FailureAction::UseFallback),
            ),
            _ => Decision::fulfilled(),
        };
    }
    impl LibraryProvider for Fixture {
        fn discover(
            &self,
            logger: &Logger,
            decision: &mut Decision,
        ) -> ProviderResult<LibrarySnapshot> {
            decide(self.0, logger, decision);
            if matches!(self.0, Scenario::Failed) {
                return Err(io::Error::other("fixture").into());
            }
            Ok(LibrarySnapshot {
                coverage: if matches!(self.0, Scenario::ExplainedFallback) {
                    LibraryCoverage::Partial
                } else {
                    LibraryCoverage::Complete
                },
                source_location: None,
                entries: if matches!(self.0, Scenario::Idle) {
                    vec![]
                } else {
                    vec![LibraryEntry {
                        id: "42".into(),
                        name: "Game".into(),
                        kind: LibraryEntryKind::Game,
                        last_played: None,
                        install_dir: None,
                    }]
                },
            })
        }
        fn artwork(
            &self,
            _: &str,
            _: usize,
            logger: &Logger,
            decision: &mut Decision,
        ) -> ProviderResult<Option<Artwork>> {
            decide(self.0, logger, decision);
            if matches!(self.0, Scenario::Failed) {
                return Err(io::Error::other("fixture").into());
            }
            Ok((!matches!(self.0, Scenario::Idle)).then(|| Artwork {
                mime: ArtworkMime::Png,
                bytes: b"\x89PNG\r\n\x1a\nfixture".to_vec(),
            }))
        }
    }
    fn test_logger() -> (Logger, Arc<AtomicUsize>) {
        let violations = Arc::new(AtomicUsize::new(0));
        let count = violations.clone();
        let logger = Logger::with_diagnostics(move |event| {
            if let vibeshine_sdk::logging::Diagnostic::Warning(w) = event
                && w.warning == "Plugin operation outcome violated its contract"
            {
                count.fetch_add(1, Ordering::SeqCst);
            }
            Ok(())
        });
        (logger, violations)
    }
    #[test]
    fn library_provider_outcome_scenarios() {
        contract::verify(|scenario| {
            let (logger, violations) = test_logger();
            let result = discover(&Fixture(scenario), &logger);
            let effect = match result {
                Err(_) => Effect::Failed,
                Ok(s) if s.coverage == LibraryCoverage::Partial => Effect::Fallback,
                Ok(s) if s.entries.is_empty() => Effect::Idle,
                Ok(_) => Effect::Delivered,
            };
            (effect, violations.load(Ordering::SeqCst) != 0)
        });
        contract::verify_with_invalid_effects(
            contract::InvalidEffects {
                unanswered: Effect::Delivered,
                unexplained_fallback: Effect::Delivered,
                contradictory_disposition: Effect::Delivered,
            },
            |scenario| {
                let (logger, violations) = test_logger();
                let result = artwork(&Fixture(scenario), "42", &logger);
                let effect = match result {
                    Err(_) => Effect::Failed,
                    Ok(None) => Effect::Idle,
                    Ok(Some(_)) if matches!(scenario, Scenario::ExplainedFallback) => {
                        Effect::Fallback
                    }
                    Ok(Some(_)) => Effect::Delivered,
                };
                (effect, violations.load(Ordering::SeqCst) != 0)
            },
        );
    }
    #[test]
    fn library_provider_dropped_diagnostic_and_retry() {
        let logger = Logger::with_diagnostics(|_| Err(io::Error::other("sink unavailable")));
        assert!(discover(&Fixture(Scenario::UnexplainedFallback), &logger).is_err());
        assert!(
            artwork(&Fixture(Scenario::UnexplainedFallback), "42", &logger)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            discover(&Fixture(Scenario::Recovery), &logger)
                .unwrap()
                .entries[0]
                .id,
            "42"
        );
        assert!(
            artwork(&Fixture(Scenario::Recovery), "42", &logger)
                .unwrap()
                .is_some()
        );
    }
    #[test]
    fn library_provider_rejects_invalid_output() {
        struct Bad;
        impl LibraryProvider for Bad {
            fn discover(&self, _: &Logger, d: &mut Decision) -> ProviderResult<LibrarySnapshot> {
                *d = Decision::fulfilled();
                Ok(LibrarySnapshot {
                    coverage: LibraryCoverage::Complete,
                    source_location: None,
                    entries: vec![LibraryEntry {
                        id: "../42".into(),
                        name: "Game".into(),
                        kind: LibraryEntryKind::Game,
                        last_played: None,
                        install_dir: None,
                    }],
                })
            }
            fn artwork(
                &self,
                _: &str,
                _: usize,
                _: &Logger,
                d: &mut Decision,
            ) -> ProviderResult<Option<Artwork>> {
                *d = Decision::fulfilled();
                Ok(Some(Artwork {
                    mime: ArtworkMime::Png,
                    bytes: vec![0; MAX_COVER_INPUT_BYTES + 1],
                }))
            }
        }
        let (logger, _) = test_logger();
        assert!(discover(&Bad, &logger).is_err());
        assert!(artwork(&Bad, "42", &logger).is_err());
        assert!(artwork(&Bad, "../42", &logger).is_err());
        assert!(discover(&Fixture(Scenario::Recovery), &logger).is_ok());
    }
}
