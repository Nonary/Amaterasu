//! Linux launcher process tracking adapted from Amaterasu's working tree
//! based on 4d6069f3febc (tracker source blob f7c533db374f).
use std::path::Path;
use std::time::{Duration, Instant};

#[cfg(test)]
const TEST_STOP_GRACE: Duration = Duration::from_secs(2);
const STOP_CONFIRMATION_TIMEOUT: Duration = Duration::from_secs(10);
const GAME_ASSOCIATION_WINDOW: Duration = Duration::from_secs(15);
const GAME_EXIT_SETTLE: Duration = Duration::from_secs(1);

/// Steam may replace an install-tree helper with the actual game. Only fresh
/// successful scans can establish that the process tree stayed empty.
#[derive(Default)]
struct GameAbsence {
    empty_since: Option<Instant>,
    confirmed: bool,
}

impl GameAbsence {
    fn observe(&mut self, now: Instant, launch_started: Instant, empty: bool) {
        if !empty {
            *self = Self::default();
            return;
        }
        let first_empty = *self.empty_since.get_or_insert(now);
        self.confirmed = now.saturating_duration_since(launch_started) >= GAME_ASSOCIATION_WINDOW
            && now.saturating_duration_since(first_empty) >= GAME_EXIT_SETTLE;
    }

    fn in_handoff(&self) -> bool {
        self.empty_since.is_some() && !self.confirmed
    }

    /// A stop requested while the monitor is waiting for a successor keeps
    /// ownership of that launch until a new scan resolves the handoff.
    fn wait_on_stop(&mut self, now: Instant, launch_started: Instant, associated: bool) -> bool {
        if !associated {
            return now.saturating_duration_since(launch_started) < GAME_ASSOCIATION_WINDOW;
        }
        if self.in_handoff() {
            self.observe(now, launch_started, true);
        }
        self.in_handoff()
    }
}

#[cfg(test)]
#[test]
fn steam_natural_exit_needs_sustained_absence_after_launch() {
    let started = Instant::now();
    let mut absence = GameAbsence::default();
    absence.observe(started, started, true);
    absence.observe(started + GAME_EXIT_SETTLE, started, true);
    assert!(!absence.confirmed);
    let game_started = started + GAME_ASSOCIATION_WINDOW;
    absence.observe(game_started, started, false);
    let disappeared = game_started + Duration::from_secs(30);
    absence.observe(disappeared, started, true);
    assert!(!absence.confirmed);
    absence.observe(disappeared + GAME_EXIT_SETTLE, started, true);
    assert!(absence.confirmed);
}

/// Retirement requires a successful snapshot proving no attributed game remains.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SteamStopProgress {
    Pending,
    Complete,
    Failed(&'static str),
}

pub(super) struct Tracker(linux::Tracker);

pub(super) enum Retirement {
    Complete,
    Unattributed,
    Unconfirmed,
}

impl Tracker {
    pub(super) fn begin(directory: &Path, steam_id: Option<&str>) -> Option<Self> {
        linux::Tracker::begin(directory, steam_id).map(Self)
    }

    pub(super) fn game_exited(&mut self) -> bool {
        self.0.observe(Instant::now());
        self.0.was_associated() && self.0.absence.confirmed
    }

    pub(super) fn stop(mut self, grace: Duration) -> Retirement {
        if self.0.was_associated() && self.0.absence.confirmed {
            return Retirement::Complete;
        }
        let now = Instant::now();
        let deadline = now + GAME_ASSOCIATION_WINDOW + grace + STOP_CONFIRMATION_TIMEOUT;
        self.0.prepare_shutdown(deadline);
        let mut progress = self.0.request_stop(now, grace);
        let mut requested = !matches!(progress, SteamStopProgress::Failed(_));
        while progress != SteamStopProgress::Complete && Instant::now() < deadline {
            if matches!(
                progress,
                SteamStopProgress::Failed("steam_process_stop_timed_out")
            ) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            let now = Instant::now();
            progress = if requested {
                self.0.advance_stop(now)
            } else {
                let result = self.0.request_stop(now, grace);
                requested = !matches!(result, SteamStopProgress::Failed(_));
                result
            };
        }
        if progress != SteamStopProgress::Complete {
            self.0.force_shutdown();
        }
        // Close scan intake. The provider worker owns this tracker and its join.
        self.0.poll_scanner_shutdown();
        match progress {
            SteamStopProgress::Complete if self.0.was_associated() => Retirement::Complete,
            SteamStopProgress::Complete => Retirement::Unattributed,
            SteamStopProgress::Pending | SteamStopProgress::Failed(_) => Retirement::Unconfirmed,
        }
    }
}

mod linux {
    #[path = "scanner.rs"]
    mod scanner;
    #[cfg(test)]
    use super::{GAME_ASSOCIATION_WINDOW, TEST_STOP_GRACE};
    use super::{Instant, STOP_CONFIRMATION_TIMEOUT, SteamStopProgress};
    use rustix::process::{Pid, PidfdFlags, Signal, geteuid, pidfd_open, pidfd_send_signal};
    use scanner::ProcessScanner;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::io::{self, Read};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    const MAX_PROCESS_SCAN: usize = 131_072;
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    struct Identity {
        pid: u32,
        start_ticks: u64,
    }

    #[derive(Clone, Debug)]
    struct Process {
        identity: Identity,
        user_id: u32,
        parent_id: u32,
        executable: Option<PathBuf>,
        working_directory: Option<PathBuf>,
        steam_app_id: Option<String>,
    }

    #[derive(Default)]
    struct ProcessSnapshot {
        processes: Vec<Process>,
        indeterminate_pids: BTreeMap<u32, Option<Identity>>,
    }

    impl From<Vec<Process>> for ProcessSnapshot {
        fn from(processes: Vec<Process>) -> Self {
            Self {
                processes,
                indeterminate_pids: BTreeMap::new(),
            }
        }
    }

    pub(super) struct Tracker {
        install_root: PathBuf,
        steam_id: Option<String>,
        user_id: u32,
        baseline: BTreeMap<u32, Option<u64>>,
        tracked: BTreeMap<u32, Identity>,
        started_at: Instant,
        next_scan_at: Instant,
        scanner: ProcessScanner,
        associated: bool,
        pub(super) absence: super::GameAbsence,
        stopping_at: Option<Instant>,
        stop_grace: Duration,
        shutdown_deadline: Option<Instant>,
    }

