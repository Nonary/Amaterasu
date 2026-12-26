use std::io::{self, BufRead};
use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use vibeshine::{MemoryAuditRecorder, NetworkHost, PluginNetworkGrants, StderrEmergencyLog};
use vibeshine_core::{AdminRuntime, AdminService, Error, Pairing, PairingService};
use vibeshine_sdk::{
    logging::{FailureAction, Logger, Warning},
    network::NetworkError,
};
use zeroize::Zeroizing;

/// The distribution chooses installed SDK modules and resource grants.
/// The core library does not depend on either implementation.
fn configure_clients(pairing: Pairing, _host: &NetworkHost) -> Result<Pairing, Error> {
    let multiuser = std::env::var_os("VIBESHINE_MULTIUSER");
    let pairing = match multiuser.as_deref() {
        None => pairing,
        Some(value) if value == "0" => pairing,
        #[cfg(all(windows, feature = "multiuser"))]
        Some(value) => {
            use vibeshine_multiuser as plugin;
            use vibeshine_sdk::session::desktop::Provider;
            let (controller, feature) = plugin::configure(value, || {
                let bind = SocketAddr::from(([127, 0, 0, 1], 0));
                let mut grants = PluginNetworkGrants::default();
                grants.allow_tcp_listen(bind, [bind.ip()]);
                let network = _host.plugin_network(plugin::MODULE_ID, grants);
                move |purpose: &vibeshine_sdk::network::Purpose| {
                    network.listen_persistent_tcp(bind, purpose)
                }
            })?;
            let settings =
                pairing.register_plugin_settings(plugin::MODULE_ID, plugin::settings()?)?;
            let mut pairing = pairing.with_client_feature(feature)?;
            let launch = plugin::handoff();
            if matches!(controller, plugin::Controller::Managed) {
                let vault = vibeshine_module_state::protected::builtin_store(plugin::MODULE_ID)?;
                if (feature.capability)() == Some("console") {
                    if plugin::controller::enabled() {
                        let owner = vault.clone();
                        pairing = pairing
                            .with_device_status(
                                plugin::managed_status(),
                                plugin::worker_status(vault.clone()),
                            )?
                            .with_desktop_broker(feature, "isolated", move |id, w, h| {
                                let mut controller =
                                    plugin::controller::Controller::start(&owner, id, w, h)?;
                                Ok(Box::new(move |data, timeout| {
                                    controller.exchange(data, timeout)
                                }))
                            })?;
                    }
                    pairing = pairing.with_device_status(
                        plugin::local_status(),
                        plugin::paired_status(vault.clone()),
                    )?;
                }
                pairing.register_windows_providers(
                    plugin::MODULE_ID,
                    [Provider::Managed {
                        launch,
                        desktops: plugin::desktops(vault, settings),
                    }],
                )?;
            } else {
                if let Some(prepare) = controller.preparation() {
                    pairing = pairing.with_stream_hooks(prepare);
                }
                if controller.session_audio() {
                    pairing = pairing.with_windows_session_audio();
                }
                let game_environment = controller.game_environment();
                pairing.register_windows_providers(
                    plugin::MODULE_ID,
                    [
                        Provider::DesktopLaunch(launch),
                        Provider::JobLimiter(plugin::limiter(settings)),
                        Provider::Gamepads {
                            hooks: Arc::new(controller),
                            game_environment,
                        },
                    ],
                )?;
            }
            let logger = vibeshine_module_state::diagnostic_logger("vibeshine-host");
            for (resource, owner) in pairing.windows_provider_owners() {
                let _ = logger.info(format!(
                    "Linked desktop provider: {} = {owner}",
                    resource.name()
                ));
            }
            pairing
        }
        #[cfg(not(all(windows, feature = "multiuser")))]
        Some(_) => {
            return Err("multiuser requires a Windows host with the multiuser plugin".into());
        }
    };
    let menu = std::env::var_os("VIBESHINE_SESSION_MENU");
    let protocol = std::env::var_os("VIBESHINE_CLIENT_PROTOCOL");
    let dialects = std::env::var_os("VIBESHINE_CLIENT_DIALECTS");
    let extensions = std::env::var_os("VIBESHINE_CLIENT_EXTENSIONS");
    let hooks = std::env::var_os("VIBESHINE_SESSION_HOOKS");
    let desktop = std::env::var_os("VIBESHINE_DESKTOP_TEXT_GRANTS");
    let pairing = match std::env::var_os("VIBESHINE_ENCODER_PROVIDER") {
        #[cfg(target_os = "linux")]
        Some(path) => pairing.with_signed_encoder(Path::new(&path), _host),
        #[cfg(not(target_os = "linux"))]
        Some(_) => {
            let _ = vibeshine_module_state::diagnostic_logger("vibeshine-host").log_warning(
                "Signed playback encoder is unavailable",
                "The isolated video channel requires Linux",
                "The host keeps its built-in encoder routes.",
            );
            pairing
        }
        None => pairing,
    };

    #[cfg(not(target_os = "linux"))]
    if dialects.is_some() || extensions.is_some() {
        return Err("Signed client dialects and extensions require Linux".into());
    }
    #[cfg(not(any(target_os = "linux", all(windows, target_arch = "x86_64"))))]
    if hooks.is_some() {
        return Err("Signed session hooks require Linux or Windows x64".into());
    }
    #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
    let pairing = match hooks {
        Some(path) => pairing.with_session_workers(Path::new(&path), _host.clone()),
        None => pairing,
    };
    #[cfg(feature = "session-menu")]
    let pairing = pairing
        .protect_legacy_session_records(&vibeshine_remote_sessions::legacy_session_uuids())?;
    let pairing = match menu.as_deref() {
        Some(name) if name == "none" => pairing,
        #[cfg(target_os = "linux")]
        Some(path) => pairing.with_session_menu_workers(Path::new(path), _host.clone())?,
        #[cfg(not(target_os = "linux"))]
        Some(_) => {
            return Err("Session menu workers require the Linux signed worker launcher".into());
        }
        #[cfg(feature = "session-menu")]
        None => pairing.with_session_menu(
            vibeshine_remote_sessions::MODULE_ID,
            vibeshine_remote_sessions::RemoteSessions,
        )?,
        #[cfg(not(feature = "session-menu"))]
        None => pairing,
    };
    let pairing = match protocol.as_deref() {
        Some(name) if name == "none" => pairing,
        #[cfg(target_os = "linux")]
        Some(path) => pairing.with_client_workers(Path::new(path), _host.clone())?,
        #[cfg(not(target_os = "linux"))]
        Some(_) => return Err("Client workers require the Linux signed worker launcher".into()),
        #[cfg(feature = "bundled")]
        None => {
            pairing.with_client_protocol(vibeshine_apollo::MODULE_ID, vibeshine_apollo::Apollo)?
        }
        #[cfg(not(feature = "bundled"))]
        None => pairing,
    };
    #[cfg(target_os = "linux")]
    let pairing = if let Some(paths) = dialects {
        std::env::split_paths(&paths).try_fold(pairing, |p, path| {
            p.with_client_dialect_workers(&path, _host.clone())
        })?
    } else {
        pairing
    };
    #[cfg(target_os = "linux")]
    let pairing = if let Some(paths) = extensions {
        std::env::split_paths(&paths).try_fold(pairing, |p, path| {
            p.with_client_extension_workers(&path, _host.clone())
        })?
    } else {
        pairing
    };

    let grants = desktop_grants(
        desktop.as_deref(),
        protocol.is_none() && multiuser.as_deref().is_none_or(|v| v == "0"),
    )?;
    if !grants.is_empty() {
        #[cfg(feature = "desktop-text")]
        {
            use vibeshine_desktop_clipboard::{Desktop, TextService};
            return pairing.with_client_service(TextService(Desktop), grants);
        }
        #[cfg(not(feature = "desktop-text"))]
        return Err("This distribution does not include the requested desktop text service".into());
    }
    Ok(pairing)
}

