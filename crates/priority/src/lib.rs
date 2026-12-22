//! Elevated scheduling for latency-critical streaming work.
//!
//! A Linux GPU driver can reserve high-priority queues for a thread that holds
//! `CAP_SYS_NICE` while it creates the device. The installed launcher passes
//! that single capability to the core. [`adopt`] moves it to one internal
//! thread and drops it from the thread that starts everything else, so plugins,
//! launched games and other processes never receive it. [`run`] performs one
//! creation call with it.
//!
//! Without the capability, or on another platform, the same calls run at
//! normal priority on the caller's thread.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{adopt, available, hand_to_exec, raise_current_thread, run};

#[cfg(not(target_os = "linux"))]
mod other {
    pub fn adopt() -> std::io::Result<bool> {
        Ok(false)
    }

    pub fn available() -> bool {
        false
    }

    pub fn raise_current_thread() -> bool {
        false
    }

    pub fn run<R: Send + 'static>(work: impl FnOnce() -> R + Send + 'static) -> R {
        work()
    }
}
#[cfg(not(target_os = "linux"))]
pub use other::{adopt, available, raise_current_thread, run};
