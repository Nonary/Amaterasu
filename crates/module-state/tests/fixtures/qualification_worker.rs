//! Standalone test image for service sessions. Linking the broker here
//! would also load display DLLs before the worker can read its first request.
#[cfg(any(target_os = "linux", windows))]
mod display_probe;
#[cfg(any(target_os = "linux", windows))]
mod isolation_probe;
#[cfg(any(target_os = "linux", windows))]
mod network_probe;

#[cfg(any(target_os = "linux", windows))]
fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use vibeshine_sdk::privileges::{EffectiveGrants, Level};
    let grants = EffectiveGrants::from_env()?.ok_or("missing qualification grants")?;
    match grants.level() {
        Level::User | Level::Admin if network_probe::handles(&grants) => {
            network_probe::serve(&grants)
        }
        Level::User
            if grants.allows(
                display_probe::OPEN.interface,
                1,
                display_probe::OPEN.operation,
            ) =>
        {
            display_probe::worker(grants)
        }
        Level::User => isolation_probe::worker(),
        Level::Admin => display_probe::worker(grants),
        Level::Root => Err("unexpected Root worker".into()),
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn main() {}