fn desktop_grants(
    configured: Option<&std::ffi::OsStr>,
    _use_default: bool,
) -> Result<Vec<vibeshine_sdk::client::ServiceGrant>, Error> {
    if let Some(value) = configured {
        let text = value.to_str().ok_or("Invalid desktop service grants")?;
        return Ok(serde_json::from_str(text)?);
    }
    #[cfg(all(feature = "bundled", feature = "desktop-text"))]
    if _use_default {
        use vibeshine_desktop_clipboard::{READ, WRITE};
        return Ok(vec![vibeshine_sdk::client::ServiceGrant::new(
            vibeshine_apollo::MODULE_ID,
            &[READ, WRITE],
        )]);
    }
    Ok(Vec::new())
}

fn main() -> Result<(), Error> {
    // Confine an inherited capability before any other thread can copy it.
    let elevated = vibeshine_priority::adopt()?;
    let args: Vec<_> = std::env::args().skip(1).collect();
    #[cfg(all(windows, target_arch = "x86_64"))]
    if let [command, w, h] = args.as_slice()
        && command == "remote-seat-check"
    {
        return vibeshine_core::capture::check_remote_seat(w.parse()?, h.parse()?);
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    if let [command, w, h, hz] = args.as_slice()
        && command == "remote-hdr-check"
    {
        return vibeshine_core::capture::check_remote_hdr(w.parse()?, h.parse()?, hz.parse()?);
    }
    #[cfg(all(windows, target_arch = "x86_64", feature = "multiuser"))]
    if let [cmd, name, seat, user, parent] = args.as_slice()
        && cmd == "managed-worker"
    {
        use vibeshine_multiuser as plugin;
        use vibeshine_sdk::session::desktop::Provider;
        let pipe = plugin::controller::worker_pipe(name, seat.parse()?, user, parent.parse()?)?;
        let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(1024).unwrap()));
        let host = NetworkHost::new(audit, Arc::new(StderrEmergencyLog));
        return vibeshine_core::run_desktop_worker(pipe, host, |pairing| {
            #[cfg(feature = "bundled")]
            let pairing = pairing
                .with_client_protocol(vibeshine_apollo::MODULE_ID, vibeshine_apollo::Apollo)?;
            let pads = plugin::session_pads();
            let mut pairing = pairing
                .with_stream_hooks(pads.preparation())
                .with_client_feature(plugin::suggestion(plugin::seat_capability))?;
            let settings =
                pairing.register_plugin_settings(plugin::MODULE_ID, plugin::settings()?)?;
            pairing.register_windows_providers(
                plugin::MODULE_ID,
                [
                    Provider::DesktopLaunch(plugin::handoff()),
                    Provider::JobLimiter(plugin::limiter(settings)),
                    Provider::Gamepads {
                        hooks: Arc::new(pads),
                        game_environment: &[],
                    },
                ],
            )?;
            Ok(pairing)
        });
    }
    #[cfg(all(windows, target_arch = "x86_64", feature = "multiuser"))]
    if let Some(check) = vibeshine_multiuser::diagnostics(&args) {
        use vibeshine_core::drivers::{self, Probe};
        static QUICK: Probe<&'static str> = Probe::new();
        static SLOW: Probe<&'static str, 2000> = Probe::new();
        let mut report = serde_json::json!({"audio": drivers::desktop_audio_readiness()});
        for (key, task, timeout, slow) in check? {
            report[key] = if slow {
                SLOW.get(key, task)
            } else {
                QUICK.get(key, task)
            }
            .unwrap_or(timeout)
            .into();
        }
        report["drivers"] = serde_json::to_value(drivers::inventory())?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    if matches!(args.as_slice(), [command, action] if command == "drivers" && action == "check") {
        let drivers = vibeshine_core::drivers::inventory();
        let ready = drivers
            .iter()
            .all(|d| d.requirement != "required" || d.state == "ready");
        println!("{}", serde_json::to_string_pretty(&drivers)?);
        return if ready {
            Ok(())
        } else {
            Err("required driver setup is incomplete".into())
        };
    }
    if let [command, database, options @ ..] = args.as_slice()
        && command == "encode-check"
    {
        return encode_check(Path::new(database), options);
    }
    #[cfg(target_os = "linux")]
    if let [command, database, options @ ..] = args.as_slice()
        && command == "capture-check"
    {
        let observers = match options {
            [] => None,
            [flag, config] if flag == "--hooks" => Some(Path::new(config)),
            _ => {
                return Err("usage: vibeshine-core capture-check DATABASE [--hooks CONFIG]".into());
            }
        };
        let logs = init_logs(Path::new(database))?;
        let db = vibeshine_module_state::Database::open(Path::new(database))?;
        vibeshine_module_state::apply_saved_log_level(&db, &logs);
        let settings = vibeshine_module_state::PluginSettings::new(db);
        let module = vibeshine_core::capture::VirtualScreenModule::register(&settings)?;
        let frame = module.check(observers);
        vibeshine_module_state::interfaces::CaptureDiagnostics::stderr().flush();
        let _ = logs.flush();
        let frame = frame?;
        println!("{}", serde_json::to_string_pretty(&frame)?);
        return Ok(());
    }
    if let [command, database, peers @ ..] = args.as_slice()
        && command == "serve"
    {
        if cfg!(target_os = "linux") {
            eprintln!(
                "Streaming {}",
                if elevated {
                    "can request high CPU priority"
                } else {
                    "uses normal CPU priority because CAP_SYS_NICE is unavailable"
                }
            );
        }
        return serve(Path::new(database), peers);
    }
    let [database, http, https, peers @ ..] = args.as_slice() else {
        return Err(
            "usage: vibeshine-core serve DATABASE [--trust-root-plugin PIN]... [--init-port PORT] [--lan | PEER_IP ...] or vibeshine-core DATABASE HTTP_BIND HTTPS_BIND PEER_IP [PEER_IP ...]".into(),
        );
    };
    if peers.is_empty() {
        return Err("supply at least one Moonlight device IP".into());
    }
    let logs = init_logs(Path::new(database))?;
    let peers = peers
        .iter()
        .map(|p| p.parse::<IpAddr>())
        .collect::<Result<Vec<_>, _>>()?;
    let http: SocketAddr = http.parse()?;
    let https: SocketAddr = https.parse()?;
    let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(1024).unwrap()));
    let host = NetworkHost::new(audit, Arc::new(StderrEmergencyLog));
    let mut grants = PluginNetworkGrants::default();
    for bind in [http, https] {
        grants.allow_tcp_listen(bind, peers.iter().copied());
    }
    let network = host.plugin_network("vibeshine-core", grants);
    let pairing = Pairing::open(Path::new(database), |request| {
        eprintln!(
            "Pairing request {} from {}. Enter its ticket and the four digits shown by Moonlight.",
            request.ticket, request.peer
        );
    })?;
    let pairing = Arc::new(configure_clients(pairing, &host)?);
    pairing.apply_log_settings(&logs)?;
    let server = PairingService::bind(pairing.clone(), host, &network, http, https)?.start()?;
    eprintln!(
        "Moonlight HTTP {} and HTTPS {}",
        server.http_addr(),
        server.https_addr()
    );
    let mut input = io::stdin().lock();
    loop {
        let mut line = Zeroizing::new(String::new());
        if input.read_line(&mut line)? == 0 {
            break;
        }
        let mut words = line.split_whitespace();
        let ticket = words.next().and_then(|w| w.parse().ok());
        let pin = words.next();
        if let (Some(ticket), Some(pin), None) = (ticket, pin, words.next())
            && pairing.submit_pin(ticket, pin)
        {
            eprintln!("PIN submitted for request {ticket}.");
        } else {
            eprintln!("Use an outstanding ticket followed by the four-digit PIN.");
        }
    }
    let _ = logs.flush();
    Ok(())
}

