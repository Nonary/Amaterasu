//! App placement is scoped to the authorized Job Object and captured monitor.
#![allow(unsafe_code)]

use std::{
    collections::BTreeMap,
    io,
    mem::size_of,
    num::NonZeroUsize,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};
use vibeshine_sdk::{
    application::{LaunchRequest, windows::WindowPlacement},
    lifecycle::ProviderContext,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    DPI_AWARENESS_PER_MONITOR_AWARE, GetAwarenessFromDpiAwarenessContext,
    GetThreadDpiAwarenessContext, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::{
    Foundation::{HANDLE, HWND, LPARAM, RECT, WAIT_TIMEOUT},
    Graphics::Gdi::{
        DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors,
        GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONULL, MONITORINFOEXW, MonitorFromWindow,
    },
    System::{
        JobObjects::IsProcessInJob,
        Threading::{
            OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        },
    },
    UI::WindowsAndMessaging::{
        EDD_GET_DEVICE_INTERFACE_NAME, EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow,
        GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
        SetWindowPos, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    },
};

const WATCH_INTERVAL: Duration = Duration::from_millis(100);

/// One window's bounded relocation requests.
struct Moves {
    count: u8,
    last: Instant,
}

impl Moves {
    fn due(&self, now: Instant, policy: WindowPlacement) -> bool {
        self.count < policy.attempts.get()
            && now.saturating_duration_since(self.last) >= policy.retry_interval
    }
}

/// Identity of the verified capture route, independent of transient monitor handles.
pub(in crate::moonlight) struct WindowsPlacement {
    device_name: String,
    monitor_interface: String,
}

impl WindowsPlacement {
    pub(in crate::moonlight) fn new(device_name: String, monitor_interface: String) -> Self {
        Self {
            device_name,
            monitor_interface,
        }
    }

    pub(super) fn watch(
        self,
        context: &ProviderContext,
        request: LaunchRequest,
        job: OwnedHandle,
        policy: WindowPlacement,
    ) -> io::Result<Receiver<Option<&'static str>>> {
        let (send, recv) = mpsc::sync_channel(1);
        let worker = context.spawn_helper(
            NonZeroUsize::MIN,
            move |(target, job): (Self, OwnedHandle), cancel| {
                let reason = target.place(&job, policy, || {
                    cancel.is_cancelled() || request.is_cancelled()
                });
                let _ = send.try_send(reason);
            },
        )?;
        worker
            .try_send((self, job))
            .map_err(|_| io::Error::other("Placement worker is unavailable"))?;
        Ok(recv)
    }

    fn place(
        &self,
        job: &OwnedHandle,
        policy: WindowPlacement,
        cancelled: impl Fn() -> bool,
    ) -> Option<&'static str> {
        if !per_monitor_coordinates() {
            return Some("Windows did not confirm per-monitor DPI awareness for window placement");
        }
        // Do not let a provider keep moving windows indefinitely.
        let limit = Instant::now() + policy.watch.min(Duration::from_secs(60));
        let mut requested = BTreeMap::new();
        let mut confirmed = false;
        while !cancelled() && Instant::now() < limit {
            let Some(target) = self.monitor() else {
                return Some("The prepared capture monitor identity is no longer verified");
            };
            let mut scan = Scan {
                target: &target,
                definition: self,
                policy,
                job: job.as_raw_handle(),
                requested: &mut requested,
                confirmed: &mut confirmed,
                cancelled: &cancelled,
            };
            // SAFETY: EnumWindows calls the callback synchronously for the live scan.
            let enumerated = unsafe { EnumWindows(Some(scan_window), (&raw mut scan) as LPARAM) };
            if enumerated == 0 && !cancelled() {
                return Some("Windows could not enumerate top-level application windows");
            }
            thread::park_timeout(WATCH_INTERVAL);
        }
        if cancelled() || confirmed {
            None
        } else if requested.is_empty() {
            Some(
                "No eligible window could be associated with the launched application Job Object and placed",
            )
        } else {
            Some(
                "Windows did not confirm that the application window moved to the prepared monitor",
            )
        }
    }

    fn monitor(&self) -> Option<Monitor> {
        if !self.interface_matches() {
            return None;
        }
        let mut search = MonitorSearch {
            name: &self.device_name,
            result: None,
        };
        // SAFETY: the callback receives the synchronous, exclusive search context.
        if unsafe {
            EnumDisplayMonitors(
                null_mut(),
                null(),
                Some(find_monitor),
                (&raw mut search) as LPARAM,
            )
        } == 0
        {
            return None;
        }
        search.result
    }

    fn interface_matches(&self) -> bool {
        if self.device_name.is_empty()
            || self.device_name.contains('\0')
            || !self.monitor_interface.starts_with(r"\\?\")
        {
            return false;
        }
        let name: Vec<u16> = self.device_name.encode_utf16().chain([0]).collect();
        let mut found = false;
        for index in 0..32 {
            let mut monitor = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            // SAFETY: both the terminated adapter name and initialized descriptor
            // remain valid throughout enumeration.
            if unsafe {
                EnumDisplayDevicesW(
                    name.as_ptr(),
                    index,
                    &mut monitor,
                    EDD_GET_DEVICE_INTERFACE_NAME,
                )
            } == 0
            {
                return found;
            }
            if monitor.StateFlags & DISPLAY_DEVICE_ACTIVE != 0 {
                let interface = wide_name(&monitor.DeviceID);
                if !self.monitor_interface.eq_ignore_ascii_case(&interface) {
                    return false;
                }
                found = true;
            }
        }
        false
    }
}