    impl Tracker {
        pub(super) fn poll_scanner_shutdown(&mut self) -> bool {
            self.scanner.poll_shutdown()
        }

        pub(super) fn begin(install_directory: &Path, steam_id: Option<&str>) -> Option<Self> {
            if !install_directory.is_absolute() {
                return None;
            }
            let install_root = install_directory.canonicalize().ok()?;
            if !install_root.is_dir() || install_root == Path::new("/") {
                return None;
            }
            let user_id = effective_user_id();
            let snapshot = scan_processes(&install_root)?;
            let baseline = snapshot
                .processes
                .into_iter()
                .filter(|process| process.user_id == user_id)
                .map(|process| (process.identity.pid, Some(process.identity.start_ticks)))
                .chain(
                    snapshot
                        .indeterminate_pids
                        .into_iter()
                        .map(|(pid, identity)| {
                            (pid, identity.map(|identity| identity.start_ticks))
                        }),
                )
                .collect();
            Some(Self {
                scanner: ProcessScanner::start(install_root.clone())?,
                install_root,
                steam_id: steam_id.map(str::to_owned),
                user_id,
                baseline,
                tracked: BTreeMap::new(),
                started_at: Instant::now(),
                next_scan_at: Instant::now(),
                associated: false,
                absence: Default::default(),
                stopping_at: None,
                stop_grace: Duration::ZERO,
                shutdown_deadline: None,
            })
        }

        pub(super) fn observe(&mut self, now: Instant) {
            if let Some(snapshot) = self.scanner.poll() {
                if let Some(processes) = snapshot {
                    self.refresh_snapshot(&processes);
                    self.absence
                        .observe(now, self.started_at, self.tracked.is_empty());
                } else {
                    self.absence = Default::default();
                }
            }
            if now >= self.next_scan_at {
                if !self.scanner.request() {
                    self.absence = Default::default();
                }
                self.next_scan_at = now + Duration::from_millis(250);
            }
        }

        pub(super) fn was_associated(&self) -> bool {
            self.associated
        }

        pub(super) fn prepare_shutdown(&mut self, deadline: Instant) {
            let deadline = self
                .shutdown_deadline
                .map_or(deadline, |current| current.min(deadline));
            self.shutdown_deadline = Some(deadline);
            if let Some(stopping_at) = &mut self.stopping_at {
                *stopping_at = (*stopping_at).min(
                    deadline
                        .checked_sub(STOP_CONFIRMATION_TIMEOUT)
                        .unwrap_or(deadline),
                );
            }
        }

        #[cfg(test)]
        pub(super) fn is_stopping(&self) -> bool {
            self.stopping_at.is_some()
        }

        pub(super) fn request_stop(&mut self, now: Instant, grace: Duration) -> SteamStopProgress {
            let install_root = self.install_root.clone();
            self.request_stop_with(
                now,
                grace,
                || scan_processes(&install_root),
                |identity, signal, user_id| {
                    let _ = signal_identity(identity, signal, user_id);
                },
            )
        }

        fn request_stop_with(
            &mut self,
            now: Instant,
            grace: Duration,
            mut scan: impl FnMut() -> Option<ProcessSnapshot>,
            mut signal: impl FnMut(Identity, Signal, u32),
        ) -> SteamStopProgress {
            self.stop_grace = grace;
            // Retain the stop obligation even when its first snapshot fails, so
            // an explicit cleanup retry returns to this tracker.
            let requested = match self.shutdown_deadline {
                Some(deadline) => (now + grace).min(
                    deadline
                        .checked_sub(STOP_CONFIRMATION_TIMEOUT)
                        .unwrap_or(deadline),
                ),
                None => now + grace,
            };
            self.stopping_at = Some(if self.shutdown_deadline.is_some() {
                self.stopping_at
                    .map_or(requested, |current| current.min(requested))
            } else {
                requested
            });
            let Some(processes) = scan() else {
                return SteamStopProgress::Failed("steam_process_scan_failed");
            };
            self.refresh_snapshot(&processes);
            if self.tracked.is_empty() {
                if self
                    .absence
                    .wait_on_stop(now, self.started_at, self.associated)
                {
                    // Steam may accept the handoff before its game process
                    // appears. Keep scanning within the existing association
                    // window so a cancelled launch cannot escape cleanup.
                    return SteamStopProgress::Pending;
                }
                self.stopping_at = None;
                return SteamStopProgress::Complete;
            }
            self.absence = Default::default();
            for identity in self.tracked_descendant_first(&processes.processes) {
                signal(identity, Signal::TERM, self.user_id);
            }
            SteamStopProgress::Pending
        }

        pub(super) fn force_shutdown(&mut self) {
            let install_root = self.install_root.clone();
            self.force_shutdown_with(
                || scan_processes(&install_root),
                |identity, signal, user_id| {
                    let _ = signal_identity(identity, signal, user_id);
                },
            );
        }

        fn force_shutdown_with(
            &mut self,
            mut scan: impl FnMut() -> Option<ProcessSnapshot>,
            mut signal: impl FnMut(Identity, Signal, u32),
        ) {
            let Some(snapshot) = scan() else {
                return;
            };
            // Destruction may revalidate old ownership, never discover a new launch.
            let by_pid = snapshot
                .processes
                .iter()
                .map(|process| (process.identity.pid, process))
                .collect::<BTreeMap<_, _>>();
            self.tracked.retain(|pid, identity| {
                snapshot
                    .indeterminate_pids
                    .get(pid)
                    .is_some_and(|observed| observed.is_none_or(|observed| observed == *identity))
                    || by_pid.get(pid).is_some_and(|process| {
                        process.identity == *identity
                            && process.user_id == self.user_id
                            && (process.executable.is_none() || !protected_runtime(process))
                    })
            });
            for identity in self.tracked_descendant_first(&snapshot.processes) {
                signal(identity, Signal::KILL, self.user_id);
            }
        }

        pub(super) fn advance_stop(&mut self, now: Instant) -> SteamStopProgress {
            let install_root = self.install_root.clone();
            self.advance_stop_with(
                now,
                || scan_processes(&install_root),
                |identity, signal, user_id| {
                    let _ = signal_identity(identity, signal, user_id);
                },
            )
        }

