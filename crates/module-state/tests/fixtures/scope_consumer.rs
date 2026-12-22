//! One unavailable create layer must leave release usable and cannot be bypassed.
use std::time::{Duration, Instant};
use vibeshine_sdk::{
    Worker,
    interfaces::{InterfaceError, Requirement, Services, call},
    state::StateStore,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    Worker::run_with_context(|services, _, decision| {
        let display = Requirement::new("example.virtual-display", 1, 0);
        assert_eq!(services.resolve(&display)?.operations, ["release"]);
        // The outer layer would synthesize a handle for this request.
        assert_eq!(
            services.invoke(&display, "create", r#"{"width":0,"height":720}"#),
            Err(InterfaceError::Unavailable)
        );
        assert_eq!(
            services.invoke(&display, "resize", "null"),
            Err(InterfaceError::Denied)
        );
        assert!(!call::<_, bool>(services, &display, "release", &0u64)?);

        services.put("scope-check-ready", b"1")?;
        let deadline = Instant::now() + Duration::from_secs(15);
        while services.get("scope-check-continue")?.is_none() {
            assert!(Instant::now() < deadline, "credential check timed out");
            std::thread::sleep(Duration::from_millis(20));
        }
        *decision = vibeshine_sdk::outcome::Decision::fulfilled();
        Ok(())
    })
}