struct MonitorSearch<'a> {
    name: &'a str,
    result: Option<Monitor>,
}

struct Monitor {
    handle: HMONITOR,
    bounds: RECT,
    work: RECT,
}

unsafe extern "system" fn find_monitor(
    handle: HMONITOR,
    _: HDC,
    _: *mut RECT,
    data: LPARAM,
) -> i32 {
    // SAFETY: EnumDisplayMonitors supplies the live MonitorSearch pointer.
    let search = unsafe { &mut *(data as *mut MonitorSearch<'_>) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: cbSize advertises the complete writable MONITORINFOEXW structure.
    if unsafe { GetMonitorInfoW(handle, &mut info.monitorInfo) } != 0
        && search.name.eq_ignore_ascii_case(&wide_name(&info.szDevice))
    {
        search.result = Some(Monitor {
            handle,
            bounds: info.monitorInfo.rcMonitor,
            work: info.monitorInfo.rcWork,
        });
    }
    1
}

fn wide_name(value: &[u16]) -> String {
    let end = value
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(value.len());
    String::from_utf16_lossy(&value[..end])
}

/// The SDK helper is dedicated to placement and disposes of its message queue
/// when the sole job completes, so awareness never changes the host thread.
fn per_monitor_coordinates() -> bool {
    // SAFETY: these functions query or change only this dedicated helper thread.
    unsafe {
        GetAwarenessFromDpiAwarenessContext(GetThreadDpiAwarenessContext())
            == DPI_AWARENESS_PER_MONITOR_AWARE
            || !SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
                .is_invalid()
            || !SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE).is_invalid()
    }
}

struct Scan<'a> {
    target: &'a Monitor,
    definition: &'a WindowsPlacement,
    policy: WindowPlacement,
    job: HANDLE,
    requested: &'a mut BTreeMap<(usize, u32, u32), Moves>,
    confirmed: &'a mut bool,
    cancelled: &'a dyn Fn() -> bool,
}

