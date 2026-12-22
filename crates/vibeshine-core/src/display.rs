//! Trusted host adapter for the Virtual Screen management plugin.

use crate::{Error, capture::VirtualScreenSource};
use vibeshine_display_engine::{
    MODULE_ID, Mode, Settings,
    linux::{Request, Route, Session, prepare_hdr},
};
use vibeshine_module_state::{PluginSettings, interfaces::CaptureDiagnostics};
use vibeshine_sdk::{
    logging::{FailureAction, Warning},
    outcome::{Completion, Disposition, report_violation},
    settings::Reader,
    trace::Trace,
};

pub(crate) struct DisplayModule {
    settings: Reader,
    diagnostics: CaptureDiagnostics,
}

impl DisplayModule {
    pub(crate) fn register(settings: &PluginSettings) -> Result<Self, Error> {
        Ok(Self {
            settings: settings.register_builtin(MODULE_ID, vibeshine_display_engine::schema())?,
            diagnostics: CaptureDiagnostics::stderr(),
        })
    }

    pub(crate) fn manages_screen(&self) -> bool {
        self.settings
            .snapshot()
            .and_then(|snapshot| snapshot.decode::<Settings>())
            .is_ok_and(|s| s.manage)
    }

    pub(crate) fn prepare_hdr(
        &self,
        source: VirtualScreenSource,
        mode: Mode,
        hdr: Option<bool>,
        private: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<Session, Error> {
        let logger = self.diagnostics.logger(MODULE_ID);
        let trace = Trace::bind(MODULE_ID);
        let preparing = trace.action("display.prepare", std::time::Duration::from_secs(1));
        let _scope = preparing.enter();
        let settings = match self
            .settings
            .snapshot()
            .and_then(|snapshot| snapshot.decode::<Settings>())
        {
            Ok(settings) => settings,
            Err(_) => {
                let _ = logger.record_warning(
                    Warning::new(
                        "Virtual Screen management settings are unavailable",
                        "The State SDK did not return a readable display policy",
                        "Capture can try the saved connector as an existing display.",
                    )
                    .for_operation("display_engine.settings", FailureAction::UseFallback),
                );
                Settings {
                    manage: false,
                    exclusive: false,
                }
            }
        };
        let request = Request {
            connector: source.connector,
            card: source.card,
            mode,
        };
        let completion = if private && settings.manage {
            vibeshine_display_engine::linux::prepare_monitor(
                request,
                hdr,
                logger.clone(),
                cancelled,
            )
        } else {
            prepare_hdr(
                request,
                settings.manage,
                settings.exclusive,
                hdr,
                logger.clone(),
                cancelled,
            )
        };
        check_outcome(&logger, settings.manage, &completion);
        preparing.result(&completion.result);
        let session = completion.result?;
        if private && session.route() != Route::Owned {
            let _ = logger.log_warning(
                "Remote Monitor needs a private virtual display",
                "Virtual Screen management did not obtain its own lease",
                "The host retries private preparation without capturing any existing output",
            );
            return Err(vibeshine_display_engine::linux::Failure::Claim.into());
        }
        Ok(session)
    }
}

fn check_outcome(
    logger: &vibeshine_sdk::logging::Logger,
    manage: bool,
    completion: &Completion<Result<Session, vibeshine_display_engine::linux::Failure>>,
) {
    let expected = match &completion.result {
        Ok(session)
            if manage
                && (session.route() == Route::Existing
                    || session.used_refresh_fallback()
                    || session.used_layout_fallback()) =>
        {
            Disposition::Changed(FailureAction::UseFallback)
        }
        Ok(_) => Disposition::Fulfilled,
        Err(_) => Disposition::Changed(FailureAction::FailOperation),
    };
    if let Err(reason) = completion.decision.check(Some(expected)) {
        report_violation(
            logger,
            "display_engine.prepare",
            reason,
            "The host uses the observed display result and still requires a verified capture frame.",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io, sync::mpsc};
    use vibeshine_display_engine::linux::Failure;
    use vibeshine_display_engine::linux::prepare;
    use vibeshine_sdk::{
        logging::{Diagnostic, Logger},
        outcome::Decision,
    };

    #[test]
    fn a_missing_disposition_keeps_the_local_failure_and_the_next_attempt_works() {
        let (sent, warnings) = mpsc::channel();
        let logger = Logger::with_diagnostics(move |record| {
            let _ = sent.send(record.clone());
            Err(io::Error::other("test sink unavailable"))
        });
        let missing = Completion {
            result: Err(Failure::Source),
            decision: Decision::default(),
        };
        check_outcome(&logger, true, &missing);
        assert!(matches!(missing.result, Err(Failure::Source)));
        let Diagnostic::Warning(warning) = warnings.try_recv().unwrap() else {
            panic!("expected a display contract warning");
        };
        assert_eq!(warning.operation, "display_engine.prepare");
        assert!(warning.reason.contains("without a disposition"));

        let healthy = prepare(
            Request {
                connector: 9021,
                card: None,
                mode: Mode {
                    width: 1280,
                    height: 720,
                    refresh_millihz: 60000,
                },
            },
            false,
            false,
            logger.clone(),
            || false,
        );
        check_outcome(&logger, false, &healthy);
        assert_eq!(healthy.result.as_ref().unwrap().route(), Route::Existing);
        assert!(warnings.try_recv().is_err());
    }
}
