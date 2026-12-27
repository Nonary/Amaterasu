//! Host supervision budget shared by in-process layers and isolated workers.
use std::time::Duration;
pub use vibeshine_sdk::lifecycle::{CLEANUP_GRACE, warn_within};
pub use vibeshine_sdk::logging::worker_logger;

// Match the SDK's short flush window. Leave time to release resources even
// when the layer is already draining and the diagnostic sink has stalled.
pub(crate) const FAILURE_LOG_GRACE: Duration = Duration::from_millis(25);