unsafe extern "system" fn scan_window(hwnd: HWND, data: LPARAM) -> i32 {
    // SAFETY: EnumWindows supplies the live Scan pointer.
    let scan = unsafe { &mut *(data as *mut Scan<'_>) };
    if (scan.cancelled)() {
        return 0;
    }
    scan.consider(hwnd);
    1
}

impl Scan<'_> {
    fn consider(&mut self, hwnd: HWND) {
        let Some(window) = OwnedWindow::bind(hwnd, self.job) else {
            return;
        };
        // SAFETY: the HWND was just enumerated and independently matched to our job.
        if unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) } == self.target.handle {
            *self.confirmed = true;
            return;
        }
        // A game can undo an earlier move while it starts.
        if self.policy.attempts.get() > 1 {
            *self.confirmed = false;
        }
        let key = (hwnd as usize, window.identity.0, window.identity.1);
        let now = Instant::now();
        if self
            .requested
            .get(&key)
            .is_some_and(|moves| !moves.due(now, self.policy))
        {
            return;
        }
        let mut rect = RECT::default();
        // SAFETY: rect is writable and the result is checked before use.
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            return;
        }
        let Some(target) = self
            .definition
            .monitor()
            .filter(|current| current.handle == self.target.handle)
        else {
            return;
        };
        let current = if self.policy.fit_fullscreen {
            monitor_bounds(hwnd)
        } else {
            None
        };
        let Some((left, top, size)) = destination(&rect, current.as_ref(), &target) else {
            return;
        };
        if !(self.cancelled)() && window.move_to(self.job, left, top, size) {
            let moves = self.requested.entry(key).or_insert(Moves {
                count: 0,
                last: now,
            });
            moves.count += 1;
            moves.last = now;
        }
    }
}

struct OwnedWindow {
    hwnd: HWND,
    identity: (u32, u32),
    process: OwnedHandle,
}

impl OwnedWindow {
    fn bind(hwnd: HWND, job: HANDLE) -> Option<Self> {
        let identity = window_identity(hwnd)?;
        if !eligible(hwnd) {
            return None;
        }
        // SAFETY: open a non-inheritable query-only handle. Keeping the handle
        // through the request pins the kernel process instance across rechecks.
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                identity.0,
            )
        };
        if handle.is_null() {
            return None;
        }
        let process = unsafe { OwnedHandle::from_raw_handle(handle) };
        (owns_live_process(job, &process) && window_identity(hwnd) == Some(identity)).then_some(
            Self {
                hwnd,
                identity,
                process,
            },
        )
    }

    fn move_to(&self, job: HANDLE, left: i32, top: i32, size: Option<(i32, i32)>) -> bool {
        if !owns_live_process(job, &self.process)
            || !eligible(self.hwnd)
            || window_identity(self.hwnd) != Some(self.identity)
        {
            return false;
        }
        // SAFETY: both job membership and the HWND owner have been rechecked.
        // The owner thread handles this asynchronously. Preserve focus and
        // z-order, and size unless the window fills a monitor. A later scan
        // verifies the observed monitor.
        let (width, height) = size.unwrap_or_default();
        let keep_size = if size.is_none() { SWP_NOSIZE } else { 0 };
        (unsafe {
            SetWindowPos(
                self.hwnd,
                null_mut(),
                left,
                top,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOZORDER | SWP_ASYNCWINDOWPOS | keep_size,
            )
        }) != 0
    }
}

fn window_identity(hwnd: HWND) -> Option<(u32, u32)> {
    let mut pid = 0;
    // SAFETY: Windows writes the process ID into live storage; zero is unverified.
    let tid = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    (tid != 0 && pid != 0).then_some((pid, tid))
}

fn eligible(hwnd: HWND) -> bool {
    // SAFETY: these operations query the enumerated HWND, with no mutation.
    unsafe {
        IsWindowVisible(hwnd) != 0
            && IsIconic(hwnd) == 0
            && GetWindow(hwnd, GW_OWNER).is_null()
            && (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW))
                == 0
    }
}

fn owns_live_process(job: HANDLE, process: &OwnedHandle) -> bool {
    let mut member = 0;
    // SAFETY: the caller retains live handles to the process and the exact Job
    // Object, and member is writable for the membership query.
    unsafe {
        IsProcessInJob(process.as_raw_handle(), job, &mut member) != 0
            && member != 0
            && WaitForSingleObject(process.as_raw_handle(), 0) == WAIT_TIMEOUT
    }
}

