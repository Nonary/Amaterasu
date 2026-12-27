//! Amaterasu supplies trusted deployment policy and scoped broker adapters.
//! The SDK owns OS isolation, channel handoff, supervision and retirement.
use crate::{
    Database, Error, PluginSettings, VerifiedModule,
    interfaces::{CaptureDiagnostics, EncoderDevice, WorkerAccount, worker_outcome_logger},
    permissions::{Activation, check_launch},
};
#[cfg(target_os = "linux")]
use std::os::unix::net::UnixStream;
#[path = "media.rs"]
mod media;
use std::{sync::Arc, time::Duration};
use vibeshine_sdk::{
    interfaces::Services,
    lifecycle::ResourceReuse,
    outcome::{Violation, report_violation},
    state::{ProtectedStateStore, worker},
    trace::Outcome,
};
use vibeshine_sdk_sandbox::{self as sandbox, Sandbox, Supervision};

pub(crate) type WorkerProcess = sandbox::WorkerProcess<Activation>;

#[derive(Default)]
pub(crate) struct Resources<'a> {
    pub activation: Option<Activation>,
    #[cfg(target_os = "linux")]
    pub network: Option<vibeshine::PluginNetwork>,
    pub peers: Option<(vibeshine::NetworkHost, &'a [sandbox::peers::PeerGrant])>,
    pub encoder: Option<&'a EncoderDevice>,
    pub gpu: Option<&'a std::path::Path>,
    /// Dedicated frame processor grant. Never inferred from the encoder grant.
    #[cfg(target_os = "linux")]
    pub processor: Option<&'a std::path::Path>,
    /// Separate from the GPU grant. Only an approved encoder session receives it.
    #[cfg(target_os = "linux")]
    pub encoder_channel: Option<&'a UnixStream>,
    pub settings: Option<Arc<crate::settings::WorkerSettings>>,
    pub services: Option<Arc<crate::interfaces::Dependencies>>,
    pub state: Option<std::sync::Arc<dyn vibeshine_sdk::state::StateStore>>,
    pub observer_error_replies: bool,
    pub stdio_settings: bool,
}

fn configured<'a>(
    module: &'a VerifiedModule,
    account: WorkerAccount,
    resources: Resources<'a>,
) -> Result<Sandbox<'a, Activation>, Error> {
    check_launch(module, resources.activation.as_ref())?;
    let mut launch = match &resources.activation {
        Some(approval) => Sandbox::supervised(module.owner(), &module.artifact, approval.clone()),
        #[cfg(target_os = "linux")]
        None => Sandbox::legacy(module.owner(), &module.artifact),
        #[cfg(windows)]
        None => return Err("Windows workers require a current v2 approval".into()),
    };
    launch.logger = if resources.observer_error_replies {
        CaptureDiagnostics::stderr().logger(module.owner())
    } else {
        crate::diagnostic_logger(module.owner())
    };
    let key = format!("worker:{}", module.owner());
    launch.reuse = match module.reuse {
        super::manifest::WorkerReuse::Independent => ResourceReuse::Shared(key),
        super::manifest::WorkerReuse::AfterProcessExit => ResourceReuse::AfterRelease(key),
    };
    if !module.files.operations().is_empty() {
        let mut files = module.files.clone();
        if let Some(services) = resources.services.clone() {
            files = files.with_authorizer(move |op| services.permits_file(op));
        } else if !resources.stdio_settings {
            // A serving channel must never fall back to a one-shot origin.
            if resources.activation.as_ref().is_some_and(|a| a.has_files()) {
                return Err("missing caller tracking for a file-enabled handler".into());
            }
        }
        launch.resources.files = Some(files);
    }
    if let Some((host, peers)) = resources.peers {
        let activation = resources
            .activation
            .clone()
            .ok_or("missing named peer approval")?;
        let services = resources.services.clone();
        // Only consumers and dedicated Linux encoders are their own ingress.
        let origin = resources.stdio_settings;
        #[cfg(target_os = "linux")]
        let origin = origin || resources.encoder_channel.is_some();
        if services.is_none() && !origin && activation.has_peers() {
            return Err("missing caller tracking for a network-enabled handler".into());
        }
        let owner = module.owner().to_owned();
        launch.resources.named_network = Some(sandbox::peers::NamedNetwork {
            peers: peers.to_vec(),
            provision: Box::new(move |selected| {
                media::WorkerNetwork::named(&host, &owner, activation, selected, services)
            }),
        });
    }
    #[cfg(target_os = "linux")]
    {
        launch.account = Some(account);
        launch.resources.network = resources.network.map(|network| {
            let (network, revoke) = media::WorkerNetwork::new(network, resources.activation);
            sandbox::NetworkChannel {
                handler: Box::new(network),
                retire: Box::new(move || revoke.revoke()),
            }
        });
        launch.resources.processor = resources.processor;
        launch.resources.encoder_channel = resources.encoder_channel;
    }
    #[cfg(windows)]
    let _ = account;
    launch.resources.encoder = resources.encoder;
    launch.resources.gpu = resources.gpu;
    launch.resources.settings = resources
        .settings
        .map(|s| s as Arc<dyn worker::SettingsRegistration>);
    launch.resources.state = resources.state;
    launch.resources.scoped_calls = resources.services.is_some();
    launch.resources.services = resources.services.map(|s| s as Arc<dyn Services>);
    launch.resources.observer_error_replies = resources.observer_error_replies;
    launch.resources.stdio_settings = resources.stdio_settings;
    Ok(launch)
}

