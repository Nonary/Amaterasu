//! Windows worker transport. Only stdio, diagnostics and the optional private
//! broker pipes are passed across the OS boundary. No inherited environment.
use super::*;
use std::{
    io::{self, PipeReader, PipeWriter},
    os::windows::io::{AsRawHandle, OwnedHandle},
};
use vibeshine_sdk::privileges::{EFFECTIVE_GRANTS_ENV, NATIVE_APPROVAL_ENV};

pub(super) fn spawn_piped(
    module: &VerifiedModule,
    account: WorkerAccount,
    resources: Resources<'_>,
) -> Result<WorkerProcess, Error> {
    let (requests, input) = io::pipe()?;
    let (output, replies) = io::pipe()?;
    let mut process = spawn(module, account, resources, requests, replies)?;
    process.stdin = Some(input);
    process.stdout = Some(output);
    Ok(process)
}

pub(crate) fn spawn(
    module: &VerifiedModule,
    _account: WorkerAccount,
    mut resources: Resources<'_>,
    input: PipeReader,
    output: PipeWriter,
) -> Result<WorkerProcess, Error> {
    let activation =
        prepare(module, &mut resources)?.ok_or("Windows workers require a current v2 approval")?;
    if resources.encoder.is_some() || resources.network.is_some() {
        return Err("Windows worker media channels are unavailable".into());
    }
    let trace = Trace::bind(module.owner());
    let starting = trace.action("worker.spawn", Duration::from_secs(1));
    let _scope = starting.enter();
    let (host, diagnostics) = io::pipe()?;
    // Only the verified approval selects native execution. An isolated
    // startup failure never enters this branch or changes the contract.
    let native = activation.is_native();
    let approval_env = if native {
        NATIVE_APPROVAL_ENV
    } else {
        EFFECTIVE_GRANTS_ENV
    };
    let mut env = vec![(approval_env.to_owned(), activation.grants_json().to_owned())];
    let mut enable = |key: &str| env.push((key.into(), "1".into()));
    for k in [
        "VIBESHINE_STRUCTURED_WARNINGS",
        "VIBESHINE_LOG_LEVELS",
        "VIBESHINE_TRACE_STAGES",
    ] {
        enable(k);
    }
    if resources.observer_error_replies {
        enable(vibeshine_sdk::interfaces::capture_observer::ERROR_REPLIES_ENV);
    }
    if resources.stdio_settings {
        enable(worker::INTERFACE_OUTCOMES_ENV);
        if activation.allows_worker("settings") {
            enable(worker::STDIO_SETTINGS_ENV);
        }
    }
    let rpc = resources.services.is_some() || resources.state.is_some();
    if rpc {
        enable(worker::PRIVATE_RPC_ENV);
    }
    if resources.settings.is_some() {
        enable("VIBESHINE_SETTINGS_CHANNEL");
    }
    if resources.stdio_settings {
        env.push((worker::COMPLETION_ENV.to_owned(), "2".to_owned()));
    }
    let mut extra = Vec::<OwnedHandle>::new();
    let private = if rpc || resources.settings.is_some() {
        let (reader, replies) = io::pipe()?;
        let (requests, writer) = io::pipe()?;
        env.push((
            worker::PRIVATE_READ_ENV.into(),
            (reader.as_raw_handle() as usize).to_string(),
        ));
        env.push((
            worker::PRIVATE_WRITE_ENV.into(),
            (writer.as_raw_handle() as usize).to_string(),
        ));
        extra.push(reader.into());
        extra.push(writer.into());
        Some((requests, replies))
    } else {
        None
    };
    let permit = activation.clone();
    let image = module.artifact.clone();
    let logger = crate::diagnostic_logger(module.owner());
    let (mut process, watch) = start(
        module,
        resources.observer_error_replies,
        trace,
        Some(activation.clone()),
        host,
        move || {
            let spawn = if native {
                vibeshine_worker_windows::spawn_native_checked
            } else {
                vibeshine_worker_windows::spawn_checked
            };
            spawn(
                &image,
                &env,
                input.into(),
                output.into(),
                diagnostics.into(),
                &extra,
                || permit.refresh(),
            )
        },
    )
    .inspect_err(|_| {
        let _ = logger.log_warning(
            "Windows worker could not start",
            if native {
                "The host could not confirm the approved native launch"
            } else {
                "The isolated launch did not complete"
            },
            "This worker is unavailable. The host will not change its execution mode.",
        );
    })?;
    if let Some((requests, replies)) = private {
        let thread = thread::Builder::new()
            .name("plugin-capabilities".into())
            .spawn(move || {
                let broker = worker::Broker {
                    ordinary: resources.state.as_deref(),
                    protected: None,
                    services: resources.services.as_deref(),
                    settings: resources.settings.as_deref(),
                };
                if let Err(e) = broker.serve_while(requests, replies, || activation.active())
                    && activation.active()
                    && e.kind() != io::ErrorKind::BrokenPipe
                {
                    let _ = logger.log_warning(
                        "Lost the Windows worker capability channel",
                        "The private pipe exchange failed",
                        "This worker can no longer access its private operations.",
                    );
                }
            })?;
        process
            .owner
            .as_mut()
            .unwrap()
            .channels
            .push(("capabilities", thread));
    }
    let process = supervise(process, watch)?;
    starting.finish(Outcome::Completed);
    Ok(process)
}