fn monitor_bounds(hwnd: HWND) -> Option<RECT> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: cbSize advertises the complete writable structure. A stale
    // window or monitor handle fails the query.
    (unsafe {
        GetMonitorInfoW(
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL),
            &mut info.monitorInfo,
        )
    } != 0)
        .then_some(info.monitorInfo.rcMonitor)
}

/// A borderless full-screen window fills the prepared monitor. Every other
/// window keeps its size and is centered in the work area.
fn destination(
    window: &RECT,
    current: Option<&RECT>,
    target: &Monitor,
) -> Option<(i32, i32, Option<(i32, i32)>)> {
    let (left, top) = centered(window, &target.work)?;
    let fills = current.is_some_and(|m| {
        (window.left, window.top, window.right, window.bottom) == (m.left, m.top, m.right, m.bottom)
    });
    if !fills {
        return Some((left, top, None));
    }
    let b = &target.bounds;
    let size = (b.right.checked_sub(b.left)?, b.bottom.checked_sub(b.top)?);
    (size.0 > 0 && size.1 > 0).then_some((b.left, b.top, Some(size)))
}

fn centered(window: &RECT, work: &RECT) -> Option<(i32, i32)> {
    fn axis(start: i32, end: i32, from: i32, to: i32) -> Option<i32> {
        let space = i64::from(end) - i64::from(start);
        let extent = i64::from(to) - i64::from(from);
        if space <= 0 || extent <= 0 {
            return None;
        }
        i32::try_from(i64::from(start) + (space - extent).max(0) / 2).ok()
    }
    Some((
        axis(work.left, work.right, window.left, window.right)?,
        axis(work.top, work.bottom, window.top, window.bottom)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::moonlight::library::windows::process::Process;
    use std::{
        fs,
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, GetForegroundWindow, MSG, PM_REMOVE, PeekMessageW,
        SW_SHOWNOACTIVATE, ShowWindow, TranslateMessage, WS_OVERLAPPEDWINDOW,
    };

    struct FixtureDir(PathBuf);

    impl FixtureDir {
        fn new() -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "vibeshine-placement-{}-{unique}",
                std::process::id()
            ));
            fs::create_dir(&path).unwrap();
            for child in ["owned", "unrelated"] {
                fs::create_dir(path.join(child)).unwrap();
                fs::write(path.join(child).join("placement-fixture"), []).unwrap();
            }
            Self(path)
        }
    }

    impl Drop for FixtureDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn read_window(dir: &Path) -> HWND {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(value) = fs::read_to_string(dir.join("window"))
                && let Ok(handle) = value.parse::<usize>()
            {
                return handle as HWND;
            }
            assert!(
                Instant::now() < deadline,
                "fixture did not publish a visible Win32 window"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn window_rect(hwnd: HWND) -> (i32, i32, i32, i32) {
        let mut rect = RECT::default();
        assert_ne!(unsafe { GetWindowRect(hwnd, &mut rect) }, 0);
        (
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
        )
    }

    #[test]
    #[ignore = "requires a disposable interactive Windows desktop"]
    fn native_window_move_is_limited_to_the_job_and_preserves_focus_and_size() {
        assert!(per_monitor_coordinates());
        let folder = FixtureDir::new();
        let command = format!(
            "\"{}\" --exact moonlight::library::windows::placement::tests::placement_gui_child --ignored",
            std::env::current_exe().unwrap().display(),
        );
        let owned = Process::start(&command, folder.0.join("owned").to_str()).unwrap();
        let unrelated = Process::start(&command, folder.0.join("unrelated").to_str()).unwrap();
        let owned_hwnd = read_window(&folder.0.join("owned"));
        let other_hwnd = read_window(&folder.0.join("unrelated"));
        let job = owned.placement_job().unwrap();
        let unrelated_job = unrelated.placement_job().unwrap();
        let window = OwnedWindow::bind(owned_hwnd, job.as_raw_handle())
            .expect("the fixture window is visible and owned by its job");
        let initial = window_rect(owned_hwnd);
        let unrelated_initial = window_rect(other_hwnd);
        let original_foreground = unsafe { GetForegroundWindow() };

        assert!(OwnedWindow::bind(other_hwnd, job.as_raw_handle()).is_none());
        assert!(!window.move_to(unrelated_job.as_raw_handle(), 300, 260, None));
        assert_eq!(window_rect(owned_hwnd), initial);
        assert!(window.move_to(job.as_raw_handle(), 300, 260, None));
        let deadline = Instant::now() + Duration::from_secs(3);
        while window_rect(owned_hwnd) != (300, 260, initial.2, initial.3) {
            assert!(
                Instant::now() < deadline,
                "owned window did not relocate with the same size"
            );
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(window_rect(other_hwnd), unrelated_initial);
        assert_eq!(unsafe { GetForegroundWindow() }, original_foreground);
        drop(job);
        drop(unrelated_job);
        owned.stop(Duration::from_secs(1)).unwrap();
        unrelated.stop(Duration::from_secs(1)).unwrap();
    }

    #[test]
    #[ignore = "invoked as a disposable process by the native placement fixture"]
    fn placement_gui_child() {
        if !Path::new("placement-fixture").is_file() {
            return;
        }
        let class: Vec<u16> = "STATIC".encode_utf16().chain([0]).collect();
        let title: Vec<u16> = "Amaterasu placement fixture"
            .encode_utf16()
            .chain([0])
            .collect();
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPEDWINDOW,
                20,
                40,
                220,
                160,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            )
        };
        assert!(!hwnd.is_null());
        unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        fs::write("window", (hwnd as usize).to_string()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            let mut message = MSG::default();
            while unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
                unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn placement_preserves_size_in_negative_and_oversized_monitor_geometry() {
        let target = RECT {
            left: -1920,
            top: -200,
            right: 0,
            bottom: 840,
        };
        let mut window = RECT {
            left: 50,
            top: 50,
            right: 1330,
            bottom: 770,
        };
        assert_eq!(centered(&window, &target), Some((-1600, -40)));
        window.right = 4050;
        assert_eq!(centered(&window, &target), Some((-1920, -40)));
        window.right = window.left;
        assert_eq!(centered(&window, &target), None);
    }

    #[test]
    fn full_screen_windows_fill_the_prepared_monitor_and_others_keep_their_size() {
        let rect = |left, top, right, bottom| RECT {
            left,
            top,
            right,
            bottom,
        };
        let target = Monitor {
            handle: null_mut(),
            bounds: rect(-1280, 0, 0, 720),
            work: rect(-1280, 0, 0, 680),
        };
        let screen = rect(0, 0, 3840, 2160);
        assert_eq!(
            destination(&screen, Some(&screen), &target),
            Some((-1280, 0, Some((1280, 720))))
        );
        assert_eq!(
            destination(&rect(100, 100, 740, 580), Some(&screen), &target),
            Some((-960, 100, None))
        );
        assert_eq!(destination(&screen, None, &target), Some((-1280, 0, None)));
    }

    #[test]
    fn relocation_requests_are_spaced_and_bounded() {
        let start = Instant::now();
        let mut moves = Moves {
            count: 1,
            last: start,
        };
        let standard = WindowPlacement::default();
        assert_eq!(standard.watch, Duration::from_secs(8));
        assert!(!standard.fit_fullscreen);
        assert!(!moves.due(start + standard.watch, standard));
        let policy = WindowPlacement {
            attempts: std::num::NonZeroU8::new(3).unwrap(),
            retry_interval: Duration::from_millis(500),
            ..standard
        };
        assert!(!moves.due(start, policy));
        assert!(moves.due(start + policy.retry_interval, policy));
        moves.count = policy.attempts.get();
        assert!(!moves.due(start + policy.watch, policy));
    }

    #[test]
    fn incomplete_capture_monitor_identity_cannot_authorize_placement() {
        for device in ["".to_string(), "\\\\.\\DISPLAY1".to_string()] {
            let placement = WindowsPlacement::new(device, "unverified".into());
            assert!(placement.monitor().is_none());
        }
    }
}
