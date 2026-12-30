use rustix::thread::{
    CapabilitySet, CapabilitySets, Pid, capabilities, clear_ambient_capability_set,
    configure_capability_in_ambient_set, gettid, set_capabilities,
};
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::Builder;

const NICE: CapabilitySet = CapabilitySet::SYS_NICE;
/// Ahead of ordinary work in this service, without realtime scheduling that
/// could starve the desktop if a driver call spins.
const STREAM_NICE: i32 = -10;

type Work = Box<dyn FnOnce() + Send>;
type Job = Arc<Mutex<Option<Work>>>;

static ELEVATOR: OnceLock<Sender<Job>> = OnceLock::new();

/// Take ownership of an inherited `CAP_SYS_NICE`. Call this first in `main`,
/// before any other thread exists: capabilities belong to threads, and later
/// threads copy them from their creator.
///
/// Returns whether elevated scheduling is available. An error means that the
/// capability could not be dropped from this thread, so the caller must not
/// continue to start plugins or applications.
pub fn adopt() -> io::Result<bool> {
    let held = capabilities(None)?;
    if held.permitted != NICE {
        // An unprivileged process has nothing to confine. One started with
        // broader privileges, such as root, keeps the setup it was given.
        return Ok(held.effective.contains(NICE));
    }
    let (sender, jobs) = channel::<Job>();
    let (ready, started) = channel();
    let elevator = Builder::new().name("vibe-elevate".into()).spawn(move || {
        let held = clear_ambient_capability_set().and_then(|()| keep(NICE));
        if ready.send(held.is_ok()).is_err() || held.is_err() {
            return;
        }
        for job in jobs {
            // Device creation can stall inside a driver. Give each call its
            // own thread so that one stream cannot hold up another.
            let work = job.clone();
            if Builder::new()
                .name("vibe-elevated".into())
                .spawn(move || perform(&work))
                .is_err()
            {
                perform(&job);
            }
        }
    });
    let elevated = elevator.is_ok() && started.recv() == Ok(true);
    // Clearing these sets also stops every later exec from passing it on.
    clear_ambient_capability_set()?;
    keep(CapabilitySet::empty())?;
    if elevated {
        let _ = ELEVATOR.set(sender);
    }
    Ok(elevated)
}

fn keep(set: CapabilitySet) -> rustix::io::Result<()> {
    set_capabilities(
        None,
        CapabilitySets {
            effective: set,
            permitted: set,
            inheritable: CapabilitySet::empty(),
        },
    )
}

fn perform(job: &Job) {
    let work = job.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(work) = work {
        work();
    }
}

/// Whether [`run`] can request elevated scheduling.
pub fn available() -> bool {
    ELEVATOR.get().is_some() || capabilities(None).is_ok_and(|held| held.effective.contains(NICE))
}

/// Run `work` where it may request elevated scheduling and wait for it. It can
/// run on another thread, so it must not depend on the caller's thread state.
pub fn run<R: Send + 'static>(work: impl FnOnce() -> R + Send + 'static) -> R {
    let Some(elevator) = ELEVATOR.get() else {
        return work();
    };
    let (done, result) = channel();
    let job: Job = Arc::new(Mutex::new(Some(Box::new(move || {
        let _ = done.send(catch_unwind(AssertUnwindSafe(work)));
    }))));
    if elevator.send(job.clone()).is_err() {
        perform(&job);
    }
    drop(job);
    match result.recv() {
        Ok(Ok(value)) => value,
        Ok(Err(panic)) => resume_unwind(panic),
        Err(_) => unreachable!("every accepted job is performed"),
    }
}

/// Schedule the calling thread ahead of other work in this service. Threads
/// and processes that it starts later return to normal priority.
pub fn raise_current_thread() -> bool {
    if !available() {
        return false;
    }
    let thread = gettid();
    run(move || raise(thread))
}

#[allow(unsafe_code)]
fn raise(thread: Pid) -> bool {
    let attributes = libc::sched_attr {
        size: size_of::<libc::sched_attr>() as u32,
        sched_policy: libc::SCHED_OTHER as u32,
        sched_flags: libc::SCHED_FLAG_RESET_ON_FORK as u64,
        sched_nice: STREAM_NICE,
        sched_priority: 0,
        sched_runtime: 0,
        sched_deadline: 0,
        sched_period: 0,
    };
    // SAFETY: the kernel only reads this initialized structure, whose size
    // field matches it, during the call. The waiting thread is alive.
    unsafe {
        libc::syscall(
            libc::SYS_sched_setattr,
            thread.as_raw_nonzero().get(),
            &raw const attributes,
            0,
        ) == 0
    }
}

/// Let the next `exec` of an ordinary program keep `CAP_SYS_NICE`. Unlike a
/// capability on the program's own file, this leaves the dynamic linker's
/// secure mode off, which NVIDIA's runtime libraries need to find each other.
pub fn hand_to_exec() -> io::Result<()> {
    let mut held = capabilities(None)?;
    if !held.permitted.contains(NICE) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "this launcher was not installed with CAP_SYS_NICE",
        ));
    }
    held.inheritable |= NICE;
    set_capabilities(None, held)?;
    configure_capability_in_ambient_set(NICE, true)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_runs_in_place_without_the_capability() {
        let caller = std::thread::current().id();
        assert_eq!(run(move || std::thread::current().id()), caller);
    }

    #[test]
    fn an_unavailable_priority_change_is_reported() {
        if !available() {
            assert!(!raise_current_thread());
            assert!(hand_to_exec().is_err());
        }
    }
}
