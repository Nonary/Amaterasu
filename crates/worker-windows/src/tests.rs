use super::*;
use std::{
    fs,
    io::{Read, Write},
    os::windows::ffi::OsStringExt,
    sync::mpsc,
    thread,
    time::Duration,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

#[test]
fn launch_environment_is_explicit_and_unambiguous() {
    let var = ("VIBESHINE_EFFECTIVE_GRANTS".to_owned(), "{}".to_owned());
    let build =
        |vars: &[(String, String)]| environment(vars, Some(std::path::Path::new("C:/Local")));
    let block = build(std::slice::from_ref(&var)).unwrap();
    let text = String::from_utf16(&block).unwrap();
    assert!(text.starts_with("LOCALAPPDATA=C:/Local\0SystemRoot="));
    assert!(text.ends_with("\0VIBESHINE_EFFECTIVE_GRANTS={}\0\0"));
    assert_eq!(text.matches('\0').count(), 4);
    for pair in [
        ("PATH", "x"),
        ("VIBESHINE_X=Y", "x"),
        ("VIBESHINE_X", "x\0TEMP=y"),
    ] {
        assert!(build(&[(pair.0.into(), pair.1.into())]).is_err());
    }
    assert!(build(&[var.clone(), var]).is_err());
}

#[test]
fn process_needs_the_exact_container_identity() {
    let user = account().unwrap();
    assert!(user.starts_with("S-1-"));
    assert!(identity::verify(unsafe { GetCurrentProcess() }, &user, "S-1-15-2-0").is_err());
}

#[test]
fn native_launch_omits_local_profile_and_inherited_environment() {
    let block = environment(&[("VIBESHINE_TEST".into(), "1".into())], None).unwrap();
    let text = String::from_utf16(&block).unwrap();
    assert!(text.starts_with("SystemRoot="));
    assert!(text.ends_with("\0VIBESHINE_TEST=1\0\0"));
    assert_eq!(text.matches('\0').count(), 3);
    assert!(environment(&[("LOCALAPPDATA".into(), "x".into())], None).is_err());
    assert!(environment(&[("PATH".into(), "x".into())], None).is_err());
}

const CHILD: &str = "VIBESHINE_APPCONTAINER_TEST";
const NATIVE_CHILD: &str = "VIBESHINE_NATIVE_TEST";

#[test]
fn check_native_child_when_relaunched() {
    if std::env::var(NATIVE_CHILD).as_deref() != Ok("1") {
        return;
    }
    assert!(native_account().is_ok());
    let mut byte = [0u8];
    io::stdin().read_exact(&mut byte).unwrap();
    assert_eq!(byte, *b"Q");
    io::stdout().write_all(b"native pipe confirmed").unwrap();
}

#[test]
#[ignore = "requires a disposable Windows host already running as an elevated administrator or SYSTEM"]
fn full_trust_worker_rechecks_identity_approval_and_cleanup() -> io::Result<()> {
    native_account()?;
    let bytes = fs::read(std::env::current_exe()?)?;
    for approved in [false, true] {
        let (reader, mut input) = io::pipe()?;
        let (mut output, writer) = io::pipe()?;
        let (_errors, diagnostics) = io::pipe()?;
        let mut checked = false;
        let result = spawn_native_checked(
            &bytes,
            &[(NATIVE_CHILD.into(), "1".into())],
            reader.into(),
            writer.into(),
            diagnostics.into(),
            &[],
            || {
                checked = true;
                approved
            },
        );
        if !approved {
            let failure = result.err().expect("a revoked native worker started");
            if !checked {
                return Err(failure);
            }
            assert_eq!(failure.kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(output.read(&mut [0u8])?, 0);
            continue;
        }
        let mut child = result?;
        assert!(checked);
        assert!(child._profile.is_none());
        let name = child._image.path();
        let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&name[..name.len() - 1]));
        assert!(fs::OpenOptions::new().write(true).open(&path).is_err());
        input.write_all(b"Q")?;
        drop(input);
        let status = child.wait()?;
        drop(child);
        let mut received = String::new();
        output.read_to_string(&mut received)?;
        assert!(
            status.success(),
            "native test failed with {status} and output {received}"
        );
        assert!(received.contains("native pipe confirmed"));
        assert!(!path.parent().unwrap().try_exists()?);
    }
    Ok(())
}

#[test]
fn check_child_when_relaunched() {
    if std::env::var(CHILD).as_deref() != Ok("1") {
        return;
    }
    let directory = std::env::current_exe().unwrap();
    let sibling = directory.with_file_name("sibling.dll");
    assert!(
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(sibling)
            .is_err()
    );
    let mut byte = [0u8];
    io::stdin().read_exact(&mut byte).unwrap();
    assert_eq!(byte, *b"Q");
    io::stdout().write_all(b"owned pipe confirmed").unwrap();
}

#[test]
#[ignore = "requires native Windows 10 or later with AppContainer support"]
fn native_job_inherits_only_selected_pipes_and_cleans_up() -> io::Result<()> {
    let bytes = fs::read(std::env::current_exe()?)?;
    let (reader, mut input) = io::pipe()?;
    let (mut output, writer) = io::pipe()?;
    let (_errors, diagnostics) = io::pipe()?;
    let (mut withheld, other) = io::pipe()?;
    check(unsafe {
        SetHandleInformation(
            other.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    })?;
    let mut child = spawn_checked(
        &bytes,
        &[(CHILD.into(), "1".into())],
        reader.into(),
        writer.into(),
        diagnostics.into(),
        &[],
        || true,
    )?;
    drop(other);
    let (send, done) = mpsc::channel();
    thread::spawn(move || {
        let _ = send.send(withheld.read(&mut [0u8]));
    });
    // If another inheritable handle escaped, EOF waits on the child.
    assert_eq!(done.recv_timeout(Duration::from_secs(2)).unwrap()?, 0);
    if let Some(status) = child.try_wait()? {
        panic!("sandboxed test exited before the input handshake: {status}");
    }
    let name = child._image.path();
    let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&name[..name.len() - 1]));
    assert!(fs::OpenOptions::new().write(true).open(&path).is_err());
    input.write_all(b"Q")?;
    drop(input);
    let status = child.wait()?;
    drop(child);
    let mut received = String::new();
    output.read_to_string(&mut received)?;
    assert!(
        status.success(),
        "sandboxed test failed with {status} and output {received}"
    );
    assert!(received.contains("owned pipe confirmed"));
    assert!(!path.parent().unwrap().try_exists()?);
    Ok(())
}

#[test]
#[ignore = "requires native Windows 10 or later with AppContainer support"]
fn revocation_during_staging_never_resumes_the_child() -> io::Result<()> {
    let bytes = fs::read(std::env::current_exe()?)?;
    let (reader, _input) = io::pipe()?;
    let (mut output, writer) = io::pipe()?;
    let (_errors, diagnostics) = io::pipe()?;
    let mut checked = false;
    let result = spawn_checked(
        &bytes,
        &[(CHILD.into(), "1".into())],
        reader.into(),
        writer.into(),
        diagnostics.into(),
        &[],
        || {
            checked = true;
            false
        },
    );
    let failure = result.err().expect("a revoked worker started");
    if !checked {
        return Err(failure);
    }
    assert_eq!(failure.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(output.read(&mut [0u8])?, 0);
    Ok(())
}
