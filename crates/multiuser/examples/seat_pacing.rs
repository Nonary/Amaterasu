//! Optional Windows x64 ReShade add-on. No injection, profile or driver edits.
//! ReShade API v18, addon_event::finish_present (100), include/reshade_events.hpp.
#![cfg(windows)]
#![allow(unsafe_code)]
#[allow(dead_code)] // Host-only mailbox operations share the wire layout.
#[path = "../src/pacing/channel.rs"]
mod channel;
use channel::Channel;
use std::{
    ffi::c_void,
    sync::{Mutex, atomic::Ordering},
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::HMODULE,
    System::{
        LibraryLoader::GetProcAddress,
        RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId},
        Threading::GetCurrentProcess,
    },
};

const FINISH_PRESENT: u32 = 100;
struct Pacer {
    channel: Channel,
    session: u32,
    last: Option<Instant>,
    swapchain: usize,
}

static PACER: Mutex<Option<Pacer>> = Mutex::new(None);

extern "C" fn presented(_: *mut c_void, swapchain: *mut c_void) {
    let Ok(mut guard) = PACER.try_lock() else {
        return;
    };
    let Some(pacer) = guard.as_mut() else { return };
    // Ignore auxiliary windows while the selected chain is active.
    let now = Instant::now();
    if pacer.swapchain != swapchain as usize
        && pacer
            .last
            .is_some_and(|last| last.elapsed().as_millis() < 500)
    {
        return;
    }
    pacer.swapchain = swapchain as usize;
    let page = pacer.channel.page();
    page.frames.fetch_add(1, Ordering::Relaxed);
    if let (Some(last), Some(period)) = (pacer.last, page.period()) {
        // SAFETY: console switches take precedence even before the next sample.
        let console = unsafe { WTSGetActiveConsoleSessionId() };
        if console != u32::MAX
            && (console == pacer.session) == pacer.channel.launcher_pid().is_some()
        {
            let deadline = last + period;
            if deadline > now {
                std::thread::sleep(deadline - now);
            }
        }
    }
    pacer.last = Some(Instant::now());
}

fn game_channel(pid: u32, born: u64, session: u32, console: u32) -> Option<Channel> {
    if console == u32::MAX {
        return None;
    }
    if session != console {
        return Channel::open(pid, born, true);
    }
    // Installing the add-on opts a game into reporting. Only a verified
    // player job may publish a command. Direct launches do not depend on
    // gamepad permission or any controller environment overrides.
    let launcher = match std::env::var_os("AMATERASU_PROFILE_LAUNCHER") {
        Some(id) => id.to_str()?.parse().ok()?,
        None => 0,
    };
    Channel::profile(pid, born, Some(launcher))
}

type Register = unsafe extern "C" fn(HMODULE, u32) -> bool;
type Event = unsafe extern "C" fn(u32, extern "C" fn(*mut c_void, *mut c_void));
type Unregister = unsafe extern "C" fn(HMODULE);

/// # Safety
/// ReShade supplies the two live module handles for the add-on lifetime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AddonInit(module: HMODULE, reshade: HMODULE) -> bool {
    let pid = std::process::id();
    let mut session = 0;
    // SAFETY: the process pseudo-handle is valid locally. Resolve only the
    // published x64 entry points from the calling ReShade module.
    unsafe {
        let Some(register) = GetProcAddress(reshade, c"ReShadeRegisterAddon".as_ptr().cast())
        else {
            return false;
        };
        let Some(event) = GetProcAddress(reshade, c"ReShadeRegisterEvent".as_ptr().cast()) else {
            return false;
        };
        if GetProcAddress(reshade, c"ReShadeUnregisterAddon".as_ptr().cast()).is_none()
            || !std::mem::transmute::<unsafe extern "system" fn() -> isize, Register>(register)(
                module, 18,
            )
        {
            return false;
        }
        if ProcessIdToSessionId(pid, &mut session) != 0
            && session != 0
            && let Some(born) = channel::creation(GetCurrentProcess())
            && let Some(channel) = game_channel(pid, born, session, WTSGetActiveConsoleSessionId())
            && let Ok(mut guard) = PACER.lock()
        {
            *guard = Some(Pacer {
                channel,
                session,
                last: None,
                swapchain: 0,
            });
            drop(guard);
            std::mem::transmute::<unsafe extern "system" fn() -> isize, Event>(event)(
                FINISH_PRESENT,
                presented,
            );
        }
    }
    true
}

/// # Safety
/// Called by ReShade before unloading this registered module.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AddonUninit(module: HMODULE, reshade: HMODULE) {
    // SAFETY: ReShade removes all registered callbacks for this module.
    unsafe {
        if let Some(unregister) = GetProcAddress(reshade, c"ReShadeUnregisterAddon".as_ptr().cast())
        {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, Unregister>(unregister)(
                module,
            );
        }
    }
    if let Ok(mut guard) = PACER.lock() {
        guard.take();
    }
}

#[cfg(test)]
#[test]
fn present_callback_obeys_only_fresh_periods_on_the_selected_chain() {
    let pid = std::process::id();
    let game = Channel::open(pid, 687, true).unwrap();
    let writer = Channel::open(pid, 687, false).unwrap();
    // SAFETY: query only, simulate a different seat for the callback.
    let console = unsafe { WTSGetActiveConsoleSessionId() };
    *PACER.lock().unwrap() = Some(Pacer {
        channel: game,
        session: console.wrapping_add(1),
        last: None,
        swapchain: 0,
    });
    let page = writer.page();
    page.publish(25.);
    let start = Instant::now();
    presented(std::ptr::null_mut(), std::ptr::null_mut());
    presented(std::ptr::null_mut(), std::ptr::dangling_mut());
    presented(std::ptr::null_mut(), std::ptr::null_mut());
    assert_eq!(page.frames.load(Ordering::Relaxed), 2);
    assert!(start.elapsed().as_millis() >= 38);
    page.clear();
    presented(std::ptr::null_mut(), std::ptr::null_mut());
    assert_eq!(page.frames.load(Ordering::Relaxed), 3);
    PACER.lock().unwrap().take();

    // The same callback supports an explicitly installed profile add-on.
    // A normal console game sees no pacing in the absence of a command.
    let game = Channel::profile(pid, 688, Some(0)).unwrap();
    let writer = Channel::profile(pid, 688, None).unwrap();
    assert!(Channel::open(pid, 688, false).is_none());
    assert_eq!(writer.page().period(), None);
    *PACER.lock().unwrap() = Some(Pacer {
        channel: game,
        session: console,
        last: None,
        swapchain: 0,
    });
    presented(std::ptr::null_mut(), std::ptr::null_mut());
    writer.page().publish(25.);
    let start = Instant::now();
    presented(std::ptr::null_mut(), std::ptr::null_mut());
    assert!(start.elapsed().as_millis() >= 35);
    writer.page().clear();
    PACER.lock().unwrap().take();
}