        fn advance_stop_with(
            &mut self,
            now: Instant,
            mut scan: impl FnMut() -> Option<ProcessSnapshot>,
            mut signal: impl FnMut(Identity, Signal, u32),
        ) -> SteamStopProgress {
            let Some(processes) = scan() else {
                // An unreadable process table proves neither signal authority
                // nor retirement. Preserve exact identities for a later retry.
                return if self
                    .stopping_at
                    .is_some_and(|deadline| now >= deadline + STOP_CONFIRMATION_TIMEOUT)
                {
                    SteamStopProgress::Failed("steam_process_scan_failed")
                } else {
                    SteamStopProgress::Pending
                };
            };
            let was_associated = self.associated;
            self.refresh_snapshot(&processes);
            if self.tracked.is_empty() {
                if self
                    .absence
                    .wait_on_stop(now, self.started_at, self.associated)
                {
                    return SteamStopProgress::Pending;
                }
                self.stopping_at = None;
                return SteamStopProgress::Complete;
            }
            if !was_associated || self.absence.in_handoff() {
                self.absence = Default::default();
                // This game appeared after cancellation. Start
                // its configured grace now, then use the existing TERM/KILL
                // confirmation path against this exact tracked identity.
                self.stopping_at = Some(self.stop_deadline(now));
                for identity in self.tracked_descendant_first(&processes.processes) {
                    signal(identity, Signal::TERM, self.user_id);
                }
            }
            let Some(deadline) = self.stopping_at else {
                return SteamStopProgress::Pending;
            };
            if now >= deadline + STOP_CONFIRMATION_TIMEOUT {
                let error = if self.tracked.keys().any(|pid| {
                    processes.indeterminate_pids.contains_key(pid)
                        || processes.processes.iter().any(|process| {
                            process.identity.pid == *pid && process.executable.is_none()
                        })
                }) {
                    "steam_process_scan_failed"
                } else {
                    "steam_process_stop_timed_out"
                };
                return SteamStopProgress::Failed(error);
            }
            if now >= deadline {
                for identity in self.tracked_descendant_first(&processes.processes) {
                    signal(identity, Signal::KILL, self.user_id);
                }
                if let Some(processes) = scan() {
                    self.refresh_snapshot(&processes);
                    if self.tracked.is_empty() {
                        self.stopping_at = None;
                        return SteamStopProgress::Complete;
                    }
                }
            }
            SteamStopProgress::Pending
        }

        fn stop_deadline(&self, now: Instant) -> Instant {
            let requested = now + self.stop_grace;
            self.shutdown_deadline.map_or(requested, |deadline| {
                requested.min(
                    deadline
                        .checked_sub(STOP_CONFIRMATION_TIMEOUT)
                        .unwrap_or(deadline),
                )
            })
        }

        #[cfg(test)]
        fn refresh_tracking(&mut self, processes: &[Process]) {
            self.refresh_snapshot(&processes.to_vec().into());
        }

        fn refresh_snapshot(&mut self, snapshot: &ProcessSnapshot) {
            let processes = &snapshot.processes;
            let by_pid = processes
                .iter()
                .map(|process| (process.identity.pid, process))
                .collect::<BTreeMap<_, _>>();
            self.tracked.retain(|pid, identity| {
                snapshot
                    .indeterminate_pids
                    .get(pid)
                    .is_some_and(|observed| observed.is_none_or(|observed| observed == *identity))
                    || by_pid.get(pid).is_some_and(|process| {
                        process.identity == *identity
                            && process.user_id == self.user_id
                            && (process.executable.is_none() || !protected_runtime(process))
                    })
            });

            let user_id = self.user_id;
            let baseline = &self.baseline;
            let install_root = &self.install_root;
            let new_install_tree_processes = processes
                .iter()
                .filter(|process| {
                    process.user_id == user_id
                        && is_new_process(baseline, process.identity)
                        && !protected_runtime(process)
                        && has_install_tree_evidence(
                            process,
                            install_root,
                            self.steam_id.as_deref(),
                        )
                })
                .map(|process| process.identity)
                .collect::<Vec<_>>();
            for identity in new_install_tree_processes {
                self.tracked.insert(identity.pid, identity);
            }

            loop {
                let mut additions = Vec::new();
                for process in processes {
                    if process.user_id == self.user_id
                        && is_new_process(&self.baseline, process.identity)
                        && !protected_runtime(process)
                        && !self.tracked.contains_key(&process.identity.pid)
                        && self
                            .tracked
                            .get(&process.parent_id)
                            .is_some_and(|identity| {
                                by_pid.get(&process.parent_id).is_some_and(|parent| {
                                    signal_target_is_current(*identity, parent, self.user_id)
                                })
                            })
                    {
                        additions.push(process.identity);
                    }
                }
                if additions.is_empty() {
                    break;
                }
                for identity in additions {
                    self.tracked.insert(identity.pid, identity);
                }
            }
            if !self.tracked.is_empty() {
                self.associated = true;
            }
        }

        fn tracked_descendant_first(&self, processes: &[Process]) -> Vec<Identity> {
            let by_pid = processes
                .iter()
                .map(|process| (process.identity.pid, process))
                .collect::<BTreeMap<_, _>>();
            let depth = |identity: Identity| {
                let mut current = identity.pid;
                let mut seen = BTreeSet::new();
                let mut depth = 0;
                while seen.insert(current) {
                    let Some(process) = by_pid.get(&current) else {
                        break;
                    };
                    if !self.tracked.contains_key(&process.parent_id) {
                        break;
                    }
                    current = process.parent_id;
                    depth += 1;
                }
                depth
            };
            let mut tracked = self
                .tracked
                .values()
                .copied()
                .filter(|identity| {
                    by_pid.get(&identity.pid).is_some_and(|process| {
                        signal_target_is_current(*identity, process, self.user_id)
                    })
                })
                .collect::<Vec<_>>();
            tracked.sort_by_key(|identity| std::cmp::Reverse(depth(*identity)));
            tracked
        }
    }

    fn is_new_process(baseline: &BTreeMap<u32, Option<u64>>, identity: Identity) -> bool {
        match baseline.get(&identity.pid) {
            None => true,
            Some(Some(start_ticks)) => *start_ticks != identity.start_ticks,
            Some(None) => false,
        }
    }

    fn scan_processes(install_root: &Path) -> Option<ProcessSnapshot> {
        scan_processes_in(install_root, Path::new("/proc"), effective_user_id())
    }

