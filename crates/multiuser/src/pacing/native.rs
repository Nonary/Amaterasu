//! The launch worker is the only writer. No executable-name matching, user
//! impersonation, priority change or machine-wide limiter fallback.
#![allow(unsafe_code)]
use super::{
    Controller, Engine, Process, Snapshot,
    channel::{self, Channel},
    measure,
};
#[cfg(test)]
use std::os::windows::io::AsRawHandle;
use std::{
    collections::BTreeMap,
    io,
    num::NonZeroUsize,
    os::windows::io::{FromRawHandle, OwnedHandle},
    ptr::null_mut,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use vibeshine_sdk::{
    frame_limiter::FrameRate,
    lifecycle::{Cancellation, ProviderContext},
    logging::Logger,
    session::Workload,
};
#[cfg(test)]
use windows_sys::Win32::System::JobObjects::IsProcessInJob;
use windows_sys::Win32::{
    Foundation::WAIT_TIMEOUT,
    System::{
        RemoteDesktop::{
            ProcessIdToSessionId, WTS_CURRENT_SERVER_HANDLE, WTSActive, WTSConnectState,
            WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSQuerySessionInformationW,
        },
        Threading::{
            OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE, WaitForSingleObject,
        },
    },
};

mod counters;

const NO_DATA: &str = "Windows GPU Engine running time or game presentation data is unavailable";
const NO_GAME: &str =
    "No single presenting game with the Amaterasu pacing add-on belongs to this application job";
const NO_SEAT: &str = "Only a connected, non-console Windows desktop can use the GPU budget";

pub fn readiness() -> &'static str {
    if !session(std::process::id()).is_some_and(connected) {
        return NO_SEAT;
    }
    if counters::Query::new()
        .and_then(|mut query| query.collect())
        .is_some()
    {
        "Graphics engine counters are visible. Game job membership and the pacing add-on are checked at launch"
    } else {
        "No readable graphics engine counters yet. Games will run without a GPU budget until counters are available"
    }
}

pub fn start(
    context: &ProviderContext,
    workload: Workload,
    rate: FrameRate,
    budget: u8,
    borrow: bool,
) -> io::Result<()> {
    if !(10..=100).contains(&budget) || rate.millihertz() < 10_000 {
        return Err(io::Error::other(
            "Invalid remote desktop GPU budget or ceiling",
        ));
    }
    let logger = context.logger().clone();
    let worker = context.spawn_helper(NonZeroUsize::MIN, move |job, cancel| {
        run(
            job,
            cancel,
            &logger,
            f64::from(rate.millihertz()) / 1000.,
            budget,
            borrow,
        );
    })?;
    worker
        .try_send(workload)
        .map_err(|_| io::Error::other("Seat pacing worker unavailable"))
}

fn session(pid: u32) -> Option<u32> {
    let mut id = 0;
    // SAFETY: id is writable for this synchronous query.
    (unsafe { ProcessIdToSessionId(pid, &mut id) } != 0).then_some(id)
}

pub(crate) fn connected(id: u32) -> bool {
    // SAFETY: query the local WTS server, check size before reading its
    // allocated enum, then return the buffer to WTS exactly once.
    unsafe {
        let console = WTSGetActiveConsoleSessionId();
        if id == 0 || id == console || console == u32::MAX {
            return false;
        }
        let mut data = null_mut();
        let mut bytes = 0;
        if WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            id,
            WTSConnectState,
            &mut data,
            &mut bytes,
        ) == 0
            || data.is_null()
        {
            return false;
        }
        let active =
            bytes as usize == size_of::<i32>() && data.cast::<i32>().read_unaligned() == WTSActive;
        WTSFreeMemory(data.cast());
        active
    }
}

#[cfg(test)]
fn job_check(job: &OwnedHandle) -> impl Fn(u32, u64) -> bool + '_ {
    move |pid, _| unsafe {
        let raw = OpenProcess(PROCESS_QUERY_INFORMATION, 0, pid);
        if raw.is_null() {
            return false;
        }
        let _pin = OwnedHandle::from_raw_handle(raw);
        let mut member = 0;
        IsProcessInJob(raw, job.as_raw_handle(), &mut member) != 0 && member != 0
    }
}

fn inspect(pid: u32, seat: u32, job: &dyn Fn(u32, u64) -> bool) -> Option<(Process, bool)> {
    // SAFETY: pin identity across session lookup, creation time and job
    // membership. Request only query and wait rights, never mutation.
    unsafe {
        // Match the application placement worker's job query rights only
        // for local candidates. Recheck the session on the pinned process.
        let query = if session(pid)? == seat {
            PROCESS_QUERY_INFORMATION
        } else {
            PROCESS_QUERY_LIMITED_INFORMATION
        };
        let raw = OpenProcess(query | PROCESS_SYNCHRONIZE, 0, pid);
        if raw.is_null() {
            return None;
        }
        let _pin = OwnedHandle::from_raw_handle(raw);
        let process = Process {
            pid,
            born: channel::creation(raw)?,
            session: session(pid)?,
        };
        let owned = process.session == seat && job(pid, process.born);
        (WaitForSingleObject(raw, 0) == WAIT_TIMEOUT).then_some((process, owned))
    }
}

