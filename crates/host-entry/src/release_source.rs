//! First-party native release directory providers, selected by signed module ID.
//! Discovery may select a directory. The shell still verifies every offer.
use super::{Error, Module, Selection};
use std::path::{Component, Path, PathBuf};

const MAX_MAJOR: u32 = 2;
const INTERFACE: &str = "release-source";

pub(super) fn source(
    exe: &Path,
    configured: Option<std::ffi::OsString>,
    provider: bool,
) -> Result<Option<std::ffi::OsString>, Error> {
    if configured.is_some() || provider {
        return Ok(configured);
    }
    match exe.with_file_name("updates").symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(Some(super::deployment::public_feed().into()))
        }
        Err(e) => Err(e.into()),
        Ok(_) => Ok(None),
    }
}

pub(super) fn feed_directory(exe: &Path, configured: Option<PathBuf>) -> Result<PathBuf, Error> {
    if let Some(path) = configured {
        if !path.is_absolute() {
            return Err("expected an absolute release path".into());
        }
        return Ok(path);
    }
    // A fresh install can inspect its complete signed seed. An administrator
    // can then drop a differential offer beside it without changing that seed.
    // Never hide an incomplete or damaged configured source by falling back.
    let updates = exe.with_file_name("updates");
    match updates.symlink_metadata() {
        Ok(_) => Ok(updates),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(exe.with_file_name("signed").join("vibeshine-core"))
        }
        Err(e) => Err(e.into()),
    }
}

fn contract(module: &Module, id: &str) -> Result<u32, Error> {
    if module.id != id
        || module.publisher != "native"
        || module.kind != "library"
        || !module.grants.iter().any(|g| g == "native")
        || !matches!(
            Path::new(&module.file)
                .components()
                .collect::<Vec<_>>()
                .as_slice(),
            [Component::Normal(_)]
        )
    {
        return Err("unauthorized release provider".into());
    }
    module
        .provides
        .iter()
        .filter(|v| v.name == INTERFACE && (1..=MAX_MAJOR).contains(&v.major))
        .map(|v| v.major)
        .max()
        .ok_or_else(|| "unsupported release provider".into())
}

fn component(bytes: &[u8], length: usize) -> Result<&str, Error> {
    if let Some(value) = bytes.get(..length)
        && !value.is_empty()
        && value
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
    {
        return Ok(std::str::from_utf8(value)?);
    }
    Err("invalid release directory".into())
}

impl Selection {
    pub(super) fn resolve_feed(&self, base: PathBuf) -> Result<PathBuf, Error> {
        let Some(id) = std::env::var_os("AMATERASU_RELEASE_PROVIDER") else {
            return Ok(base);
        };
        let id = id.to_str().ok_or("invalid release provider")?;
        let module = self
            .graph
            .modules
            .get(id)
            .ok_or("unknown release provider")?;
        let major = contract(module, id)?;
        if !self.directory.is_absolute() {
            return Err("invalid image directory".into());
        }
        let image = self.directory.join(&module.file);
        let meta = image.symlink_metadata()?;
        if !meta.is_file() || meta.len() != module.size {
            return Err("invalid provider image".into());
        }
        // The verified shell retains its selection lease for this whole call.
        let mut input = std::fs::File::open(&image)?;
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        std::io::copy(&mut input, &mut digest)?;
        if hex::encode(digest.finalize()) != module.sha256 {
            return Err("release provider changed".into());
        }
        let mut bytes = [0u8; 64];
        let length = channel(&image, major, &mut bytes)?;
        let directory = component(&bytes, length)?;
        eprintln!("Selected {id} {INTERFACE}/{major} directory {directory}");
        Ok(base.join(directory))
    }
}

#[allow(unsafe_code)]
fn channel(image: &Path, major: u32, out: &mut [u8]) -> Result<usize, Error> {
    use libloading::Library;
    // SAFETY: the launcher checked the directory and native endorsements.
    // The absolute path above is part of that selection. Only signed native
    // publishers can execute here. This is not an untrusted plugin boundary.
    #[cfg(windows)]
    let library = unsafe {
        use libloading::os::windows::{
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library as WinLibrary,
        };
        Library::from(WinLibrary::load_with_flags(
            image,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )?)
    };
    #[cfg(not(windows))]
    let library = unsafe { Library::new(image)? };
    // SAFETY: the provider accepts a borrowed writable buffer for this call
    // and returns a byte count. It must never retain pointers or unwind.
    unsafe {
        if major == 1 {
            type V1 = unsafe extern "C" fn(*mut u8, usize) -> usize;
            let call = library.get::<V1>(b"amaterasu_release_source_v1\0")?;
            Ok(call(out.as_mut_ptr(), out.len()))
        } else {
            type V2 = unsafe extern "C" fn(u32, *mut u8, usize) -> usize;
            let platform = if cfg!(windows) {
                2
            } else if cfg!(target_os = "linux") {
                1
            } else {
                0
            };
            let call = library.get::<V2>(b"amaterasu_release_source_v2\0")?;
            Ok(call(platform, out.as_mut_ptr(), out.len()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn use_the_complete_seed_only_until_a_source_is_configured() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("vibeshine-core");
        let default = root.path().join("updates");
        let custom = root.path().join("custom");
        assert_eq!(
            feed_directory(&exe, None).unwrap(),
            root.path().join("signed/vibeshine-core")
        );
        assert_eq!(
            source(&exe, None, false).unwrap().unwrap(),
            super::super::deployment::public_feed()
        );
        assert!(source(&exe, None, true).unwrap().is_none());
        assert_eq!(
            source(&exe, Some(custom.clone().into()), false)
                .unwrap()
                .unwrap(),
            custom.as_os_str()
        );
        std::fs::create_dir(&default).unwrap();
        assert!(source(&exe, None, false).unwrap().is_none());
        assert_eq!(feed_directory(&exe, None).unwrap(), default);
        assert_eq!(feed_directory(&exe, Some(custom.clone())).unwrap(), custom);
        assert!(feed_directory(&exe, Some(PathBuf::from("relative"))).is_err());
    }

    #[test]
    fn directory_must_be_one_bounded_component() {
        assert_eq!(component(b"stable-2", 8).unwrap(), "stable-2");
        for raw in ["", "..", "a/b", "C:", "a\\b", "x\0"] {
            assert!(component(raw.as_bytes(), raw.len()).is_err());
        }
        assert!(component(b"good", 5).is_err());
    }
    #[test]
    fn require_exact_native_authorization_and_supported_interface() {
        let mut module: Module = serde_json::from_value(serde_json::json!({
          "id":"host.region","version":1,"kind":"library","file":"region.so",
          "publisher":"native","grants":["native"],"size":100,"sha256":"unused",
          "provides":[{"name":"release-source","major":1,"minor":0},
                      {"name":"release-source","major":2,"minor":0}]
        }))
        .unwrap();
        assert_eq!(contract(&module, "host.region").unwrap(), MAX_MAJOR);
        assert!(contract(&module, "host.other").is_err());
        module.publisher = "pairing".to_string();
        assert!(contract(&module, "host.region").is_err());
        module.publisher = "native".to_string();
        module.grants.clear();
        assert!(contract(&module, "host.region").is_err());
        module.grants.push("native".to_string());
        module.provides.clear();
        assert!(contract(&module, "host.region").is_err());
    }
}