    fn scan_processes_in(
        install_root: &Path,
        proc_root: &Path,
        user_id: u32,
    ) -> Option<ProcessSnapshot> {
        let directory = fs::read_dir(proc_root).ok()?;
        let mut snapshot = ProcessSnapshot::default();
        for (index, entry) in directory.enumerate() {
            if index >= MAX_PROCESS_SCAN {
                return None;
            }
            let entry = entry.ok()?;
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            let process_directory = entry.path();
            let Some((parent_id, start_ticks, exited)) = read_identity(&process_directory, pid)
            else {
                snapshot.indeterminate_pids.insert(pid, None);
                continue;
            };
            // Zombies and dead tasks have conclusively exited even while an
            // external parent still owns their wait/reap operation.
            if exited {
                continue;
            }
            let Some(process_user) = read_user_id(&process_directory) else {
                snapshot
                    .indeterminate_pids
                    .insert(pid, Some(Identity { pid, start_ticks }));
                continue;
            };
            if process_user != user_id {
                continue;
            }
            let executable = fs::read_link(process_directory.join("exe")).ok();
            let working_directory = fs::read_link(process_directory.join("cwd")).ok();
            let steam_app_id = (working_directory.as_deref() == Some(install_root))
                .then(|| read_steam_app_id(&process_directory))
                .flatten();
            snapshot.processes.push(Process {
                identity: Identity { pid, start_ticks },
                user_id: process_user,
                parent_id,
                executable,
                working_directory,
                steam_app_id,
            });
        }
        Some(snapshot)
    }

