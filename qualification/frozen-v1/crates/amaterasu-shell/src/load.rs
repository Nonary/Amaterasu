//! Only the verified entry is called. Rust types, allocators and error objects
//! do not cross this boundary. The entry and its native dependencies are
//! project code with the full authority of this process.
use crate::{Result, store::Store, trust::Graph};
use libloading::Library;
use std::{fs, path::PathBuf, sync::OnceLock};

static MARKER: OnceLock<PathBuf> = OnceLock::new();

extern "C" fn ready() -> bool {
    static READY: OnceLock<bool> = OnceLock::new();
    *READY.get_or_init(|| {
        if crate::supervise::is_attached() {
            return crate::supervise::confirm_attached();
        }
        MARKER
            .get()
            .is_none_or(|path| fs::write(path, b"ready").is_ok())
    })
}

type Start = unsafe extern "C" fn(*const u8, usize, extern "C" fn() -> bool) -> i32;

#[allow(unsafe_code)]
pub fn run(store: &Store, graph: &Graph, args: &[String], marker: Option<PathBuf>) -> Result<i32> {
    let dir = store.image(graph);
    let entry = dir.join(&graph.entry().file);
    let context = serde_json::to_vec(&serde_json::json!({
        "directory": dir,
        "graph": graph,
        "arguments": args,
        "trial": marker.is_some() || crate::supervise::is_attached(),
    }))?;
    if let Some(path) = marker {
        MARKER.set(path).map_err(|_| "already running")?;
    }
    // SAFETY: the caller checked the complete directory and delegated native
    // publisher. Only the absolute entry of that immutable image is used.
    // Keep it mapped through process exit, including TLS/thread destructors.
    #[cfg(not(windows))]
    let library = unsafe {
        let handle = libloading::os::unix::Library::open(
            Some(entry),
            libloading::os::unix::RTLD_NOW | libloading::os::unix::RTLD_LOCAL,
        )?;
        Library::from(handle)
    };
    #[cfg(windows)]
    let library = unsafe {
        use windows_sys::Win32::System::LibraryLoader::{
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        };
        Library::from(libloading::os::windows::Library::load_with_flags(
            entry,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )?)
    };
    let library = Box::leak(Box::new(library));
    // SAFETY: the signed entry promises this version of the C interface.
    // The borrowed buffer remains valid until the call returns. The callback
    // has no parameters, does not unwind, and lives as long as the process.
    let start = unsafe { library.get::<Start>(b"amaterasu_start_v1\0")? };
    Ok(unsafe { start(context.as_ptr(), context.len(), ready) })
}
