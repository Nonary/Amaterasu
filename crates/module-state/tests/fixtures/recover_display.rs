//! Signed consumer used by the operator CLI integration test.
use vibeshine_sdk::Worker;
use vibeshine_sdk::interfaces::{Requirement, call};
use vibeshine_sdk::logging::{FailureAction, Warning, worker};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    Worker::run_with_context(|services, _, decision| {
        let display = Requirement::new("example.virtual-display", 1, 0);
        let stale_handle = 0u64;
        let released: bool = call(services, &display, "release", &stale_handle)?;
        assert!(
            !released,
            "a new session must reject the stale display handle"
        );
        worker::logger().record_warning(
            Warning::new(
                "Could not restore the previous virtual display",
                "The saved display handle is unavailable",
                "The consumer will request a replacement virtual screen.",
            )
            .for_operation("display.restore", FailureAction::UseFallback),
        )?;
        let mode = std::collections::BTreeMap::from([("width", 1280u16), ("height", 720)]);
        let replacement: u64 = call(services, &display, "create", &mode)?;
        assert!(call::<_, bool>(
            services,
            &display,
            "release",
            &replacement
        )?);
        *decision = vibeshine_sdk::outcome::Decision::fulfilled();
        Ok(())
    })
}