fn init_logs(database: &Path) -> Result<Arc<vibeshine_core::logging::LogStore>, Error> {
    let logs = Arc::new(vibeshine_core::logging::LogStore::new(
        vibeshine_module_state::log_directory(database),
    )?);
    let sink = logs.clone();
    vibeshine_module_state::set_diagnostic_factory(move |owner| sink.logger(owner))
        .map_err(io::Error::other)?;
    Ok(logs)
}

fn encode_check(database: &Path, mut options: &[String]) -> Result<(), Error> {
    use std::{fs::OpenOptions, io::Write};
    use vibeshine::encoder::EncoderRegistry;
    use vibeshine_core::encoder::{EncoderModule, register_builtin};
    use vibeshine_sdk::encoder::Codec;

    const USAGE: &str = "usage: vibeshine-core encode-check DATABASE [--synthetic | --hooks CONFIG] [--provider CONFIG] [--codec h264|hevc|av1|pyrowave] [--output FILE]";
    let mut synthetic = false;
    let mut hooks = None;
    let mut output = None;
    let mut provider = None;
    let mut codec = None;
    while let [flag, rest @ ..] = options {
        options = match (flag.as_str(), rest) {
            ("--synthetic", next) if !synthetic => {
                synthetic = true;
                next
            }
            ("--hooks", [path, next @ ..]) if hooks.is_none() => {
                hooks = Some(Path::new(path));
                next
            }
            ("--output", [path, next @ ..]) if output.is_none() => {
                output = Some(Path::new(path));
                next
            }
            ("--provider", [path, next @ ..]) if provider.is_none() => {
                provider = Some(Path::new(path));
                next
            }
            ("--codec", [name, next @ ..]) if codec.is_none() => {
                codec = Some(match name.as_str() {
                    "h264" => Codec::H264,
                    "hevc" => Codec::Hevc,
                    "av1" => Codec::Av1,
                    "pyrowave" => Codec::PyroWave,
                    _ => return Err(USAGE.into()),
                });
                next
            }
            _ => return Err(USAGE.into()),
        };
    }
    if synthetic && hooks.is_some() {
        return Err(USAGE.into());
    }
    if provider.is_some() && !cfg!(target_os = "linux") {
        return Err("--provider requires the Linux signed-worker launcher".into());
    }
    if hooks.is_some() && !cfg!(target_os = "linux") {
        return Err("--hooks requires the Linux signed capture observer launcher".into());
    }
    if !synthetic
        && !cfg!(any(
            target_os = "linux",
            all(windows, target_arch = "x86_64")
        ))
    {
        return Err("use --synthetic when desktop capture is unavailable on this platform".into());
    }
    let logs = init_logs(database)?;
    let db = vibeshine_module_state::Database::open(database)?;
    vibeshine_module_state::apply_saved_log_level(&db, &logs);
    let module = EncoderModule::open(&db)?;
    let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(64).unwrap()));
    let authority = NetworkHost::new(audit, Arc::new(StderrEmergencyLog));
    let mut registry = EncoderRegistry::default();
    #[cfg(target_os = "linux")]
    if let Some(provider) = provider {
        let _ = vibeshine_core::encoder::register_signed(
            &mut registry,
            vibeshine_module_state::PluginSettings::new(db.clone()),
            &authority,
            provider,
        );
    }
    register_builtin(&mut registry);
    let codec = codec.unwrap_or(Codec::H264);
    let result = if synthetic {
        module.check_synthetic(&registry, &authority, codec)
    } else {
        #[cfg(target_os = "linux")]
        {
            let settings = vibeshine_module_state::PluginSettings::new(db);
            let screen = vibeshine_core::capture::VirtualScreenModule::register(&settings)?;
            let result = module.check_virtual_screen(&screen, hooks, &registry, &authority, codec);
            vibeshine_module_state::interfaces::CaptureDiagnostics::stderr().flush();
            result
        }
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            module.check_windows_desktop(&registry, &authority, codec)
        }
        #[cfg(not(any(target_os = "linux", all(windows, target_arch = "x86_64"))))]
        unreachable!()
    };
    let _ = logs.flush();
    let result = result?;
    if let Some(path) = output {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(path)?;
        for unit in &result.units {
            file.write_all(&unit.bytes)?;
        }
        file.flush()?;
    }
    let metadata = serde_json::json!({
        "backend": result.backend,
        "captureBackend": result.capture_backend,
        "codec": result.codec,
        "width": result.width,
        "height": result.height,
        "accessUnits": result.units.iter().map(|unit| serde_json::json!({
            "bytes": unit.bytes.len(),
            "keyframe": unit.keyframe,
            "sequence": unit.sequence,
            "timestampNs": unit.timestamp_ns,
            "pyrowave": unit.pyrowave.map(|metadata| serde_json::json!({
                "criticalBytes": metadata.critical_bytes,
                "detailFecPercentage": metadata.detail_fec_percentage,
                "frameWireBudget": metadata.frame_wire_budget,
            })),
        })).collect::<Vec<_>>(),
    });
    println!("{}", serde_json::to_string_pretty(&metadata)?);
    Ok(())
}

