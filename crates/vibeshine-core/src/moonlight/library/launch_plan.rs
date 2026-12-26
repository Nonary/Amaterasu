//! Only the owning provider can apply these defaults. The worker never
//! receives a command, process handle, profile or environment variable.
use super::{App, Provider};
use crate::moonlight::extensions::Leased;
use vibeshine_sdk::{
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    session::processing::LaunchPlan,
};

pub(super) type Plan = Leased<LaunchPlan>;

impl Provider {
    pub(in crate::moonlight) fn with_launch_plan(mut self, plan: Option<Plan>) -> Self {
        self.launch_plan = plan;
        self
    }
}

const VISIBLE: &str = "SDL_VIDEO_MINIMIZE_ON_FOCUS_LOSS";
const VSYNC: &str = "SDL_RENDER_VSYNC";

/// Consume a one-launch preference after any blocking setup. The graph
/// already checked the generation. Recheck the target and grant at dispatch.
/// Revocation cannot retroactively change a running game's environment.
pub(super) fn apply(
    lease: Option<Plan>,
    app: &App,
    external: bool,
    logger: &Logger,
    mut set_default: impl FnMut(&'static str) -> bool,
) -> Decision {
    let Some(lease) = lease else {
        return Decision::fulfilled();
    };
    let skipped = |reason: &str| {
        Decision::explained(
            logger,
            Warning::new(
                "Skipped optional game launch hints",
                reason,
                "The host keeps its launch target and existing settings",
            )
            .for_operation("application.launch", FailureAction::Degrade),
        )
    };
    let Some(plan) = lease.current() else {
        return skipped("The launch grant ended before dispatch");
    };
    if plan.app_id() != app.id {
        return skipped("The launch hints do not match this application");
    }
    if !plan.keep_visible() && !plan.disable_renderer_vsync() {
        return Decision::fulfilled();
    }
    if external || !app.has_command() {
        return skipped("The host has no direct game command for this application");
    }
    let mut conflict = false;
    for (key, enabled) in [
        (VISIBLE, plan.keep_visible()),
        (VSYNC, plan.disable_renderer_vsync()),
    ] {
        if enabled && !set_default(key) {
            conflict = true;
        }
    }
    if conflict {
        skipped("An existing setting or private desktop profile takes precedence over a game hint")
    } else {
        Decision::fulfilled()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::moonlight::library::catalog_records;
    use serde_json::json;
    use std::sync::atomic::Ordering;
    use vibeshine_sdk::outcome::Disposition;

    #[test]
    fn launch_plan_cannot_retarget_a_command_or_change_an_external_launcher() {
        let logger = Logger::new(|_| Err(std::io::Error::other("dropped diagnostic")));
        let mut app =
            catalog_records(&[json!({"uuid":"direct","name":"Game","cmd":"game"})]).remove(0);
        let plan = LaunchPlan::new(app.id, 17, true, true).unwrap();
        let (active, grant) = Plan::for_test(plan);
        let check = |app: &App, external| {
            let decision = apply(Some(active.clone()), app, external, &logger, |_| {
                panic!("an ineligible launch must not touch the environment")
            });
            assert_eq!(
                decision.disposition(),
                Disposition::Changed(FailureAction::Degrade)
            );
            assert_eq!(
                decision.explanation().unwrap().operation,
                "application.launch"
            );
            decision.check_result(true).unwrap();
        };
        check(&app, true);
        app.command.clear();
        check(&app, false);
        app.command = "other".into();
        app.id = if app.id == 2 { 3 } else { 2 };
        check(&app, false);
        app.id = plan.app_id();
        grant.store(false, Ordering::Release);
        check(&app, false);
    }

    #[test]
    fn launch_plan_preserves_explicit_settings_and_declines_elevated_entries() {
        let logger = Logger::stderr("launch-plan");
        let mut apps = catalog_records(&[
            json!({"uuid":"normal","name":"Game","cmd":"game"}),
            json!({"uuid":"admin","name":"Elevated","cmd":"game","elevated":true}),
            json!({"uuid":"setup","name":"Elevated setup","cmd":"game",
                "prep-cmd":[{"do":"setup","elevated":true}]}),
        ]);
        assert_eq!(apps.len(), 1);
        let app = apps.pop().unwrap();
        assert_eq!(app.uuid, "normal");
        let (identity, _) = Plan::for_test(LaunchPlan::new(app.id, 17, false, false).unwrap());
        for lease in [Some(identity), None] {
            assert_eq!(
                apply(lease, &app, false, &logger, |_| panic!("no hints")).disposition(),
                Disposition::Fulfilled
            );
        }
        let (active, _) = Plan::for_test(LaunchPlan::new(app.id, 17, true, true).unwrap());
        let mut keys = Vec::new();
        let decision = apply(Some(active), &app, false, &logger, |key| {
            keys.push(key);
            key != VISIBLE
        });
        assert_eq!(keys, [VISIBLE, VSYNC]);
        assert_eq!(
            decision.disposition(),
            Disposition::Changed(FailureAction::Degrade)
        );
    }
}
