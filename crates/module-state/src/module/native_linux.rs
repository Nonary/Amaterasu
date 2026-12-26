//! Full-trust third-party providers run as a separate child of an already
//! privileged host. Only the local authorization path can select this backend.
use super::*;
use std::io::{self, Read};
use vibeshine_sdk::privileges::{Level, NATIVE_APPROVAL_ENV};

pub(super) fn spawn(
    module: &VerifiedModule,
    approval: &Activation,
    resources: Resources<'_>,
    input: Stdio,
    output: Stdio,
) -> Result<WorkerProcess, Error> {
    let uid = rustix::process::getuid();
    if !uid.is_root() || !rustix::process::geteuid().is_root() {
        return Err("native plugins require an already privileged Linux host".into());
    }
    if !module
        .privilege_request()
        .is_some_and(|request| request.level == Level::Root)
        || !approval.is_native()
        || resources.stdio_settings
        || resources.observer_error_replies
        || resources.network.is_some()
        || resources.encoder.is_some()
        || resources.encoder_channel.is_some()
        || resources.processor.is_some()
    {
        return Err("unsupported native plugin role or resource".into());
    }
    let trace = Trace::bind(module.owner());
    let starting = trace.action("worker.spawn", Duration::from_secs(1));
    let _scope = starting.enter();
    let (host, diagnostics) = UnixStream::pair()?;
    let (mut launch, gate) = bootstrap(&module.artifact, uid, &host)?;
    launch.env(NATIVE_APPROVAL_ENV, approval.grants_json());
    let rpc = resources.services.is_some() || resources.state.is_some();
    let capabilities = if resources.settings.is_some() || rpc {
        let (broker, endpoint) = UnixStream::pair()?;
        send_fd(&host, b"S", endpoint.as_fd())?;
        if resources.settings.is_some() {
            launch.env("VIBESHINE_SETTINGS_CHANNEL", "1");
        }
        if rpc {
            launch.env(worker::PRIVATE_RPC_ENV, "1");
        }
        Some(broker)
    } else {
        None
    };
    host.shutdown(Shutdown::Write)?;
    launch
        .stdin(input)
        .stdout(output)
        .stderr(OwnedFd::from(diagnostics));
    let (mut process, watch) = start(
        module,
        false,
        trace,
        Some(approval.clone()),
        host,
        move || launch.spawn(),
    )?;
    // The reaper owns the child and its resource claim before any plugin
    // code executes. Failing the gate drops the child through normal cleanup.
    serve_capabilities(
        process.owner.as_mut().unwrap(),
        capabilities,
        resources,
        Some(approval),
    )?;
    let process = supervise(process, watch)?;
    release(gate, || approval.refresh())?;
    starting.finish(Outcome::Completed);
    Ok(process)
}

fn bootstrap(
    bytes: &[u8],
    uid: rustix::process::Uid,
    host: &UnixStream,
) -> Result<(Command, UnixStream), Error> {
    if !bytes.starts_with(b"\x7fELF") {
        return Err("expected a native Linux ELF provider".into());
    }
    let image = sealed_image(bytes)?;
    let (gate, endpoint) = UnixStream::pair()?;
    send_fd(host, b"I", image.as_fd())?;
    send_fd(host, b"A", endpoint.as_fd())?;
    let mut launch = Command::new("/usr/bin/python3");
    launch
        .args(["-I", "-S", "-c", include_str!("native_linux.py")])
        .arg(std::process::id().to_string())
        .arg(uid.as_raw().to_string())
        .current_dir("/")
        .env_clear()
        .env("VIBESHINE_STRUCTURED_WARNINGS", "1")
        .env("VIBESHINE_LOG_LEVELS", "1")
        .env("VIBESHINE_TRACE_STAGES", "1");
    Ok((launch, gate))
}

fn release(mut gate: UnixStream, approved: impl FnOnce() -> bool) -> io::Result<()> {
    let mut marker = [0];
    gate.set_read_timeout(Some(Duration::from_secs(1)))?;
    gate.read_exact(&mut marker)?;
    if marker != *b"?" || !approved() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    gate.write_all(b"+")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    // Exercise the exact descriptor handoff with fixed, harmless programs at
    // the test runner's ordinary identity. No root permission record is issued.
    fn fixture(path: &str) -> (Command, UnixStream) {
        let (host, diagnostics) = UnixStream::pair().unwrap();
        let bytes = std::fs::read(path).unwrap();
        let (mut command, gate) = bootstrap(&bytes, rustix::process::getuid(), &host).unwrap();
        command.stderr(OwnedFd::from(diagnostics));
        (command, gate)
    }

    #[test]
    fn native_bootstrap_requires_live_permission_and_starts_with_a_clean_environment() {
        if rustix::process::getuid().is_root() || rustix::process::geteuid().is_root() {
            return;
        }
        let (host, _) = UnixStream::pair().unwrap();
        assert!(bootstrap(b"not an ELF", rustix::process::getuid(), &host).is_err());
        for approved in [false, true] {
            let (mut command, gate) = fixture("/usr/bin/env");
            let worker = command.stdout(Stdio::piped()).spawn().unwrap();
            let allowed = release(gate, || approved);
            assert_eq!(allowed.is_ok(), approved);
            let output = worker.wait_with_output().unwrap();
            assert_eq!(output.status.success(), approved);
            let variables = String::from_utf8(output.stdout).unwrap();
            if approved {
                let mut keys: Vec<_> = variables.lines().collect();
                keys.sort_unstable();
                assert_eq!(
                    keys,
                    [
                        "VIBESHINE_LOG_LEVELS=1",
                        "VIBESHINE_STRUCTURED_WARNINGS=1",
                        "VIBESHINE_TRACE_STAGES=1"
                    ]
                );
            } else {
                assert!(variables.is_empty());
            }
        }
    }

    #[test]
    fn native_bootstrap_ties_the_child_to_the_reaper_and_closes_extra_descriptors() {
        if rustix::process::getuid().is_root() || rustix::process::geteuid().is_root() {
            return;
        }
        let (mut command, gate) = fixture("/usr/bin/tee");
        let (mut read, write) = UnixStream::pair().unwrap();
        read.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        command.stdin(Stdio::piped()).stdout(OwnedFd::from(write));
        let (tx, rx) = mpsc::channel();
        let (retire, hold) = mpsc::channel::<()>();
        let owner = thread::spawn(move || {
            tx.send(command.spawn().unwrap()).unwrap();
            let _ = hold.recv();
        });
        let mut child = rx.recv().unwrap();
        release(gate, || true).unwrap();
        child.stdin.as_mut().unwrap().write_all(b"ok").unwrap();
        let mut result = [0u8; 2];
        read.read_exact(&mut result).unwrap();
        assert_eq!(&result, b"ok");
        let fds = std::fs::read_dir(format!("/proc/{}/fd", child.id())).unwrap();
        assert_eq!(fds.count(), 3);
        drop(retire);
        owner.join().unwrap();
        // Keep stdin open. EOF must not be responsible for the exit.
        let exit = exit_by(&mut child, Instant::now() + Duration::from_secs(2)).unwrap();
        if exit.is_none() {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        assert_eq!(exit.unwrap().signal(), Some(9));
    }
}
