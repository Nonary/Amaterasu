//! Stage the verified executable once, lock it and compare the entire image.
//! AppContainers get read and execute access only. Native images live under
//! Program Files with an administrator-only protected DACL.
use super::{SystemLibrary, check, cleanup_warning, wide};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Component, Path, PathBuf, Prefix},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{
        CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
        GetDriveTypeW, GetVolumeInformationW,
    },
    System::{SystemServices::FILE_PERSISTENT_ACLS, WindowsProgramming::DRIVE_FIXED},
    UI::Shell::{FOLDERID_LocalAppData, FOLDERID_ProgramFiles, KF_FLAG_DEFAULT_PATH},
};

// The shell and COM libraries load desktop components. Keep them out of
// the worker's import table in service and SSH sessions without a desktop.
pub(super) fn local_folder() -> io::Result<PathBuf> {
    known_folder(&FOLDERID_LocalAppData, 0)
}

fn known_folder(id: &windows_sys::core::GUID, flags: u32) -> io::Result<PathBuf> {
    use windows_sys::core::{GUID, w};
    type KnownFolder =
        unsafe extern "system" fn(*const GUID, u32, *mut std::ffi::c_void, *mut *mut u16) -> i32;
    type TaskMemFree = unsafe extern "system" fn(*const std::ffi::c_void);
    let mut raw = null_mut();
    // SAFETY: the shell owns the source of this path, independent of inherited
    // TEMP and PATH. Release its allocated string even on an API failure.
    let path = unsafe {
        let shell = SystemLibrary::load(w!("shell32.dll"))?;
        let com = SystemLibrary::load(w!("ole32.dll"))?;
        let known_folder: KnownFolder = std::mem::transmute(shell.symbol(c"SHGetKnownFolderPath")?);
        let free: TaskMemFree = std::mem::transmute(com.symbol(c"CoTaskMemFree")?);
        let status = known_folder(id, flags, null_mut(), &mut raw);
        if status != 0 || raw.is_null() {
            free(raw.cast());
            return Err(io::Error::other(
                "required Windows known folder unavailable",
            ));
        }
        let mut len = 0;
        while *raw.add(len) != 0 {
            len += 1;
        }
        let path = OsString::from_wide(std::slice::from_raw_parts(raw, len));
        free(raw.cast());
        PathBuf::from(path)
    };
    if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_) | Prefix::Disk(_)))
    {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(path)
}

fn lock_directory(path: &Path) -> io::Result<File> {
    let directory = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let info = directory.metadata()?;
    if !info.is_dir() || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(directory)
}

fn make_directory(path: &Path, acl: &str) -> io::Result<()> {
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let acl = wide(acl);
    let mut descriptor = null_mut();
    // SAFETY: all SIDs are OS-provided or well-known. Set a protected
    // DACL during creation, never open an existing staging directory.
    unsafe {
        check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            acl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        ))?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let result = check(CreateDirectoryW(path.as_ptr(), &attributes));
        LocalFree(descriptor);
        result
    }
}

pub(super) struct Image {
    directory: PathBuf,
    _parents: Vec<File>,
    lock: Option<File>,
    file: Option<File>,
    created: bool,
}

impl Image {
    pub(super) fn new(
        bytes: &[u8],
        user: &str,
        package: &str,
        app_data: &Path,
    ) -> io::Result<Self> {
        let parent = fs::canonicalize(app_data)?;
        let parent_lock = lock_directory(&parent)?;
        let directory = parent.join(format!("Amaterasu.{package}"));
        let acl = format!(
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{user})(A;OICI;FRFX;;;{package})(A;OICI;RC;;;OW)"
        );
        Self::create(bytes, directory, vec![parent_lock], &acl)
    }

    /// Use the machine's default Program Files location. Reject network
    /// drives, redirecting links and volumes unable to enforce the DACL.
    pub(super) fn native(bytes: &[u8]) -> io::Result<Self> {
        let programs = known_folder(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT_PATH as u32)?;
        if !programs.is_absolute()
            || !matches!(programs.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let parents: Vec<_> = programs.ancestors().collect();
        let root: Vec<_> = parents
            .last()
            .unwrap()
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        let mut flags = 0;
        // SAFETY: root is a NUL-terminated local drive root. The flags
        // pointer is the only requested output from GetVolumeInformationW.
        unsafe {
            if GetDriveTypeW(root.as_ptr()) != DRIVE_FIXED {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            check(GetVolumeInformationW(
                root.as_ptr(),
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                &mut flags,
                null_mut(),
                0,
            ))?;
        }
        if flags & FILE_PERSISTENT_ACLS == 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let locks = parents
            .into_iter()
            .rev()
            .map(lock_directory)
            .collect::<io::Result<_>>()?;
        let directory = programs.join(format!(
            "Amaterasu.Native.{:032x}",
            super::identity::nonce()?
        ));
        // A filtered token for the same desktop user must not be able to
        // modify the files, including via the owner's implicit WRITE_DAC.
        Self::create(
            bytes,
            directory,
            locks,
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;RC;;;OW)",
        )
    }

    fn create(bytes: &[u8], directory: PathBuf, parents: Vec<File>, acl: &str) -> io::Result<Self> {
        make_directory(&directory, acl)?;
        let mut image = Self {
            directory,
            _parents: parents,
            lock: None,
            file: None,
            created: false,
        };
        image.lock = Some(lock_directory(&image.directory)?);
        let path = image.directory.join("worker.exe");
        {
            let mut writer = OpenOptions::new()
                .write(true)
                .create_new(true)
                .share_mode(0)
                .open(&path)?;
            image.created = true;
            writer.write_all(bytes)?;
        }
        // A write handle would prevent mapping this executable. Re-open it
        // without write/delete sharing and compare the entire pinned image.
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)?;
        let info = file.metadata()?;
        if !info.is_file()
            || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || info.len() != bytes.len() as u64
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut buffer = [0u8; 16384];
        for chunk in bytes.chunks(buffer.len()) {
            let block = &mut buffer[..chunk.len()];
            file.read_exact(block)?;
            if block != chunk {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        image.file = Some(file);
        Ok(image)
    }

    pub(super) fn path(&self) -> Vec<u16> {
        self.directory
            .join("worker.exe")
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect()
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        drop(self.file.take());
        if self.created && fs::remove_file(self.directory.join("worker.exe")).is_err() {
            cleanup_warning("Windows could not remove the staged worker image");
        }
        drop(self.lock.take());
        // Remove only our empty directory. Never follow unknown children.
        if fs::remove_dir(&self.directory).is_err() {
            cleanup_warning("Windows could not remove the staging directory");
        }
    }
}