/// The original executable remains the service entry point. A repository
/// cannot request activation, change the arguments, or redirect the launcher.
fn start_installed_bundle(config: &Path) -> Result<(), Error> {
    let package = vibeshine_module_state::updates::Package::bundle(config)?;
    let Some(path) = package.installed_bundle()? else {
        return Ok(());
    };
    let original = std::env::current_exe()?.canonicalize()?;
    if original == path {
        return Ok(());
    }
    let mut child = std::process::Command::new(path);
    child.args(std::env::args_os().skip(1));
    // Keep the deployment's native companions when the executable moves
    // into its package store. Respect explicitly configured libraries.
    #[cfg(target_os = "linux")]
    if std::env::var_os("VIBESHINE_PYROWAVE_LIBRARY").is_none_or(|value| value.is_empty()) {
        child.env(
            "VIBESHINE_PYROWAVE_LIBRARY",
            original
                .with_file_name("pyrowave")
                .join("libpyrowave-shared.so.1.0.0"),
        );
    }
    #[cfg(windows)]
    if std::env::var_os("VIBESHINE_TRUEHDR_LIBRARY").is_none() {
        child.env(
            "VIBESHINE_TRUEHDR_LIBRARY",
            original.with_file_name("vibeshine_truehdr.dll"),
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(child.exec().into())
    }
    #[cfg(not(unix))]
    {
        let status = child.status()?;
        std::process::exit(status.code().unwrap_or(1))
    }
}

#[cfg(any(test, all(windows, feature = "multiuser")))]
fn monitor_supervisor(
    mut input: impl io::Read,
    stopping: &std::sync::atomic::AtomicBool,
    wake: &std::sync::mpsc::SyncSender<()>,
) {
    // EOF or loss of the launcher pipe requests normal shutdown. The queue
    // can already contain a restart, so never block trying to wake the owner.
    let _ = io::copy(&mut input, &mut io::sink());
    stopping.store(true, std::sync::atomic::Ordering::Release);
    let _ = wake.try_send(());
}

fn serve(database: &Path, devices: &[String]) -> Result<(), Error> {
    use std::net::Ipv4Addr;
    use std::sync::atomic::{AtomicBool, Ordering};
    #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
    use vibeshine_core::discovery::Advertisement;
    #[cfg(any(target_os = "linux", windows))]
    let (root_trust, devices) =
        vibeshine_module_state::permissions::RootTrust::parse_prefix(devices)?;
    let bundle = std::env::var_os("VIBESHINE_BUNDLE_UPDATES").map(PathBuf::from);
    if let Some(config) = &bundle
        && start_installed_bundle(config).is_err()
    {
        let _ = vibeshine_module_state::diagnostic_logger("package-updates").log_warning(
            "Could not start the installed host bundle",
            "The pinned release failed verification or the operating system could not launch it",
            "The original built-in plugins will run instead.",
        );
    }
    let logs = init_logs(database)?;
    if let Err(error) = vibeshine_core::logging::diagnostics::Diagnostics::start(
        &vibeshine_module_state::log_directory(database),
    ) {
        let _ = vibeshine_module_state::diagnostic_logger("vibeshine-core").log_warning(
            "Plugin diagnostics unavailable",
            &format!("The diagnostics collector could not start ({})", error.kind()),
            "The console cannot show live plugin timings. Streaming and ordinary logs remain available.",
        );
    }
    let assets = std::env::var_os("VIBESHINE_WEB_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/dist"));
    if !assets.join("index.html").is_file() {
        return Err(
            "web assets missing; run npm ci and npm run build in web/ or set VIBESHINE_WEB_DIR"
                .into(),
        );
    }
    let (init_port, devices) = match devices {
        [flag, port, rest @ ..] if flag == "--init-port" => (Some(port.parse::<u16>()?), rest),
        _ => (None, devices),
    };
    let lan = matches!(devices, [flag] if flag == "--lan");
    let mut peers = if lan {
        Vec::new()
    } else {
        devices
            .iter()
            .map(|ip| ip.parse::<IpAddr>())
            .collect::<Result<Vec<_>, _>>()?
    };
    let loopback = Ipv4Addr::LOCALHOST;
    let bind = if !lan && peers.is_empty() {
        loopback
    } else {
        Ipv4Addr::UNSPECIFIED
    };
    if peers.iter().any(IpAddr::is_ipv6) {
        return Err("serve expects IPv4 Moonlight peers".into());
    }
    peers.push(loopback.into());
    let protected = vibeshine_module_state::protected::core_store()?;
    let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(1024).unwrap()));
    let host = NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog));
    let pairing = Pairing::open_with_protected(database, protected.as_ref(), |request| {
        eprintln!(
            "Moonlight pairing request {} from {}. Approve it in the web console.",
            request.ticket, request.peer
        )
    })?
    .with_steam_artwork_network(host.clone());
    #[cfg(any(target_os = "linux", windows))]
    let pairing = pairing.with_root_trust(root_trust);
    let pairing = Arc::new(configure_clients(pairing, &host)?);
    pairing.apply_log_settings(&logs)?;
    let mut sessions = Vec::new();
    if let Some(path) = std::env::var_os("VIBESHINE_SESSION_HOOKS") {
        sessions.push(PathBuf::from(path));
    }
    if let Some(path) = std::env::var_os("VIBESHINE_CLIENT_PROTOCOL").filter(|p| p != "none") {
        sessions.push(PathBuf::from(path));
    }
    if let Some(path) = std::env::var_os("VIBESHINE_SESSION_MENU").filter(|p| p != "none") {
        sessions.push(PathBuf::from(path));
    }
    if let Some(paths) = std::env::var_os("VIBESHINE_CLIENT_DIALECTS") {
        sessions.extend(std::env::split_paths(&paths));
    }
    if let Some(paths) = std::env::var_os("VIBESHINE_CLIENT_EXTENSIONS") {
        sessions.extend(std::env::split_paths(&paths));
    }
    let capture = std::env::var_os("VIBESHINE_CAPTURE_HOOKS").map(PathBuf::from);
    let updates = vibeshine_core::PackageUpdates::new(
        &pairing,
        host.clone(),
        bundle.as_deref(),
        &sessions,
        capture.as_deref(),
    )?;
    if let Some(port) = init_port {
        pairing.initialize_port(port)?;
    }
    let port_logger = vibeshine_module_state::diagnostic_logger("vibeshine-core");
    #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
    let discovery_logger = vibeshine_module_state::diagnostic_logger("moonlight-discovery");
    let stopping = Arc::new(AtomicBool::new(false));
    let (restart, wait) = std::sync::mpsc::sync_channel(1);
    #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
    if let Err(error) = ctrlc::try_set_handler({
        let stopping = stopping.clone();
        let wake = restart.clone();
        move || {
            stopping.store(true, Ordering::Release);
            let _ = wake.try_send(());
        }
    }) {
        let _ = port_logger.log_warning(
            "Could not register Moonlight shutdown handling",
            &error.to_string(),
            "The console could not install its graceful interrupt handler",
        );
    }
    #[cfg(all(windows, feature = "multiuser"))]
    if vibeshine_multiuser::supervised() {
        // Only the launcher's anonymous stdin pipe keeps this instance alive.
        // Losing the supervisor follows the same shutdown route as Ctrl+C.
        let stopping = stopping.clone();
        let wake = restart.clone();
        std::thread::Builder::new()
            .name("supervisor-lifetime".into())
            .spawn(move || monitor_supervisor(io::stdin().lock(), &stopping, &wake))?;
    }
    while !stopping.load(Ordering::Acquire) {
        let preferred = pairing.configured_port()?;
        let (moonlight, console) =
            select_service_ports(preferred, &port_logger, |port, streaming| {
                let http = SocketAddr::from((bind, port));
                let https = SocketAddr::from((bind, port - 5));
                let admin = SocketAddr::from((loopback, port + 1));
                let mut grants = PluginNetworkGrants::default();
                for addr in [http, https] {
                    grants.allow_tcp_listen(addr, peers.iter().copied());
                    if lan {
                        grants.allow_tcp_lan(addr, vibeshine_core::lan_netmask, None);
                    }
                }
                grants.allow_tcp_listen(admin, [loopback.into()]);
                let phone = port
                    .checked_add(2)
                    .filter(|_| {
                        lan || peers
                            .iter()
                            .any(|ip| matches!(ip, IpAddr::V4(v4) if v4.is_private()))
                    })
                    .map(|p| SocketAddr::from((bind, p)));
                if let Some(addr) = phone {
                    grants.allow_tcp_lan(
                        addr,
                        vibeshine_core::lan_netmask,
                        (!lan).then_some(peers.as_slice()),
                    );
                }
                let rtsp = (cfg!(any(
                    target_os = "linux",
                    all(windows, target_arch = "x86_64")
                )) && streaming)
                    .then(|| SocketAddr::from((bind, port + 21)));
                #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
                let extra = rtsp
                    .filter(|_| pairing.has_parallel_target())
                    .and_then(|addr| {
                        addr.port()
                            .checked_add(100)
                            .map(|n| SocketAddr::from((bind, n)))
                    });
                #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
                for addr in rtsp.into_iter().chain(extra) {
                    grants.allow_rtsp(addr, peers.iter().copied());
                    if lan {
                        grants.allow_rtsp_lan(addr, vibeshine_core::lan_netmask);
                    }
                }
                let network = host.plugin_network("vibeshine-core", grants);
                let mut moonlight =
                    PairingService::bind(pairing.clone(), host.clone(), &network, http, https)?;
                let mut console = AdminService::start_managed(
                    pairing.clone(),
                    protected.clone(),
                    &network,
                    admin,
                    &assets,
                    preferred,
                    AdminRuntime {
                        moonlight_http_port: Some(moonlight.http_addr().port()),
                        audit: Some(audit.clone()),
                        updates: Some(updates.clone()),
                        restart: Some(restart.clone()),
                        logs: Some(logs.clone()),
                    },
                )?;
                if let Some(addr) = phone
                    && let Err(error) = console.start_phone_pairing(&mut moonlight, &network, addr)
                {
                    let _ = port_logger.log_warning(
                        "Phone approval unavailable",
                        &error.to_string(),
                        "Enter the PIN in the local web console to pair.",
                    );
                }
                #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
                let (moonlight, stream_error) = {
                    let mut service = moonlight;
                    let error = rtsp
                        .and_then(|rtsp| service.enable_desktop_streaming(&network, rtsp).err());
                    if error.is_none() && streaming && pairing.has_parallel_target() {
                        let result = extra
                            .ok_or_else(|| Error::from("Parallel media port out of range"))
                            .and_then(|addr| service.enable_parallel_streaming(&network, addr));
                        if let Err(cause) = result {
                            let _ = port_logger.log_warning(
                                "Parallel stream unavailable",
                                &cause.to_string(),
                                "Console playback remains available without a parallel target",
                            );
                        }
                    }
                    (service, error)
                };
                #[cfg(not(any(target_os = "linux", all(windows, target_arch = "x86_64"))))]
                let stream_error = None;
                Ok(((moonlight, console), stream_error))
            })?;
        let moonlight = moonlight.start()?;
        #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
        let (mut discovery, mut discovery_failed): (Option<Advertisement>, _) = (None, false);
        eprintln!(
            "Web console https://{}/  |  Moonlight HTTP {} and HTTPS {}",
            console.local_addr(),
            moonlight.http_addr(),
            moonlight.https_addr(),
        );
        while !stopping.load(Ordering::Acquire) {
            #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
            if !bind.is_loopback() {
                let port = moonlight.http_addr().port();
                let result = match &mut discovery {
                    Some(advertisement) => advertisement.refresh(&pairing, port),
                    None => Advertisement::start(&pairing, port).map(|value| {
                        discovery = Some(value);
                    }),
                };
                if let Err(error) = &result
                    && !discovery_failed
                {
                    let _ = discovery_logger.log_warning(
                        "Moonlight LAN discovery did not complete",
                        &error.to_string(),
                        "Clients can still add the host by address and HTTP port",
                    );
                }
                discovery_failed = result.is_err();
            }
            updates.tick();
            if let Err(error) = console.sync_game_libraries() {
                eprintln!("Could not read game integration settings: {error}");
            }
            match wait.recv_timeout(std::time::Duration::from_secs(60)) {
                Ok(()) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => (),
                Err(error) => return Err(error.into()),
            }
        }
    }
    let _ = logs.flush();
    Ok(())
}