struct Reading {
    time: Instant,
    snapshot: Snapshot,
    process: Process,
    frames: u64,
}

fn sample(
    rows: Vec<(u32, Engine, u64)>,
    seat: u32,
    job: &dyn Fn(u32, u64) -> bool,
) -> Result<(Reading, Channel), &'static str> {
    let mut snapshot = Snapshot::new();
    let mut seen = BTreeMap::new();
    let mut game = None;
    for (pid, engine, ticks) in rows {
        let identity = seen.entry(pid).or_insert_with(|| inspect(pid, seat, job));
        // A protected process can still occupy this engine. Keep its raw
        // counter separate from every verified identity (including a PID
        // later reused by our game). It can never own a channel or be
        // billed to this seat, and a single delta cannot prove contention.
        let (process, member) = identity.unwrap_or((
            Process {
                pid,
                born: 0,
                session: u32::MAX,
            },
            false,
        ));
        if snapshot.insert((engine, process), ticks).is_some() {
            return Err(NO_DATA);
        }
        if member
            && game.as_ref().is_none_or(|(owner, _)| *owner != process)
            && let Some(channel) = Channel::open(pid, process.born, false)
        {
            if game.is_some() {
                return Err(NO_GAME);
            }
            game = Some((process, channel));
        }
    }
    let (process, channel) = game.ok_or(NO_GAME)?;
    let frames = channel.page().frames.load(Ordering::Relaxed);
    Ok((
        Reading {
            time: Instant::now(),
            snapshot,
            process,
            frames,
        },
        channel,
    ))
}

struct Active {
    channel: Channel,
    previous: Reading,
    engine: Option<Engine>,
    controller: Controller,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.channel.page().clear();
    }
}

impl Active {
    fn observe(
        &mut self,
        next: Reading,
        still_connected: impl FnOnce() -> bool,
        logger: &Logger,
    ) -> Result<bool, &'static str> {
        let seconds = next.time.duration_since(self.previous.time).as_secs_f64();
        if seconds < 0.35 {
            return Ok(false);
        }
        let frames = next
            .frames
            .checked_sub(self.previous.frames)
            .ok_or(NO_DATA)?;
        let fps = frames as f64 / seconds;
        if !(4.0..=3000.).contains(&fps) {
            return Err(NO_DATA);
        }
        let (engine, load) = measure(
            &self.previous.snapshot,
            &next.snapshot,
            next.process,
            seconds,
        )
        .ok_or(NO_DATA)?;
        self.previous = next;
        if self.engine.is_some_and(|old| old != engine) {
            self.controller.reset_trend();
            self.controller.healthy_fps = 0.;
            self.controller.recover_to = None;
            self.controller.borrowing = false;
        }
        let first = self.engine.replace(engine).is_none();
        let before = self.controller.cap;
        let cap = self.controller.update(load, fps);
        if still_connected() {
            self.channel.page().publish(cap);
            if first || before != cap {
                let _ = logger.debug(format!("Seat pacing GPU {:x}/{} engine {}: game {:.1}%, seat {:.1}%, total {:.1}%, delivered {:.1} fps, ceiling {:.1} fps",
                    engine.luid, engine.physical, engine.node, load.game, load.seat, load.total, fps, cap));
            }
            return Ok(true);
        }
        Err(NO_SEAT)
    }
}

