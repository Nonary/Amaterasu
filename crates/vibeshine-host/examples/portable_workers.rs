//! Linux example for the SDK 0.7 signed controller worker. The adapter
//! receives a session, never the host's service registry or OS handles.
//! See docs/portable-workers.md for the fixed, private test deployment.
#![cfg(target_os = "linux")]

use std::{num::NonZeroUsize, os::unix::fs::MetadataExt, path::Path, sync::Arc};
use streaming_host_core::{PluginSettings, SessionPlugins};
use streaming_host_module_state::{
    Database, interfaces::SessionMonitor, permissions::Status as Approval, session_config,
};
use streaming_host_sdk::{
    lifecycle::{CleanupResult, ProviderContext},
    logging::Logger,
    outcome::Decision,
    privileges::Level,
    session::{Phase, SessionEvent, SessionHooks, StreamInfo, StreamPlan},
    stream::ProviderResult,
};
use streaming_host_services::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog};
use streaming_portable_session::{
    bindings::{Error, Status},
    export::Hooks,
    export_plugin,
};

struct Controller {
    monitor: SessionMonitor,
    worker: SessionPlugins,
}

impl SessionHooks for Controller {
    fn prepare(
        &mut self,
        stream: &StreamInfo,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<StreamPlan> {
        // The stock provider checks session.current during prepare, before
        // the later Preparing notification. Only the host writes this view.
        self.monitor.record(SessionEvent {
            stream: *stream,
            phase: Phase::Preparing,
        });
        self.worker.prepare(stream, context, decision)
    }

    fn event(
        &mut self,
        event: &SessionEvent,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<()> {
        if event.phase != Phase::Preparing {
            self.monitor.record(*event);
        }
        self.worker.event(event, context, decision)
    }

    fn cleanup(&mut self) -> CleanupResult {
        self.worker.cleanup()
    }
}

fn open(_: &ProviderContext) -> Result<Controller, Error> {
    let unavailable = |cause| {
        Error::new(
            Status::Unavailable,
            cause,
            "The host continues without this signed controller profile",
        )
    };
    // No runtime environment or incoming request can switch the graph.
    let dir = Path::new(option_env!("VIBESHINE_PORTABLE_WORKER_DIR").unwrap_or(""));
    let uid = rustix::process::geteuid();
    if uid.is_root()
        || !dir.is_absolute()
        || dir.canonicalize().as_deref().ok() != Some(dir)
        || !dir
            .metadata()
            .is_ok_and(|m| m.is_dir() && m.uid() == uid.as_raw() && m.mode() & 0o077 == 0)
    {
        return Err(unavailable(
            "Expected a private non-root deployment directory",
        ));
    }
    let config = dir.join("session.json");
    let records = dir.join("records.db");
    for name in [
        "records.db",
        "session.json",
        "plugin.pem",
        "plugin.sig",
        "worker",
    ] {
        if !dir
            .join(name)
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.uid() == uid.as_raw() && m.mode() & 0o022 == 0)
        {
            return Err(unavailable(
                "Expected private, operator-owned deployment files",
            ));
        }
    }
    let graph = include_bytes!("../../../sdk/host/examples/session_hooks.json");
    if !config
        .metadata()
        .is_ok_and(|m| m.len() == graph.len() as u64)
        || std::fs::read(&config).as_deref().ok() != Some(graph)
    {
        return Err(unavailable("Expected the SDK controller example graph"));
    }
    let database = Database::open(&records)
        .map_err(|_| unavailable("The private worker database could not be opened"))?;
    let reviews = session_config::review(&database, &config)
        .map_err(|_| unavailable("The broker could not verify the controller deployment"))?;
    let [review] = reviews.as_slice() else {
        return Err(unavailable("Expected one reviewed controller worker"));
    };
    if review.request.level != Level::User {
        return Err(unavailable("This example accepts only User workers"));
    }
    match review.status {
        Approval::Approved => {}
        Approval::Pending => return Err(unavailable("Controller approval is pending")),
        Approval::Denied => return Err(unavailable("Controller approval was denied")),
        Approval::Revoked => return Err(unavailable("Controller approval was revoked")),
        Approval::Unsupported => return Err(unavailable("The controller request is unsupported")),
    }
    let network = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(8).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let mut interfaces = session_config::load(&config, PluginSettings::new(database), network)
        .map_err(|_| unavailable("The broker could not load the session graph"))?;
    if interfaces.provider_owner("example.controller", 1) != Some(review.owner.as_str()) {
        return Err(unavailable("The approved controller is not registered"));
    }
    let monitor = SessionMonitor::default();
    interfaces
        .register_session_monitor(monitor.clone())
        .map_err(|_| unavailable("The broker could not register the session snapshot"))?;
    let worker = SessionPlugins::new(interfaces)
        .map_err(|_| unavailable("The controller graph has no usable session hooks"))?;
    Ok(Controller { monitor, worker })
}

export_plugin!(|| Hooks::start(Logger::stderr("portable.controller"), open));