fn is_port_conflict(error: &Error) -> bool {
    let io = match error.downcast_ref::<NetworkError>() {
        Some(NetworkError::Io { source, .. }) => Some(source),
        _ => error.downcast_ref::<io::Error>(),
    };
    io.is_some_and(|error| error.kind() == io::ErrorKind::AddrInUse)
}

fn network_audit_id(error: &Error) -> Option<u64> {
    match error.downcast_ref::<NetworkError>()? {
        NetworkError::Denied { audit_id, .. } | NetworkError::Io { audit_id, .. } => {
            Some(*audit_id)
        }
    }
}

fn streaming_warning(error: &Error, exhausted: bool) -> Warning {
    let reason = match error.downcast_ref::<NetworkError>() {
        Some(NetworkError::Denied { reason, .. }) => vibeshine_core::network_denial_message(reason),
        Some(NetworkError::Io { source, .. }) => {
            format!("RTSP listener bind failed ({})", source.kind())
        }
        None => error.to_string(),
    };
    let reason = if exhausted {
        format!("No complete port group was available. Last streaming error: {reason}")
    } else {
        reason
    };
    let mut warning = Warning::new(
        "Could not enable Virtual Screen streaming",
        &reason,
        "Pairing and management remain available",
    )
    .for_operation("moonlight.streaming.start", FailureAction::Degrade);
    warning.audit_id = network_audit_id(error);
    warning
}