fn run(
    workload: Workload,
    cancel: &Cancellation,
    logger: &Logger,
    ceiling: f64,
    budget: u8,
    borrow: bool,
) {
    let seat = session(std::process::id()).unwrap_or(0);
    let mut query = None;
    let mut active: Option<Active> = None;
    let mut warning = None;
    let mut generation = None;
    let mut started = Instant::now();
    while !cancel.is_cancelled() {
        let current = workload.generation();
        if current != generation {
            active = None;
            query = None;
            warning = None;
            generation = current;
            started = Instant::now();
        }
        if generation.is_none() {
            std::thread::park_timeout(Duration::from_millis(100));
            continue;
        }
        let result = (|| {
            if !connected(seat) {
                return Err(NO_SEAT);
            }
            if query.is_none() {
                query = counters::Query::new();
            }
            let rows = query
                .as_mut()
                .and_then(counters::Query::collect)
                .ok_or(NO_DATA)?;
            let (next, channel) = sample(rows, seat, &|pid, born| {
                generation.is_some_and(|g| workload.owns(g, pid, born))
            })?;
            if let Some(game) = active.as_mut()
                && game.previous.process == next.process
            {
                return game.observe(
                    next,
                    || {
                        connected(seat)
                            && workload.generation() == generation
                            && !cancel.is_cancelled()
                    },
                    logger,
                );
            }
            active = Some(Active {
                channel,
                previous: next,
                engine: None,
                controller: Controller::new(ceiling, budget, borrow),
            });
            Ok(false)
        })();
        if workload.generation() != generation || cancel.is_cancelled() {
            continue;
        }
        let mut interval = Duration::from_millis(100);
        match result {
            Ok(true) => {
                if warning.take().is_some() {
                    let _ = logger.info("The seat pacing add-on is presenting again and the GPU budget is available");
                }
            }
            Ok(false) => (),
            Err(reason) => {
                active = None;
                if reason == NO_DATA {
                    query = None;
                }
                if reason != NO_GAME || started.elapsed() > Duration::from_secs(8) {
                    if warning != Some(reason) && !cancel.is_cancelled() {
                        let _ = logger.log_warning(
                            "Multiuser frame pacing unavailable",
                            reason,
                            "The game continues without an Amaterasu limit while this seat retries",
                        );
                        warning = Some(reason);
                    }
                    interval = Duration::from_secs(1);
                }
            }
        }
        if !cancel.is_cancelled() {
            std::thread::park_timeout(interval);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::windows::io::FromRawHandle,
        process::{Command, Stdio},
    };
    use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};

    #[test]
    fn same_executable_in_two_jobs_only_receives_its_own_period() {
        // Launch two inert copies of this test binary and simulate the
        // presentation pages. Job membership and process identity are real.
        let mut children = Vec::new();
        for _ in 0..2 {
            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "pacing::native::tests::waiting_game",
                    "--ignored",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            // SAFETY: local independent job, fresh child handles owned here.
            let job = unsafe {
                let raw = CreateJobObjectW(null_mut(), std::ptr::null());
                assert!(!raw.is_null());
                let job = OwnedHandle::from_raw_handle(raw);
                assert_ne!(AssignProcessToJobObject(raw, child.as_raw_handle()), 0);
                job
            };
            let born = channel::creation(child.as_raw_handle()).unwrap();
            let channel = Channel::open(child.id(), born, true).unwrap();
            children.push((child, job, channel));
        }
        let engine = Engine {
            luid: 1,
            physical: 0,
            node: 0,
        };
        let rows: Vec<_> = children
            .iter()
            .map(|(child, _, _)| (child.id(), engine, 1))
            .collect();
        let seat = session(std::process::id()).unwrap();
        for (index, (child, job, _)) in children.iter().enumerate() {
            assert!(sample(rows.clone(), seat + 1, &job_check(job)).is_err());
            let (identity, own) = inspect(child.id(), seat, &job_check(job)).expect("child alive");
            assert_eq!(identity.session, seat);
            assert_eq!(
                identity.born,
                channel::creation(child.as_raw_handle()).unwrap()
            );
            assert!(own, "job membership: {}", io::Error::last_os_error());
            assert!(Channel::open(identity.pid, identity.born, false).is_some());
            let (reading, writer) = sample(rows.clone(), seat, &job_check(job)).unwrap();
            assert_eq!(reading.process.pid, child.id());
            writer.page().publish(50.);
            assert_eq!(
                children[index].2.page().period(),
                Some(Duration::from_millis(20))
            );
            assert_eq!(children[1 - index].2.page().period(), None);
            writer.page().clear();
        }
        // Keep both caps active at once, then drop only the first lease.
        let mut writers = Vec::new();
        for (index, (_, job, _)) in children.iter().enumerate() {
            let (previous, channel) = sample(rows.clone(), seat, &job_check(job)).unwrap();
            let mut active = Active {
                channel,
                previous,
                engine: None,
                controller: Controller::new([50., 80.][index], 60, false),
            };
            let mut next_rows = rows.clone();
            next_rows[index].2 += 1_000_000;
            // An inaccessible PID can affect physical headroom only.
            next_rows.push((u32::MAX, engine, 1_000_000));
            active.previous.snapshot.insert(
                (
                    engine,
                    Process {
                        pid: u32::MAX,
                        born: 0,
                        session: u32::MAX,
                    },
                ),
                0,
            );
            let (mut next, _) = sample(next_rows, seat, &job_check(job)).unwrap();
            next.time = active.previous.time + Duration::from_millis(500);
            next.frames = 25;
            let (_, load) =
                measure(&active.previous.snapshot, &next.snapshot, next.process, 0.5).unwrap();
            assert_eq!((load.game, load.seat, load.total), (20., 20., 40.));
            assert!(
                active
                    .observe(next, || true, &Logger::new(|_| Ok(())))
                    .unwrap()
            );
            writers.push(active);
        }
        assert_eq!(
            children[0].2.page().period(),
            Some(Duration::from_millis(20))
        );
        assert_eq!(
            children[1].2.page().period(),
            Some(Duration::from_micros(12_500))
        );
        drop(writers.remove(0));
        assert_eq!(children[0].2.page().period(), None);
        assert!(children[1].2.page().period().is_some());
        drop(writers);
        assert_eq!(children[1].2.page().period(), None);
        for (mut child, job, _) in children {
            drop(child.stdin.take());
            assert!(child.wait().unwrap().success());
            assert!(sample(rows.clone(), seat, &job_check(&job)).is_err());
        }
    }

    #[test]
    #[ignore = "child fixture held by the parent test's input pipe"]
    fn waiting_game() {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
    }
}
