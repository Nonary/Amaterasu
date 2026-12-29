use ReasonCode::CaptureNoViableBackend as CaptureFailure;
use streaming_host_network_reporting::{Classification, Condition, ReasonCode, Reporter};

fn main() {
    let report = Reporter::new(|_, _| {});
    report.report(
        Condition::new(CaptureFailure)
            .with_error("The requested window has no remaining capture route"),
    );
    report.report(Condition::new(ReasonCode::EncoderNoViableBackend));
    let _new_critical_classification = Classification::Critical;
}
