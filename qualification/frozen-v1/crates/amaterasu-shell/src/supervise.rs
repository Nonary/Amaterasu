//! Bound the first launch of a newly selected generation. The OS service
//! manager owns normal restarts. On an interrupted trial the journal still
//! selects the old generation and burns the candidate's release sequence.
use crate::{
    Result, load,
    store::{Locked, Store},
};
use std::{
    env, fs,
    process::{Child, Command},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

static STOP: AtomicBool = AtomicBool::new(false);
const BUDGET: Duration = Duration::from_secs(45);
const STABLE: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(40);

pub fn child(store: &Store, parent: &str, ticket: &str, args: &[String]) -> Result<i32> {
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{Signal, getppid, set_parent_process_death_signal};
        set_parent_process_death_signal(Some(Signal::KILL))?;
        if getppid().is_none_or(|p| p.as_raw_nonzero().get().to_string() != parent) {
            return Err("lost trial supervisor".into());
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = parent;
    let graph = store.trial(ticket)?;
    if !graph.entry().activates(args) || graph.entry().attached == Some(true) {
        return Err("invalid activation command".into());
    }
    let _lease = store.lease(&graph)?;
    load::run(store, &graph, args, Some(store.marker(ticket)))
}

struct Trial(Child);

impl Drop for Trial {
    fn drop(&mut self) {
        // Also reap on failed handoff, signal setup or commit errors.
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

impl Trial {
    fn stop(&mut self) {
        #[cfg(unix)]
        {
            use rustix::process::{Pid, Signal, kill_process};
            if let Some(pid) = Pid::from_raw(self.0.id() as i32) {
                let _ = kill_process(pid, Signal::TERM);
            }
        }
        #[cfg(windows)]
        let _ = self.0.kill();
    }

    fn wait(&mut self) -> Result<i32> {
        let mut stopping = None;
        loop {
            if let Some(status) = self.0.try_wait()? {
                return Ok(status.code().unwrap_or(1));
            }
            if STOP.load(Ordering::Acquire) {
                if stopping.is_none() {
                    self.stop();
                    stopping = Some(Instant::now());
                }
                if stopping.is_some_and(|start| start.elapsed() > Duration::from_secs(12)) {
                    return Err("trial child did not stop".into());
                }
            }
            thread::sleep(POLL);
        }
    }
}

pub fn activate(mut locked: Locked<'_>, args: &[String]) -> Result<i32> {
    let ticket = locked.start_trial()?;
    let marker = locked.store.marker(&ticket);
    let mut command = Command::new(env::current_exe()?);
    command
        .arg("--generation-trial")
        .arg(std::process::id().to_string())
        .arg(ticket)
        .args(args);
    #[cfg(unix)]
    ctrlc::try_set_handler(|| STOP.store(true, Ordering::Release))?;
    let result = (|| -> Result<Trial> {
        let mut child = Trial(command.spawn()?);
        #[cfg(windows)]
        let _job = windows::guard(&child.0)?;
        let started = Instant::now();
        let mut ready = None;
        while started.elapsed() < BUDGET && !STOP.load(Ordering::Acquire) {
            if let Some(status) = child.0.try_wait()? {
                return Err(format!("candidate exited before readiness ({status})").into());
            }
            if fs::read(&marker).is_ok_and(|bytes| bytes == b"ready")
                && ready.get_or_insert_with(Instant::now).elapsed() >= STABLE
            {
                #[cfg(windows)]
                _job.release()?;
                return Ok(child);
            }
            thread::sleep(POLL);
        }
        child.stop();
        Err("trial interrupted or readiness deadline exceeded".into())
    })();
    match result {
        Ok(mut trial) => {
            locked.accept()?;
            drop(locked);
            trial.wait()
        }
        Err(reason) => {
            locked.reject()?;
            drop(locked);
            if STOP.load(Ordering::Acquire) {
                return Ok(0);
            }
            eprintln!("Trial failed ({reason}). Restarting the last verified generation.");
            let mut original = Command::new(env::current_exe()?);
            original.args(args);
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                Err(original.exec().into())
            }
            #[cfg(windows)]
            Ok(original.status()?.code().unwrap_or(1))
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows {
    use crate::Result;
    use std::{
        io,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::Child,
        ptr,
    };
    use windows_sys::Win32::System::JobObjects::*;

    pub struct Guard(OwnedHandle);

    impl Guard {
        fn limit(&self, flags: u32) -> Result<()> {
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = flags;
            // SAFETY: the job handle and initialized structure are valid for this call.
            if unsafe {
                SetInformationJobObject(
                    self.0.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    size_of_val(&info) as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error().into());
            }
            Ok(())
        }
        pub fn release(&self) -> Result<()> {
            self.limit(0)
        }
    }

    pub fn guard(child: &Child) -> Result<Guard> {
        // SAFETY: null arguments create a private unnamed job. The owned
        // wrapper closes its handle on every failure or completed handoff.
        let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        let guard = Guard(unsafe { OwnedHandle::from_raw_handle(raw) });
        guard.limit(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
        if unsafe { AssignProcessToJobObject(raw, child.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(guard)
    }
}

// A service dispatcher or short-lived process receiving inherited handles
// may require the exact PID that the OS launched. Run that entry in place.
// Persist the trial before loading. The supervisor thread owns the selection
// lock until readiness. A crash leaves the original generation selected.
use std::sync::{OnceLock, mpsc};
enum Notification {
    Ready(mpsc::SyncSender<bool>),
    Exited,
}
static DISPATCH: OnceLock<mpsc::Sender<Notification>> = OnceLock::new();

pub fn is_attached() -> bool {
    DISPATCH.get().is_some()
}

pub fn confirm_attached() -> bool {
    let (reply, result) = mpsc::sync_channel(1);
    DISPATCH.get().is_some_and(|events| {
        events.send(Notification::Ready(reply)).is_ok()
            && result.recv_timeout(BUDGET).unwrap_or(false)
    })
}

pub fn attached(mut locked: Locked<'_>, args: &[String]) -> Result<i32> {
    let store = locked.store;
    let ticket = locked.start_trial()?;
    let graph = store.trial(&ticket)?;
    let _lease = store.lease(&graph)?;
    let (events, received) = mpsc::channel();
    DISPATCH
        .set(events.clone())
        .map_err(|_| "entry already running")?;
    thread::scope(|scope| {
        // Only the product thread may receive a service shutdown. In
        // particular a signalfd-based service must not be killed mid-cleanup
        // via delivery to the short-lived supervisor.
        #[cfg(unix)]
        let original = {
            use nix::sys::signal::{SigSet, SigmaskHow, Signal};
            let mut blocked = SigSet::empty();
            blocked.add(Signal::SIGTERM);
            blocked.thread_swap_mask(SigmaskHow::SIG_BLOCK)?
        };
        let handoff = scope.spawn(move || -> Result<()> {
            match received.recv_timeout(BUDGET) {
                Ok(Notification::Ready(reply)) => {
                    let result = locked.accept();
                    let _ = reply.send(result.is_ok());
                    result
                }
                Ok(Notification::Exited) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    locked.reject()?;
                    Err("entry stopped before confirming readiness".into())
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let _ = locked.reject();
                    eprintln!("Entry failed to confirm readiness. Restoring the prior generation.");
                    // Unloading under live threads is unsafe. The OS supervisor
                    // starts the known-good selection in a fresh process.
                    std::process::exit(1)
                }
            }
        });
        #[cfg(unix)]
        if let Err(error) = original.thread_set_mask() {
            let _ = events.send(Notification::Exited);
            return Err(error.into());
        }
        let result = load::run(store, &graph, args, None);
        let _ = events.send(Notification::Exited);
        let outcome = handoff.join().map_err(|_| "entry supervisor stopped")?;
        let code = result?;
        outcome?;
        Ok(code)
    })
}
