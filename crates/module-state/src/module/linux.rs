use super::*;
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use std::{
    fs::File,
    io::{IoSlice, Seek, Write},
    mem::MaybeUninit,
    os::fd::{AsFd, OwnedFd},
    path::Path,
    process::{Command, Stdio},
};
#[path = "native_linux.rs"]
mod native;

fn sealed_image(bytes: &[u8]) -> Result<File, Error> {
    // Give the launcher the verified image as sealed data. A later rename
    // or edit of the original package cannot change the running code.
    let mut image = File::from(memfd_create(
        "vibeshine-worker",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )?);
    image.write_all(bytes)?;
    image.rewind()?;
    fcntl_add_seals(
        &image,
        SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE | SealFlags::SEAL,
    )?;
    Ok(image)
}

fn send_fd(host: &UnixStream, tag: &[u8; 1], fd: std::os::fd::BorrowedFd<'_>) -> Result<(), Error> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    let fds = [fd];
    if !control.push(SendAncillaryMessage::ScmRights(&fds))
        || sendmsg(
            host,
            &[IoSlice::new(tag)],
            &mut control,
            SendFlags::NOSIGNAL,
        )? != 1
    {
        return Err("could not transfer worker descriptor".into());
    }
    Ok(())
}

pub(crate) fn spawn(
    module: &VerifiedModule,
    account: WorkerAccount,
    mut resources: Resources<'_>,
    input: Stdio,
    output: Stdio,
) -> Result<WorkerProcess, Error> {
    let activation = prepare(module, &mut resources)?;
    if let Some(approval) = activation.as_ref().filter(|a| a.is_native()) {
        return native::spawn(module, approval, resources, input, output).inspect_err(|_| {
            let _ = crate::diagnostic_logger(module.owner()).log_warning(
                "Native plugin launch cancelled",
                "The host could not confirm the Root execution requirements or finish startup",
                "This provider is unavailable. Other approved routes can continue.",
            );
        });
    }
    // A native-only graph can exist without a sandbox account. Never let
    // that placeholder reach the launcher, even on a misrouted call.
    let account = WorkerAccount::select(Some(account))?;
    let image = sealed_image(&module.artifact)?;
    let trace = Trace::bind(module.owner());
    let starting = trace.action("worker.spawn", Duration::from_secs(1));
    let _scope = starting.enter();
    let mut launch = Command::new("/usr/bin/python3");
    launch.args([
        "-I",
        "-S",
        "-c",
        concat!(include_str!("encoder.py"), "\n", include_str!("launch.py")),
    ]);
    launch.args([
        "--account",
        &account.uid.to_string(),
        &account.gid.to_string(),
    ]);
    if let Some(node) = resources.processor {
        launch.arg("--processor").arg(node);
    }
    if let Some(encoder) = resources.encoder {
        launch.arg("--encoder").arg(serde_json::to_string(encoder)?);
    }
    launch.env_clear().current_dir("/").args([
        "--unshare-all",
        "--unshare-user",
        "--unshare-pid",
        "--unshare-net",
        "--disable-userns",
        "--die-with-parent",
        "--new-session",
        "--cap-drop",
        "ALL",
        "--clearenv",
        "--setenv",
        "VIBESHINE_STRUCTURED_WARNINGS",
        "1",
        "--setenv",
        "VIBESHINE_LOG_LEVELS",
        "1",
        "--setenv",
        "VIBESHINE_TRACE_STAGES",
        "1",
        "--perms",
        "0500",
        "--ro-bind-data",
        "3",
        "/worker",
    ]);
    if let Some(approval) = &activation {
        launch.args([
            "--setenv",
            vibeshine_sdk::privileges::EFFECTIVE_GRANTS_ENV,
            approval.grants_json(),
        ]);
    }
    // Make only individual system runtime files available, never a host directory.
    // Statically linked workers need no additional files.
    #[cfg(target_arch = "x86_64")]
    let multiarch = "/lib/x86_64-linux-gnu";
    #[cfg(target_arch = "aarch64")]
    let multiarch = "/lib/aarch64-linux-gnu";
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    let multiarch = "/lib";
    for base in ["/lib", "/lib64", "/usr/lib", multiarch] {
        for name in [
            "ld-linux-x86-64.so.2",
            "ld-linux-aarch64.so.1",
            "libc.so.6",
            "libm.so.6",
            "libdl.so.2",
            "libpthread.so.0",
            "librt.so.1",
            "libgcc_s.so.1",
            "libstdc++.so.6",
        ] {
            let path = Path::new(base).join(name);
            if path.is_file() {
                launch.arg("--ro-bind").arg(&path).arg(&path);
            }
        }
    }
    let (host, diagnostics) = UnixStream::pair()?;
    send_fd(&host, b"I", image.as_fd())?;
    let mut media = None;
    if let Some(network) = resources.network.take() {
        let (broker, endpoint) = UnixStream::pair()?;
        send_fd(&host, b"N", endpoint.as_fd())?;
        launch.args(["--setenv", "VIBESHINE_STREAMING_CHANNEL", "1"]);
        media = Some((broker, network));
    }
    if let Some(endpoint) = resources.encoder_channel {
        send_fd(&host, b"E", endpoint.as_fd())?;
        launch.args(["--setenv", "VIBESHINE_ENCODER_CHANNEL", "1"]);
    }
    // Settings and independent outbound calls share a single serialized channel.
    // Never grant the ordinary store or interface access on the basis of a
    // settings registration alone.
    let private_rpc = resources.services.is_some() || resources.state.is_some();
    let capabilities = if resources.settings.is_some() || private_rpc {
        let (broker, endpoint) = UnixStream::pair()?;
        send_fd(&host, b"S", endpoint.as_fd())?;
        if resources.settings.is_some() {
            launch.args(["--setenv", "VIBESHINE_SETTINGS_CHANNEL", "1"]);
        }
        if private_rpc {
            launch.args(["--setenv", worker::PRIVATE_RPC_ENV, "1"]);
        }
        Some(broker)
    } else {
        None
    };
    if resources.observer_error_replies {
        launch.args([
            "--setenv",
            vibeshine_sdk::interfaces::capture_observer::ERROR_REPLIES_ENV,
            "1",
        ]);
    }
    if resources.stdio_settings {
        if activation
            .as_ref()
            .is_none_or(|a| a.allows_worker("settings"))
        {
            launch.args(["--setenv", worker::STDIO_SETTINGS_ENV, "1"]);
        }
        launch.args([
            "--setenv",
            worker::COMPLETION_ENV,
            "2",
            "--setenv",
            worker::INTERFACE_OUTCOMES_ENV,
            "1",
        ]);
    }
    host.shutdown(Shutdown::Write)?;
    launch
        .args(["--remount-ro", "/", "--chdir", "/", "--", "/worker"])
        .stdin(input)
        .stdout(output)
        .stderr(OwnedFd::from(diagnostics));
    let (mut process, watch) = start(
        module,
        resources.observer_error_replies,
        trace,
        activation.clone(),
        host,
        move || launch.spawn(),
    )?;
    let owner = process.owner.as_mut().unwrap();
    if let Some((broker, network)) = media {
        let (network, revoke) = media::WorkerNetwork::new(network, activation.clone());
        owner.media_revocation = Some(revoke);
        let log = owner.logger.clone();
        let stop = broker.try_clone()?;
        let thread = thread::Builder::new()
            .name("plugin-network".into())
            .spawn(move || {
                if let Err(error) = vibeshine_sdk::network::streaming::serve(broker, &network)
                    && !network.is_retired()
                {
                    let _ = log.log_warning(
                        "Lost the worker streaming channel",
                        &format!("The packet exchange failed ({})", error.kind()),
                        "This worker cannot send more stream data through this channel.",
                    );
                }
            })?;
        owner.channels.push(("media", stop, thread));
    }
    serve_capabilities(owner, capabilities, resources, activation.as_ref())?;
    let process = supervise(process, watch)?;
    starting.finish(Outcome::Completed);
    Ok(process)
}

fn serve_capabilities(
    owner: &mut Owner,
    capabilities: Option<UnixStream>,
    resources: Resources<'_>,
    activation: Option<&Activation>,
) -> Result<(), Error> {
    if let Some(broker) = capabilities {
        let logger = owner.logger.clone();
        let stop = broker.try_clone()?;
        let requests = broker.try_clone()?;
        let permit = activation.cloned();
        let thread = thread::Builder::new()
            .name("plugin-capabilities".into())
            .spawn(move || {
                let host = worker::Broker {
                    ordinary: resources.state.as_deref(),
                    protected: None,
                    services: resources.services.as_deref(),
                    settings: resources.settings.as_deref(),
                };
                let active = || permit.as_ref().is_none_or(Activation::active);
                if let Err(error) = host.serve_while(requests, broker, active) {
                    let _ = logger.log_warning(
                        "Lost the worker capability channel",
                        &format!("The private exchange failed ({})", error.kind()),
                        "Settings and any state or service calls on this channel are unavailable for the rest of this worker's run.",
                    );
                }
            })?;
        owner.channels.push(("capabilities", stop, thread));
    }
    Ok(())
}
