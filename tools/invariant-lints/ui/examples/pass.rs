#![allow(dead_code)]
use streaming_host_network_reporting::{Condition, ReasonCode, Reporter};
use streaming_host_sdk::logging::Logger;
struct Feature {
    enabled: bool,
}
fn log_before(feature: &mut Feature, unavailable: bool, log: &Logger) {
    if unavailable {
        let _ = log.log_warning("HDR unavailable", "Setup failed", "HDR disabled");
        feature.enabled = false;
    }
}
fn log_after(feature: &mut Feature, unavailable: bool, log: &Logger) {
    if unavailable {
        feature.enabled = false;
        let _ = log.log_warning("HDR unavailable", "Setup failed", "HDR disabled");
    }
}
fn every_branch(feature: &mut Feature, unavailable: bool, choice: bool, log: &Logger) {
    if unavailable {
        feature.enabled = false;
        if choice {
            let _ = log.log_warning("HDR unavailable", "A failed", "Disabled");
        } else {
            let _ = log.log_warning("HDR unavailable", "B failed", "Disabled");
        }
    }
}
fn match_branch(feature: &mut Feature, unavailable: bool, log: &Logger) {
    match unavailable {
        true => {
            feature.enabled = false;
            let _ = log.log_warning("Unavailable", "Cause", "Disabled");
        }
        false => {}
    }
}
fn main() {
    let reporter = Reporter::new(|_, _| {});
    reporter.report(Condition::new(ReasonCode::HdrUnavailable));
}
#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    #[test]
    fn can_construct_failure_fixtures() {
        let mut feature = super::Feature { enabled: true };
        if feature.enabled {
            feature.enabled = false;
        }
    }
}

fn explained_transition(
    feature: &mut Feature,
    logger: &Logger,
) -> streaming_host_sdk::outcome::Decision {
    feature.enabled = false;
    streaming_host_sdk::outcome::Decision::explained(
        logger,
        streaming_host_sdk::logging::Warning::new(
            "HDR unavailable",
            "Device disconnected",
            "Output uses SDR",
        ),
    )
}
