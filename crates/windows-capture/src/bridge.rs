//! Native ABI for the signed host.video.capture module. Only the open request and
//! occasional diagnostics use JSON. No Rust reference, object layout, allocator
//! or unwinding crosses the DLL boundary. The capture thread owns the session.
//! A frame lease may outlive it and retire on an encoder callback thread.
use super::*;
use crate::wire::Frame;
use std::{
    ffi::c_void,
    num::NonZeroUsize,
    panic::{AssertUnwindSafe, catch_unwind},
};
use vibeshine_sdk::{
    encoder::{FrameKind, NativeFormat, PixelFormat},
    lifecycle::CleanupFailure,
    logging::Diagnostic,
};

pub const MODULE: streaming_updates::Module<'static> = streaming_updates::Module {
    id: "host.video.capture",
    contract: "windows-capture/1",
    bundled: env!("CARGO_PKG_VERSION"),
    target: streaming_updates::TARGET,
    limit: 128 << 20,
    validate: streaming_updates::library_format,
};

type Log = unsafe extern "C" fn(usize, *const u8, usize);
type Entry = unsafe extern "C" fn() -> *const c_void;
type Open = unsafe extern "C" fn(*const u8, usize, Log, usize) -> usize;
type Poll = unsafe extern "C" fn(usize, u64, *mut Frame) -> i32;
type Release = unsafe extern "C" fn(usize);
type Close = unsafe extern "C" fn(usize) -> i32;

#[repr(C)]
struct Table {
    version: u32,
    size: u32,
    open: Option<Open>,
    poll: Option<Poll>,
    release: Option<Release>,
    close: Option<Close>,
}

struct Api {
    open: Open,
    poll: Poll,
    release: Release,
    close: Close,
}

impl Api {
    /// SAFETY: the provider lends a readable two-word header followed by
    /// the declared table bytes for the lifetime of its loaded image.
    unsafe fn read(ptr: *const c_void) -> Option<Self> {
        let ptr = ptr.cast::<u32>();
        if ptr.is_null()
            || !ptr.cast::<Table>().is_aligned()
            || unsafe { *ptr != 1 || *ptr.add(1) < size_of::<Table>() as u32 }
        {
            return None;
        }
        // A versioned export can be incomplete. Check nullable function
        // pointers before constructing a callable API.
        let table = unsafe { &*ptr.cast::<Table>() };
        Some(Self {
            open: table.open?,
            poll: table.poll?,
            release: table.release?,
            close: table.close?,
        })
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    route: CaptureRoute,
    name: String,
    devices: Vec<String>,
    size: Option<(u32, u32)>,
    format: CaptureFormat,
}

mod provider;
pub use provider::provider_api;
mod loader;
pub(super) use loader::Session;