fn select_service_ports<T>(
    preferred: u16,
    logger: &Logger,
    mut bind: impl FnMut(u16, bool) -> Result<(T, Option<Error>), Error>,
) -> Result<T, Error> {
    const PAIRING_MAX: u16 = u16::MAX - 1;
    let maximum = if cfg!(any(
        target_os = "linux",
        all(windows, target_arch = "x86_64")
    )) {
        u16::MAX - 21
    } else {
        PAIRING_MAX
    };
    let mut fallback = None;
    let result = select_port(preferred, maximum, logger, |port| {
        let (services, stream_error) = bind(port, true)?;
        if let Some(error) = stream_error {
            if is_port_conflict(&error) {
                fallback = Some(streaming_warning(&error, true));
                return Err(error);
            }
            let _ = logger.record_warning(streaming_warning(&error, false));
        }
        Ok(services)
    });
    if let Err(error) = &result
        && is_port_conflict(error)
        && let Some(warning) = fallback
    {
        // The OS owns the bind claims. Reacquire independent pairing and
        // management listeners without asking for the unavailable media ports.
        let services = select_port(preferred, PAIRING_MAX, logger, |port| {
            bind(port, false).map(|(services, _)| services)
        })?;
        let _ = logger.record_warning(warning);
        return Ok(services);
    }
    result
}