pub(crate) fn spawn(
    module: &VerifiedModule,
    account: WorkerAccount,
    resources: Resources<'_>,
    input: sandbox::Input,
    output: sandbox::Output,
) -> Result<WorkerProcess, Error> {
    let launch = configured(module, account, resources)?;
    if module.native_registration() {
        return launch.spawn_native(input, output).inspect_err(|_| {
            let _ = crate::diagnostic_logger(module.owner()).log_warning(
                "Native plugin launch cancelled",
                "The host could not confirm the privileged launch requirements",
                "This provider is unavailable. Other approved routes can continue.",
            );
        });
    }
    launch.spawn(input, output)
}

pub(crate) fn run(
    module: &VerifiedModule,
    db: &Database,
    protected: Option<&dyn ProtectedStateStore>,
    services: Option<&dyn Services>,
    account: WorkerAccount,
    mut resources: Resources<'_>,
    activation: Option<Activation>,
) -> Result<(), Error> {
    // Stdio and the optional private channel belong to the same worker instance.
    check_launch(module, activation.as_ref())?;
    let allowed = |name| activation.as_ref().is_none_or(|a| a.allows_worker(name));
    let settings = if allowed("settings") {
        Some(match &resources.settings {
            Some(registration) => registration.clone(),
            None => Arc::new(PluginSettings::for_worker(db, module)?),
        })
    } else {
        None
    };
    let store = allowed("state").then(|| db.worker_store(module));
    let host = worker::Broker {
        ordinary: store
            .as_ref()
            .map(|s| s as &dyn vibeshine_sdk::state::StateStore),
        protected: protected.filter(|_| allowed("protected")),
        services,
        settings: settings
            .as_deref()
            .map(|s| s as &dyn worker::SettingsRegistration),
    };
    resources.stdio_settings = true;
    resources.activation = activation.clone();
    let mut process = configured(module, account, resources)?.spawn_piped()?;
    let running = process.trace.action("worker.run", Duration::from_secs(1));
    let _scope = running.enter();
    let operation_logger =
        || worker_outcome_logger(module.owner(), &crate::diagnostic_logger(module.owner()));
    let (requests, replies) = process.take_pipes().ok_or("worker stdio unavailable")?;
    let reported = host
        .serve_run_checked(
            requests,
            replies,
            || {
                activation.as_ref().is_none_or(|a| {
                    a.confirm();
                    a.active()
                })
            },
            |access| activation.as_ref().is_none_or(|a| a.permits(access)),
        )
        .inspect_err(|error| {
            let logger = operation_logger();
            if let Some(violation) = error.get_ref().and_then(|e| e.downcast_ref::<Violation>()) {
                report_violation(
                    &logger,
                    "worker.run",
                    violation.0,
                    "The host cannot confirm the worker operation.",
                );
            } else {
                let _ = logger.log_warning(
                    "Lost the worker operation channel",
                    &format!("The state exchange failed ({})", error.kind()),
                    "The host cannot confirm the worker operation.",
                );
            }
        })?;
    let Some(completion) = reported else {
        process.retire(false);
        report_violation(
            &operation_logger(),
            "worker.run",
            "The worker exited without a completion record",
            "The host cannot confirm the worker operation.",
        );
        return Err("The isolated worker did not confirm its operation result".into());
    };
    let checked = completion.decision.check_result(completion.result);
    running.finish(if completion.result && checked.is_ok() {
        Outcome::Completed
    } else {
        Outcome::Failed
    });
    process.retire(completion.result && checked.is_ok());
    if let Err(reason) = checked {
        report_violation(
            &operation_logger(),
            "worker.run",
            reason,
            if completion.result {
                "The host cannot confirm the worker operation."
            } else {
                "The host keeps the worker's reported failure."
            },
        );
    }
    if completion.result {
        checked.map_err(|reason| Violation(reason).into())
    } else {
        Err(super::WorkerOperationFailure {
            explanation: checked
                .ok()
                .and_then(|()| completion.decision.explanation().cloned()),
        }
        .into())
    }
}

#[cfg(test)]
#[path = "../../tests/fixtures/https_host.rs"]
mod https_test;
