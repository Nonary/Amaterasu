//! The trusted host filters original wire events before entering a hook stack.
//! The innermost hook checks each translated event again at the device boundary.
//! A view-only session has no operating system keyboard or mouse to release.
use super::access::{CONTROLLER, Grants};
const MODULE_ID: &str = "vibeshine-core.access";
use vibeshine_sdk::{
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    stream::{FeedbackHooks, InputEvent, InputHooks, InputProvider, ProviderResult},
};

/// Install last. A transformed event must still be covered by the grant.
pub fn protect_input(
    apply: &mut InputHooks,
    feedback: &mut FeedbackHooks,
    current: impl Fn() -> Grants + Clone + 'static,
    logger: Logger,
) {
    let read = current.clone();
    apply.push_named(MODULE_ID, move |event, next, decision| {
        let grants = read();
        if grants.view() && grants.input(&event) {
            next.call(event)
        } else {
            skip(
                &logger,
                decision,
                "The pairing no longer permits the resulting input event",
            )
        }
    });
    feedback.push_named(MODULE_ID, move |(), next, decision| {
        let grants = current();
        if grants.view() && grants.allows(CONTROLLER) {
            next.call(())
        } else {
            // No controller is attached to this connection.
            decision.fulfill(Ok(Vec::new()))
        }
    });
}

fn skip(logger: &Logger, decision: &mut Decision, cause: &str) -> ProviderResult<()> {
    *decision = Decision::explained(
        logger,
        Warning::new(
            "Paired input skipped",
            cause,
            "The host discards this event and continues streaming",
        )
        .for_operation("client.input", FailureAction::Degrade),
    );
    Ok(())
}

/// A grant can change during delivery. Do not apply an event left in flight
/// against a newly opened device. The host reopens on a change of grants.
pub struct ViewOnly(pub Logger);

impl InputProvider for ViewOnly {
    fn apply(&mut self, _: InputEvent, decision: &mut Decision) -> ProviderResult<()> {
        skip(
            &self.0,
            decision,
            "This connection has no keyboard, mouse or gamepad route",
        )
    }
}