    fn read_steam_app_id(directory: &Path) -> Option<String> {
        const MAX_ENVIRONMENT_BYTES: u64 = 128 * 1024;
        let mut bytes = Vec::new();
        fs::File::open(directory.join("environ"))
            .ok()?
            .take(MAX_ENVIRONMENT_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_ENVIRONMENT_BYTES {
            return None;
        }
        let mut ids = bytes
            .split(|byte| *byte == 0)
            .filter_map(|entry| entry.strip_prefix(b"SteamAppId="));
        let id = std::str::from_utf8(ids.next()?).ok()?;
        if ids.next().is_some() || id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        Some(id.to_owned())
    }

    fn read_identity(directory: &Path, pid: u32) -> Option<(u32, u64, bool)> {
        let stat = fs::read_to_string(directory.join("stat")).ok()?;
        let command_end = stat.rfind(')')?;
        let mut fields = stat[command_end + 1..].split_whitespace();
        let exited = matches!(fields.next()?, "Z" | "X" | "x");
        let parent_id = fields.next()?.parse().ok()?;
        // `starttime` is stat field 22; fields here begin at field 3.
        let start_ticks = fields.nth(17)?.parse().ok()?;
        (pid != 0).then_some((parent_id, start_ticks, exited))
    }

    fn read_user_id(directory: &Path) -> Option<u32> {
        let status = fs::read_to_string(directory.join("status")).ok()?;
        status.lines().find_map(|line| {
            line.strip_prefix("Uid:")?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
    }

    fn has_install_tree_evidence(
        process: &Process,
        install_root: &Path,
        steam_id: Option<&str>,
    ) -> bool {
        // Arguments are user-controlled text and never establish root ownership;
        // descendants are attributed only from a proven executable/cwd candidate.
        let inside =
            |candidate: &Path| candidate != install_root && candidate.starts_with(install_root);
        process.executable.as_deref().is_some_and(inside)
            || process.working_directory.as_deref().is_some_and(inside)
            || (process.working_directory.as_deref() == Some(install_root)
                && steam_id.is_some()
                && process.steam_app_id.as_deref() == steam_id)
    }

    fn protected_runtime(process: &Process) -> bool {
        let Some(executable) = process.executable.as_deref() else {
            return true;
        };
        let Some(name) = executable.file_name().and_then(|name| name.to_str()) else {
            return true;
        };
        let name = name.to_ascii_lowercase();
        matches!(
            name.as_str(),
            "steam"
                | "lutris"
                | "gamescope"
                | "steam-launch-wrapper"
                | "steam.sh"
                | "steamwebhelper"
                | "steamservice"
                | "steam-runtime-launcher-service"
                | "pressure-vessel-wrap"
                | "pressure-vessel-adverb"
                | "pv-bwrap"
                | "pv-adverb"
                | "bwrap"
                | "reaper"
                | "proton"
                | "wine"
                | "wine64"
                | "wineserver"
        ) || name.starts_with("steam-runtime-")
            || name.starts_with("pressure-vessel-")
            || name.starts_with("pv-")
    }

    fn signal_identity(identity: Identity, signal: Signal, user_id: u32) -> io::Result<bool> {
        if effective_user_id() != user_id {
            return Ok(false);
        }
        let Some(pid) = i32::try_from(identity.pid).ok().and_then(Pid::from_raw) else {
            return Ok(false);
        };
        let pidfd = match pidfd_open(pid, PidfdFlags::empty()) {
            Ok(fd) => fd,
            Err(error) if error == rustix::io::Errno::SRCH => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let proc_directory = Path::new("/proc").join(identity.pid.to_string());
        let Some(current) = read_process(&proc_directory, identity.pid) else {
            return Ok(false);
        };
        if !signal_target_is_current(identity, &current, user_id) {
            return Ok(false);
        }
        match pidfd_send_signal(&pidfd, signal) {
            Ok(()) => Ok(true),
            Err(rustix::io::Errno::SRCH | rustix::io::Errno::PERM) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    fn effective_user_id() -> u32 {
        geteuid().as_raw()
    }

    fn read_process(directory: &Path, pid: u32) -> Option<Process> {
        let (parent_id, start_ticks, exited) = read_identity(directory, pid)?;
        if exited {
            return None;
        }
        let user_id = read_user_id(directory)?;
        Some(Process {
            identity: Identity { pid, start_ticks },
            user_id,
            parent_id,
            executable: fs::read_link(directory.join("exe")).ok(),
            working_directory: fs::read_link(directory.join("cwd")).ok(),
            steam_app_id: None,
        })
    }

    fn signal_target_is_current(expected: Identity, process: &Process, user_id: u32) -> bool {
        process.identity == expected && process.user_id == user_id && !protected_runtime(process)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn synthetic_process(pid: u32, parent_id: u32, path: &str, user_id: u32) -> Process {
            Process {
                identity: Identity {
                    pid,
                    start_ticks: u64::from(pid),
                },
                user_id,
                parent_id,
                executable: Some(PathBuf::from(path)),
                working_directory: None,
                steam_app_id: None,
            }
        }

        fn tracker() -> Tracker {
            Tracker {
                install_root: PathBuf::from("/games/title"),
                steam_id: Some("42".into()),
                user_id: 1000,
                baseline: BTreeMap::from([(10, Some(100)), (11, Some(200))]),
                tracked: BTreeMap::new(),
                started_at: Instant::now(),
                next_scan_at: Instant::now(),
                scanner: ProcessScanner::start(PathBuf::from("/games/title")).unwrap(),
                associated: false,
                absence: Default::default(),
                stopping_at: None,
                stop_grace: Duration::ZERO,
                shutdown_deadline: None,
            }
        }

        #[test]
        fn unrelated_same_user_processes_are_not_associated() {
            let mut tracker = tracker();
            let processes = [synthetic_process(12, 1, "/usr/bin/unrelated", 1000)];
            tracker.refresh_tracking(&processes);
            assert!(tracker.tracked.is_empty());
        }

        fn proc_fixture() -> (PathBuf, PathBuf) {
            let root = std::env::temp_dir().join(format!(
                "amaterasu-steam-proc-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
            ));
            let directory = root.join("12");
            fs::create_dir_all(&directory).unwrap();
            (root, directory)
        }

        #[test]
        fn an_in_tree_command_line_argument_does_not_associate_an_outside_process() {
            let (root, directory) = proc_fixture();
            let mut fields = ["0"; 20];
            fields[0] = "R";
            fields[1] = "1";
            fields[19] = "12";
            fs::write(
                directory.join("stat"),
                format!("12 (outside) {}", fields.join(" ")),
            )
            .unwrap();
            fs::write(directory.join("status"), "Uid:\t1000\n").unwrap();
            std::os::unix::fs::symlink("/usr/bin/unrelated", directory.join("exe")).unwrap();
            std::os::unix::fs::symlink("/tmp", directory.join("cwd")).unwrap();
            fs::write(directory.join("cmdline"), b"unrelated\0/games/title/game\0").unwrap();

            let mut tracker = tracker();
            let snapshot =
                scan_processes_in(&tracker.install_root, &root, tracker.user_id).unwrap();
            fs::remove_dir_all(root).unwrap();
            assert_eq!(snapshot.processes.len(), 1);
            tracker.refresh_snapshot(&snapshot);
            assert!(tracker.tracked.is_empty());
        }

        #[test]
        fn install_root_cwd_alone_does_not_attribute_a_launcher() {
            let mut process = synthetic_process(12, 1, "/usr/bin/launcher", 1000);
            process.working_directory = Some(PathBuf::from("/games/title"));
            assert!(!has_install_tree_evidence(
                &process,
                Path::new("/games/title"),
                Some("42"),
            ));
            process.working_directory = Some(PathBuf::from("/games/title/game"));
            assert!(has_install_tree_evidence(
                &process,
                Path::new("/games/title"),
                Some("42"),
            ));
        }

        #[test]
        fn root_cwd_requires_the_matching_steam_app_id() {
            let mut tracker = tracker();
            let mut game = synthetic_process(12, 1, "/proton/wine64-preloader", 1000);
            game.working_directory = Some(PathBuf::from("/games/title"));
            game.steam_app_id = Some("43".into());
            tracker.refresh_tracking(std::slice::from_ref(&game));
            assert!(tracker.tracked.is_empty());

            game.steam_app_id = Some("42".into());
            tracker.refresh_tracking(&[game]);
            assert!(tracker.tracked.contains_key(&12));
        }

        #[test]
        fn only_new_install_tree_processes_and_their_descendants_are_associated() {
            let mut tracker = tracker();
            let baseline_process = Process {
                identity: Identity {
                    pid: 10,
                    start_ticks: 100,
                },
                ..synthetic_process(10, 1, "/games/title/game", 1000)
            };
            let processes = [
                baseline_process,
                synthetic_process(12, 1, "/games/title/bin/game", 1000),
                synthetic_process(13, 12, "/usr/bin/child", 1000),
                synthetic_process(14, 12, "/games/other/game", 1000),
                synthetic_process(15, 1, "/games/title/other-user", 1001),
            ];
            tracker.refresh_tracking(&processes);
            assert_eq!(
                tracker.tracked.keys().copied().collect::<Vec<_>>(),
                [12, 13, 14]
            );
        }

        #[test]
        fn pid_reuse_does_not_preserve_a_baseline_process_identity() {
            let mut tracker = tracker();
            let reused = Process {
                identity: Identity {
                    pid: 10,
                    start_ticks: 999,
                },
                ..synthetic_process(10, 1, "/games/title/reused", 1000)
            };
            tracker.refresh_tracking(&[reused]);
            assert_eq!(tracker.tracked.get(&10).unwrap().start_ticks, 999);
        }

        #[test]
        fn a_reused_tracked_pid_outside_the_install_tree_is_removed_before_stop() {
            let mut tracker = tracker();
            tracker.refresh_tracking(&[synthetic_process(12, 1, "/games/title/game", 1000)]);
            assert!(tracker.tracked.contains_key(&12));

            tracker.refresh_tracking(&[Process {
                identity: Identity {
                    pid: 12,
                    start_ticks: 999,
                },
                ..synthetic_process(12, 1, "/usr/bin/unrelated", 1000)
            }]);
            assert!(!tracker.tracked.contains_key(&12));
        }

        #[test]
        fn steam_and_runtime_processes_are_never_selected_for_signaling() {
            let mut tracker = tracker();
            let processes = [
                synthetic_process(12, 1, "/games/title/game", 1000),
                synthetic_process(13, 12, "/usr/bin/steamwebhelper", 1000),
                synthetic_process(14, 12, "/usr/bin/pressure-vessel-adverb", 1000),
            ];
            tracker.refresh_tracking(&processes);
            assert_eq!(tracker.tracked.keys().copied().collect::<Vec<_>>(), [12]);
        }

        #[test]
        fn stop_revalidation_rejects_pid_reuse_and_steam_runtime_execs() {
            let expected = Identity {
                pid: 12,
                start_ticks: 11,
            };
            let reused = synthetic_process(12, 1, "/games/title/game", 1000);
            assert!(!signal_target_is_current(expected, &reused, 1000));

            let mut runtime = synthetic_process(12, 1, "/games/title/game", 1000);
            runtime.executable = Some(PathBuf::from("/usr/bin/steamwebhelper"));
            assert!(!signal_target_is_current(expected, &runtime, 1000));

            let wrong_user = synthetic_process(12, 1, "/games/title/game", 1001);
            assert!(!signal_target_is_current(expected, &wrong_user, 1000));
        }

        #[test]
        fn final_shutdown_does_not_associate_a_later_independent_launch() {
            let mut tracker = tracker();
            let now = Instant::now();
            let old = synthetic_process(12, 1, "/games/title/game", 1000);
            tracker.refresh_tracking(std::slice::from_ref(&old));
            assert_eq!(
                tracker.request_stop_with(
                    now,
                    Duration::ZERO,
                    || Some(ProcessSnapshot::default()),
                    |_, _, _| {}
                ),
                SteamStopProgress::Complete
            );
            let later = synthetic_process(99, 1, "/games/title/game", 1000);
            tracker.force_shutdown_with(
                || Some(vec![later.clone()].into()),
                |_, _, _| panic!("a later independent launch is not owned"),
            );
            assert!(tracker.tracked.is_empty());
            assert!(!tracker.is_stopping());
        }

        #[test]
        fn final_shutdown_revalidates_only_retained_identities_without_renewing_time() {
            let mut tracker = tracker();
            let old = synthetic_process(12, 1, "/games/title/game", 1000);
            tracker.refresh_tracking(std::slice::from_ref(&old));
            let deadline = Instant::now() - Duration::from_secs(20);
            tracker.stopping_at = Some(deadline);
            let processes = vec![
                old.clone(),
                synthetic_process(13, 12, "/usr/bin/new-child", 1000),
                synthetic_process(99, 1, "/games/title/game", 1000),
            ];
            let mut signaled = Vec::new();
            tracker.force_shutdown_with(
                || Some(processes.clone().into()),
                |identity, signal, _| signaled.push((identity, signal)),
            );
            assert_eq!(signaled, [(old.identity, Signal::KILL)]);
            assert_eq!(tracker.tracked, BTreeMap::from([(12, old.identity)]));
            assert_eq!(tracker.stopping_at, Some(deadline));
        }

        #[test]
        fn announced_host_deadline_caps_current_and_future_steam_attempts() {
            let mut tracker = tracker();
            let game = synthetic_process(12, 1, "/games/title/game", 1000);
            let now = Instant::now();
            tracker.request_stop_with(
                now,
                Duration::from_secs(300),
                || Some(vec![game.clone()].into()),
                |_, _, _| {},
            );
            let host_deadline = now + Duration::from_secs(20);
            tracker.prepare_shutdown(host_deadline);
            assert_eq!(
                tracker.stopping_at,
                Some(host_deadline - STOP_CONFIRMATION_TIMEOUT)
            );
            tracker.prepare_shutdown(host_deadline + Duration::from_secs(100));
            assert_eq!(
                tracker.stopping_at,
                Some(host_deadline - STOP_CONFIRMATION_TIMEOUT)
            );
            tracker.request_stop_with(
                now + Duration::from_secs(5),
                Duration::from_secs(300),
                || Some(vec![game.clone()].into()),
                |_, _, _| {},
            );
            assert_eq!(
                tracker.stopping_at,
                Some(host_deadline - STOP_CONFIRMATION_TIMEOUT)
            );
        }

        #[test]
        fn configured_steam_grace_controls_force_and_confirmation_deadlines() {
            for seconds in [0, 1, 30, 300] {
                let mut tracker = tracker();
                let game = synthetic_process(12, 1, "/games/title/game", 1000);
                let now = Instant::now();
                let grace = Duration::from_secs(seconds);
                let mut signals = Vec::new();
                assert_eq!(
                    tracker.request_stop_with(
                        now,
                        grace,
                        || Some(vec![game.clone()].into()),
                        |_, signal, _| signals.push(signal),
                    ),
                    SteamStopProgress::Pending,
                );
                assert_eq!(tracker.stopping_at, Some(now + grace));
                assert_eq!(signals, [Signal::TERM]);
                signals.clear();
                if !grace.is_zero() {
                    assert_eq!(
                        tracker.advance_stop_with(
                            now + grace - Duration::from_millis(1),
                            || Some(vec![game.clone()].into()),
                            |_, signal, _| signals.push(signal),
                        ),
                        SteamStopProgress::Pending,
                    );
                    assert!(signals.is_empty());
                }
                assert_eq!(
                    tracker.advance_stop_with(
                        now + grace,
                        || Some(vec![game.clone()].into()),
                        |_, signal, _| signals.push(signal),
                    ),
                    SteamStopProgress::Pending,
                );
                assert_eq!(signals, [Signal::KILL]);
                assert_eq!(
                    tracker.advance_stop_with(
                        now + grace + STOP_CONFIRMATION_TIMEOUT,
                        || Some(vec![game.clone()].into()),
                        |_, _, _| panic!("the expired attempt must not signal"),
                    ),
                    SteamStopProgress::Failed("steam_process_stop_timed_out"),
                );
                assert_eq!(tracker.tracked.get(&12), Some(&game.identity));
                // Retrying the retained obligation uses the same configured grace.
                let retry_at = now + grace + STOP_CONFIRMATION_TIMEOUT;
                tracker.request_stop_with(
                    retry_at,
                    grace,
                    || Some(vec![game.clone()].into()),
                    |_, _, _| {},
                );
                assert_eq!(tracker.stopping_at, Some(retry_at + grace));
            }
        }

        #[test]
        fn cancellation_waits_for_and_stops_a_late_steam_game() {
            let mut tracker = tracker();
            let started_at = Instant::now();
            tracker.started_at = started_at;
            let cancelled_at = started_at + Duration::from_secs(1);
            let mut signals = Vec::new();
            assert_eq!(
                tracker.request_stop_with(
                    cancelled_at,
                    TEST_STOP_GRACE,
                    || Some(ProcessSnapshot::default()),
                    |identity, signal, _| signals.push((identity.pid, signal)),
                ),
                SteamStopProgress::Pending,
                "an empty snapshot during launch association cannot prove retirement",
            );
            assert!(tracker.is_stopping());

            let game_processes = vec![synthetic_process(12, 1, "/games/title/game", 1000)];
            let discovered_at = cancelled_at + Duration::from_secs(1);
            assert_eq!(
                tracker.advance_stop_with(
                    discovered_at,
                    || Some(game_processes.clone().into()),
                    |identity, signal, _| signals.push((identity.pid, signal)),
                ),
                SteamStopProgress::Pending,
            );
            assert_eq!(signals, [(12, Signal::TERM)]);
            assert_eq!(tracker.stopping_at, Some(discovered_at + TEST_STOP_GRACE));

            let force_at = discovered_at + TEST_STOP_GRACE;
            assert_eq!(
                tracker.advance_stop_with(
                    force_at - Duration::from_millis(1),
                    || Some(game_processes.clone().into()),
                    |identity, signal, _| signals.push((identity.pid, signal)),
                ),
                SteamStopProgress::Pending,
            );
            assert_eq!(signals, [(12, Signal::TERM)]);
            assert_eq!(
                tracker.advance_stop_with(
                    force_at,
                    || Some(game_processes.clone().into()),
                    |identity, signal, _| signals.push((identity.pid, signal)),
                ),
                SteamStopProgress::Pending,
            );
            assert_eq!(signals, [(12, Signal::TERM), (12, Signal::KILL)]);
            assert_eq!(
                tracker.advance_stop_with(
                    force_at + Duration::from_millis(1),
                    || Some(ProcessSnapshot::default()),
                    |_, _, _| panic!("confirmed absence must not be signaled"),
                ),
                SteamStopProgress::Complete,
            );
            assert!(!tracker.is_stopping());
        }

        #[test]
        fn empty_stop_wait_is_bounded_by_the_association_window() {
            let mut tracker = tracker();
            let started_at = Instant::now();
            tracker.started_at = started_at;
            let cancelled_at = started_at + Duration::from_secs(1);
            assert_eq!(
                tracker.request_stop_with(
                    cancelled_at,
                    Duration::ZERO,
                    || Some(ProcessSnapshot::default()),
                    |_, _, _| panic!("there is no process to signal"),
                ),
                SteamStopProgress::Pending,
            );
            assert_eq!(
                tracker.advance_stop_with(
                    started_at + GAME_ASSOCIATION_WINDOW,
                    || Some(ProcessSnapshot::default()),
                    |_, _, _| panic!("there is no process to signal"),
                ),
                SteamStopProgress::Complete,
            );
            assert!(!tracker.is_stopping());
        }

        #[test]
        fn stop_keeps_live_identities_after_the_confirmation_deadline() {
            let mut tracker = tracker();
            let game = synthetic_process(12, 1, "/games/title/game", 1000);
            tracker.refresh_tracking(std::slice::from_ref(&game));
            let deadline = Instant::now();
            tracker.stopping_at = Some(deadline);
            let pending = tracker.advance_stop_with(
                deadline + STOP_CONFIRMATION_TIMEOUT,
                || Some(vec![game.clone()].into()),
                |_, _, _| panic!("an expired stop attempt must not signal again"),
            );
            assert_eq!(
                pending,
                SteamStopProgress::Failed("steam_process_stop_timed_out")
            );
            assert_eq!(tracker.tracked.get(&12), Some(&game.identity));
            assert!(tracker.is_stopping());
        }

        #[test]
        fn stop_cannot_confirm_retirement_without_a_snapshot() {
            let mut tracker = tracker();
            let game = synthetic_process(12, 1, "/games/title/game", 1000);
            tracker.refresh_tracking(std::slice::from_ref(&game));
            let deadline = Instant::now();
            tracker.stopping_at = Some(deadline);
            let pending = tracker.advance_stop_with(
                deadline + STOP_CONFIRMATION_TIMEOUT,
                || None,
                |_, _, _| panic!("unreadable snapshots must never authorize signals"),
            );
            assert_eq!(
                pending,
                SteamStopProgress::Failed("steam_process_scan_failed")
            );
            assert_eq!(tracker.tracked.get(&12), Some(&game.identity));
            assert!(tracker.is_stopping());
        }

        #[test]
        fn stop_scan_failure_retains_a_retryable_attempt() {
            let mut tracker = tracker();
            let game = synthetic_process(12, 1, "/games/title/game", 1000);
            tracker.refresh_tracking(std::slice::from_ref(&game));
            let pending = tracker.request_stop_with(
                Instant::now(),
                TEST_STOP_GRACE,
                || None,
                |_, _, _| panic!("unreadable snapshots must never authorize signals"),
            );
            assert_eq!(
                pending,
                SteamStopProgress::Failed("steam_process_scan_failed")
            );
            assert_eq!(tracker.tracked.get(&12), Some(&game.identity));
            assert!(tracker.is_stopping());
        }

        #[test]
        fn stop_preserves_unreadable_owned_processes_without_signaling_them() {
            for readable_identity in [false, true] {
                let mut tracker = tracker();
                let game = synthetic_process(12, 1, "/games/title/game", 1000);
                tracker.refresh_tracking(std::slice::from_ref(&game));
                let deadline = Instant::now();
                tracker.stopping_at = Some(deadline);
                let snapshot = || ProcessSnapshot {
                    processes: vec![synthetic_process(13, 12, "/usr/bin/unverified-child", 1000)],
                    indeterminate_pids: BTreeMap::from([(
                        12,
                        readable_identity.then_some(game.identity),
                    )]),
                };
                assert_eq!(
                    tracker.advance_stop_with(
                        deadline,
                        || Some(snapshot()),
                        |_, _, _| panic!(
                            "unreadable ownership cannot authorize a signal or a descendant"
                        ),
                    ),
                    SteamStopProgress::Pending,
                );
                assert_eq!(tracker.tracked, BTreeMap::from([(12, game.identity)]));
                assert_eq!(
                    tracker.advance_stop_with(
                        deadline + STOP_CONFIRMATION_TIMEOUT,
                        || Some(snapshot()),
                        |_, _, _| panic!("the expired attempt must not signal"),
                    ),
                    SteamStopProgress::Failed("steam_process_scan_failed"),
                );
                assert_eq!(tracker.tracked, BTreeMap::from([(12, game.identity)]));
                assert!(tracker.is_stopping());
                assert_eq!(
                    tracker.request_stop_with(
                        deadline + STOP_CONFIRMATION_TIMEOUT,
                        TEST_STOP_GRACE,
                        || Some(ProcessSnapshot::default()),
                        |_, _, _| panic!("confirmed absence must not signal"),
                    ),
                    SteamStopProgress::Complete,
                );
            }
        }

        #[test]
        fn stop_preserves_an_owned_process_with_an_unreadable_executable() {
            let mut tracker = tracker();
            let mut game = synthetic_process(12, 1, "/games/title/game", 1000);
            tracker.refresh_tracking(std::slice::from_ref(&game));
            game.executable = None;
            let now = Instant::now();
            assert_eq!(
                tracker.request_stop_with(
                    now,
                    TEST_STOP_GRACE,
                    || Some(vec![game.clone()].into()),
                    |_, _, _| panic!("an unreadable executable must not authorize signals"),
                ),
                SteamStopProgress::Pending,
            );
            assert_eq!(tracker.tracked.get(&12), Some(&game.identity));
        }

        #[test]
        fn a_readable_reused_identity_retires_the_old_process_despite_unreadable_user() {
            let mut tracker = tracker();
            tracker.refresh_tracking(&[synthetic_process(12, 1, "/games/title/game", 1000)]);
            assert_eq!(
                tracker.request_stop_with(
                    Instant::now(),
                    TEST_STOP_GRACE,
                    || Some(ProcessSnapshot {
                        processes: Vec::new(),
                        indeterminate_pids: BTreeMap::from([(
                            12,
                            Some(Identity {
                                pid: 12,
                                start_ticks: 999
                            }),
                        )]),
                    }),
                    |_, _, _| panic!("a reused PID must not be signaled"),
                ),
                SteamStopProgress::Complete,
            );
            assert!(tracker.tracked.is_empty());
        }

        #[test]
        fn exited_proc_states_retire_the_game_without_user_or_executable_metadata() {
            let (root, directory) = proc_fixture();
            for state in ["R", "Z", "X", "x"] {
                let mut fields = vec!["0"; 20];
                fields[0] = state;
                fields[1] = "1";
                fields[19] = "12";
                fs::write(
                    directory.join("stat"),
                    format!("12 (game) {}", fields.join(" ")),
                )
                .unwrap();
                let snapshot = scan_processes_in(Path::new("/games/title"), &root, 1000).unwrap();
                let mut tracker = tracker();
                let game = synthetic_process(12, 1, "/games/title/game", 1000);
                tracker.refresh_tracking(std::slice::from_ref(&game));
                tracker.refresh_snapshot(&snapshot);
                if state == "R" {
                    assert_eq!(tracker.tracked.get(&12), Some(&game.identity));
                    assert_eq!(
                        snapshot.indeterminate_pids.get(&12),
                        Some(&Some(game.identity))
                    );
                } else {
                    assert!(tracker.tracked.is_empty(), "{state} must count as exited");
                    assert!(snapshot.indeterminate_pids.is_empty());
                }
            }
            fs::remove_dir_all(&root).unwrap();
        }

        #[test]
        fn an_unreadable_baseline_pid_does_not_later_become_a_new_game() {
            let mut tracker = tracker();
            tracker.baseline.insert(12, None);
            tracker.refresh_tracking(&[synthetic_process(12, 1, "/games/title/game", 1000)]);
            assert!(tracker.tracked.is_empty());
        }

        #[test]
        fn stop_waits_for_an_observed_exit_after_kill() {
            let mut tracker = tracker();
            let game = synthetic_process(12, 1, "/games/title/game", 1000);
            let child = synthetic_process(13, 12, "/usr/bin/game-child", 1000);
            let processes = vec![game.clone(), child.clone()];
            let now = Instant::now();
            let mut signals = Vec::new();
            assert_eq!(
                tracker.request_stop_with(
                    now,
                    TEST_STOP_GRACE,
                    || Some(processes.clone().into()),
                    |identity, signal, user_id| signals.push((identity.pid, signal, user_id)),
                ),
                SteamStopProgress::Pending,
            );
            assert_eq!(
                signals,
                [(13, Signal::TERM, 1000), (12, Signal::TERM, 1000)]
            );

            signals.clear();
            let mut snapshots = [Some(processes.into()), None].into_iter();
            assert_eq!(
                tracker.advance_stop_with(
                    now + TEST_STOP_GRACE,
                    || snapshots.next().unwrap(),
                    |identity, signal, user_id| signals.push((identity.pid, signal, user_id)),
                ),
                SteamStopProgress::Pending,
            );
            assert_eq!(
                signals,
                [(13, Signal::KILL, 1000), (12, Signal::KILL, 1000)]
            );
            assert_eq!(tracker.tracked.get(&12), Some(&game.identity));
            assert_eq!(tracker.tracked.get(&13), Some(&child.identity));
            assert!(tracker.is_stopping());

            assert_eq!(
                tracker.advance_stop_with(
                    now + TEST_STOP_GRACE + Duration::from_millis(1),
                    || Some(ProcessSnapshot::default()),
                    |_, _, _| panic!("an empty snapshot must not authorize signals"),
                ),
                SteamStopProgress::Complete,
            );
            assert!(!tracker.is_stopping());
        }

        #[test]
        fn stop_retry_revalidates_retained_identities_before_signaling() {
            let mut tracker = tracker();
            let game = synthetic_process(12, 1, "/games/title/game", 1000);
            tracker.refresh_tracking(std::slice::from_ref(&game));
            let now = Instant::now();
            tracker.stopping_at = Some(now);
            assert_eq!(
                tracker.advance_stop_with(
                    now + STOP_CONFIRMATION_TIMEOUT,
                    || Some(vec![game.clone()].into()),
                    |_, _, _| panic!("the expired attempt must not signal"),
                ),
                SteamStopProgress::Failed("steam_process_stop_timed_out"),
            );
            let reused = Process {
                identity: Identity {
                    pid: 12,
                    start_ticks: 999,
                },
                ..synthetic_process(12, 1, "/usr/bin/unrelated", 1000)
            };
            assert_eq!(
                tracker.request_stop_with(
                    now + STOP_CONFIRMATION_TIMEOUT,
                    TEST_STOP_GRACE,
                    || Some(vec![reused.clone()].into()),
                    |_, _, _| panic!("a reused PID must not receive a retry signal"),
                ),
                SteamStopProgress::Complete,
            );
            assert!(tracker.tracked.is_empty());
            assert!(!tracker.is_stopping());
        }

        #[test]
        fn missing_or_root_install_directory_disables_process_tracking() {
            assert!(Tracker::begin(Path::new("/path/that/does/not/exist"), Some("42")).is_none());
            assert!(Tracker::begin(Path::new("/"), Some("42")).is_none());
        }
    }
}