fn select_port<T>(
    preferred: u16,
    maximum: u16,
    logger: &Logger,
    mut bind: impl FnMut(u16) -> Result<T, Error>,
) -> Result<T, Error> {
    let first = preferred.min(maximum);
    let mut candidates = (first..=maximum)
        .chain((1029..first).rev())
        .take(32)
        .peekable();
    while let Some(port) = candidates.next() {
        match bind(port) {
            Ok(value) => return Ok(value),
            Err(error) if is_port_conflict(&error) && candidates.peek().is_some() => {
                let mut warning = Warning::new(
                    "Could not claim the Moonlight port group",
                    &format!("A socket for base port {port} is already in use"),
                    "The host tries another port group before advertising",
                );
                warning.audit_id = network_audit_id(&error);
                let _ = logger.record_warning(warning);
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!("the configured base port always yields a candidate")
}

#[cfg(test)]
mod tests {
    use super::*;
    use vibeshine_sdk::{logging::Diagnostic, network::Purpose};

    /// Exercise the distribution's real environment selection and HTTP
    /// listener. Only protected storage is replaced, for a disposable identity.
    #[cfg(all(
        target_os = "linux",
        not(any(feature = "bundled", feature = "desktop-text"))
    ))]
    #[test]
    #[ignore = "run by scripts/check_client_sdk.py with two independently signed graphs"]
    fn configured_client_discovery() -> Result<(), Error> {
        use std::{
            collections::BTreeMap,
            io::{Read, Write},
            net::{Ipv4Addr, TcpStream},
            sync::Mutex,
        };
        use vibeshine_sdk::state::{ProtectedStateStore, StateError, StateResult};
        #[derive(Default)]
        struct Memory(Mutex<BTreeMap<String, Vec<u8>>>);
        impl ProtectedStateStore for Memory {
            fn get_secret(&self, key: &str) -> StateResult<Option<Vec<u8>>> {
                Ok(self.0.lock().unwrap().get(key).cloned())
            }
            fn compare_exchange_secret(
                &self,
                key: &str,
                expected: Option<&[u8]>,
                value: Option<&[u8]>,
            ) -> StateResult<()> {
                let mut data = self.0.lock().unwrap();
                if data.get(key).map(Vec::as_slice) != expected {
                    return Err(StateError::Conflict);
                }
                if let Some(value) = value {
                    data.insert(key.into(), value.to_vec());
                } else {
                    data.remove(key);
                }
                Ok(())
            }
        }
        let database = PathBuf::from(std::env::var_os("VIBESHINE_TEST_DATABASE").unwrap());
        let pairing = Pairing::open_with_protected(&database, &Memory::default(), |_| {})?;
        let host = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let mut grants = PluginNetworkGrants::default();
        grants.allow_tcp_listen(bind, [Ipv4Addr::LOCALHOST.into()]);
        let network = host.plugin_network("vibeshine-core", grants);
        let pairing = Arc::new(configure_clients(pairing, &host)?);
        let server = PairingService::bind(pairing, host, &network, bind, bind)?;
        let mut stream = TcpStream::connect(server.http_addr())?;
        let path = std::env::var("VIBESHINE_TEST_DISCOVERY")?;
        write!(
            &mut stream,
            "GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n"
        )?;
        server.serve_http()?;
        let mut reply = String::new();
        stream.read_to_string(&mut reply)?;
        assert!(reply.starts_with("HTTP/1.1 200"));
        println!("{}", reply.split_once("\r\n\r\n").unwrap().1);
        Ok(())
    }

    #[test]
    fn losing_one_launcher_pipe_only_stops_its_own_host() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            mpsc,
        };
        use std::time::Duration;
        let spawn = |pending_restart: bool| {
            let (reader, writer) = io::pipe().unwrap();
            let (wake, wait) = mpsc::sync_channel(1);
            if pending_restart {
                wake.try_send(()).unwrap();
            }
            let stopping = Arc::new(AtomicBool::new(false));
            let seen = stopping.clone();
            let thread = std::thread::spawn(move || monitor_supervisor(reader, &seen, &wake));
            (writer, stopping, wait, thread)
        };
        let (a, first, one, t1) = spawn(false);
        let (b, second, two, t2) = spawn(true);
        drop(a);
        one.recv_timeout(Duration::from_secs(2)).unwrap();
        t1.join().unwrap();
        assert!(first.load(Ordering::Acquire));
        assert!(!second.load(Ordering::Acquire));
        drop(b);
        t2.join().unwrap();
        assert!(second.load(Ordering::Acquire));
        assert_eq!(two.try_iter().count(), 1);
    }

    #[test]
    fn desktop_grants_require_an_explicit_choice_for_replacements() {
        use std::ffi::OsStr;
        let default = desktop_grants(None, true).unwrap();
        assert_eq!(
            default.len(),
            usize::from(cfg!(all(feature = "bundled", feature = "desktop-text")))
        );
        assert!(desktop_grants(None, false).unwrap().is_empty());
        assert!(
            desktop_grants(Some(OsStr::new("[]")), true)
                .unwrap()
                .is_empty()
        );
        let selection = OsStr::new(
            r#"[{"owner":"example.a","operations":["read"]},{"owner":"example.b","operations":["write"]}]"#,
        );
        let explicit = desktop_grants(Some(selection), true).unwrap();
        assert_eq!(explicit.len(), 2);
        assert_eq!(explicit[0].operations, ["read"]);
        assert_eq!(explicit[1].operations, ["write"]);
        assert!(
            desktop_grants(
                Some(OsStr::new(r#"[{"owner":"a","permissions":["write"]}]"#)),
                true
            )
            .is_err()
        );
    }

    #[test]
    fn exhausted_streaming_ports_keep_pairing_and_console() {
        let (warnings, received) = std::sync::mpsc::channel();
        let logger = Logger::with_diagnostics(move |event| {
            if let Diagnostic::Warning(warning) = event {
                warnings.send(warning.clone()).unwrap();
            }
            Ok(())
        });
        let preferred = 47989;
        let mut attempts = 0;
        let service = select_service_ports(preferred, &logger, |port, streaming| {
            if !streaming {
                return Ok((port, None));
            }
            attempts += 1;
            let error = NetworkError::Io {
                source: io::ErrorKind::AddrInUse.into(),
                audit_id: attempts,
            };
            Ok((port, Some(error.into())))
        })
        .unwrap();
        assert_eq!(attempts, 32);
        assert_eq!(service, preferred);
        let warning = received.try_iter().last().unwrap();
        assert_eq!(warning.action, FailureAction::Degrade);
        assert_eq!(warning.audit_id, Some(attempts));
        assert_eq!(warning.outcome, "Pairing and management remain available");
    }

    #[test]
    fn streaming_fallback_warning_matches_the_governed_bind_audit() {
        let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(8).unwrap()));
        let host = NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog));
        let network = host.plugin_network("fixture", PluginNetworkGrants::default());
        let (warnings, received) = std::sync::mpsc::channel();
        let logger = Logger::new(move |event| {
            warnings.send(event.clone()).unwrap();
            Err(io::ErrorKind::BrokenPipe.into())
        });
        let service = select_service_ports(47989, &logger, |port, streaming| {
            assert!(streaming);
            let error = network
                .serve_governed_rtsp(
                    ([127, 0, 0, 1], port).into(),
                    &Purpose::new("Streaming startup fixture").unwrap(),
                )
                .err()
                .expect("RTSP bind has no grant");
            Ok((port, Some(error.into())))
        })
        .unwrap();
        assert_eq!(service, 47989);
        let warning = received.try_recv().unwrap();
        assert_eq!(warning.action, FailureAction::Degrade);
        let events = audit.snapshot().unwrap();
        assert!(events.iter().any(|event| {
            warning.audit_id == Some(event.id.get())
                && event.condition.reason.as_str() == "AUTHORIZATION_DENIED"
        }));
    }
}
