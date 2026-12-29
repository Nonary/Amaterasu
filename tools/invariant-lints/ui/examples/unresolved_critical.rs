use streaming_host_network_reporting::ReasonCode;
use vibeshine::FallbackStatus;

fn assess(_reason: ReasonCode, _status: FallbackStatus) {}

fn prepare(display: Result<(), &'static str>) -> Result<(), &'static str> {
    display.inspect_err(|_| {
        assess(ReasonCode::CaptureNoViableBackend, FallbackStatus::Untested);
    })?;
    Ok(())
}

fn explicit_deferral(display: Result<(), &'static str>) -> Result<(), &'static str> {
    match display {
        Ok(()) => Ok(()),
        Err(error) => {
            assess(ReasonCode::CaptureNoViableBackend, FallbackStatus::Untested);
            Err(error)
        }
    }
}

fn main() {
    let _ = prepare(Err("active virtual peer"));
    let _ = explicit_deferral(Err("compositor unavailable"));
}
