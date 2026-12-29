#![allow(dead_code)]
use streaming_host_sdk::logging::Logger;
struct Feature {
    enabled: bool,
}
fn missing(feature: &mut Feature, unavailable: bool) {
    if unavailable {
        feature.enabled = false;
    }
}
fn wrong_branch(feature: &mut Feature, unavailable: bool, log: &Logger) {
    if unavailable {
        feature.enabled = false;
    } else {
        let _ = log.log_warning("Unavailable", "Cause", "Disabled");
    }
}
fn partial_log(feature: &mut Feature, unavailable: bool, sometimes: bool, log: &Logger) {
    if unavailable {
        feature.enabled = false;
        if sometimes {
            let _ = log.log_warning("Unavailable", "Cause", "Disabled");
        }
    }
}
fn early_return(feature: &mut Feature, unavailable: bool, stop: bool, log: &Logger) {
    if unavailable {
        feature.enabled = false;
        if stop {
            return;
        }
        let _ = log.log_warning("Unavailable", "Cause", "Disabled");
    }
}
fn uncalled_closure(feature: &mut Feature, unavailable: bool, log: &Logger) {
    if unavailable {
        feature.enabled = false;
        let _not_called = || log.log_warning("Unavailable", "Cause", "Disabled");
    }
}
fn unrelated_logger(feature: &mut Feature, unavailable: bool) {
    struct Fake;
    impl Fake {
        fn log_warning(&self) {}
    }
    if unavailable {
        feature.enabled = false;
        Fake.log_warning();
    }
}
fn main() {}
