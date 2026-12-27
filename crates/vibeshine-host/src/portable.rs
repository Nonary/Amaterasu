//! Only an explicit operator argument can select native code. Keep this out
//! of the web console, worker graphs, environment and protocol configuration.
use std::path::{Component, Path, PathBuf};
use vibeshine_core::{Error, Pairing};
use vibeshine_portable_session::{Listener, bindings, media::Observers};
use vibeshine_sdk::logging::{FailureAction, Logger, Warning, worker_logger};

const SESSION: &str = "--trusted-session-library";
const MEDIA: &str = "--trusted-media-library";

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Libraries {
    sessions: Vec<PathBuf>,
    media: Vec<(PathBuf, Sources)>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Sources {
    raw: bool,
    coded: bool,
    opus: bool,
}

impl Sources {
    fn parse(value: &str) -> Result<Self, Error> {
        let mut selected = Self::default();
        for token in value.split(',') {
            match token {
                "raw-video" if !selected.raw => selected.raw = true,
                "coded-video" if !selected.coded => selected.coded = true,
                "opus" if !selected.opus => selected.opus = true,
                _ => {
                    return Err(
                        "choose distinct media sources from raw-video,coded-video,opus".into(),
                    );
                }
            }
        }
        Ok(selected)
    }

    fn observers(
        self,
        load: impl Fn() -> Result<bindings::Host, bindings::Error> + Send + Sync + 'static,
    ) -> Observers {
        let mut observers = Observers::new(load);
        if self.raw {
            observers = observers.raw_video();
        }
        if self.coded {
            observers = observers.coded_video();
        }
        if self.opus {
            observers = observers.opus();
        }
        observers
    }
}

fn absolute(value: &str) -> Result<PathBuf, Error> {
    let path = PathBuf::from(value);
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err("expected an absolute trusted library path without ..".into());
    }
    Ok(path)
}

pub(super) fn parse_prefix(mut args: &[String]) -> Result<(Libraries, &[String]), Error> {
    let mut libraries = Libraries::default();
    loop {
        match args {
            [flag, path, rest @ ..] if flag == SESSION => {
                let path = absolute(path)?;
                if libraries.sessions.contains(&path) {
                    return Err("duplicate trusted session library".into());
                }
                libraries.sessions.push(path);
                args = rest;
            }
            [flag, grants, path, rest @ ..] if flag == MEDIA => {
                let path = absolute(path)?;
                if libraries.media.iter().any(|(p, _)| *p == path) {
                    return Err("specify each trusted media library with one set of sources".into());
                }
                libraries.media.push((path, Sources::parse(grants)?));
                args = rest;
            }
            [flag, ..] if flag == SESSION || flag == MEDIA => {
                return Err("missing trusted library arguments".into());
            }
            _ => return Ok((libraries, args)),
        }
    }
}

// Installation is trusted in the same way as the host binary. Refuse a
// redirected component before descending through it. The operator must
// protect the dependency search path and Windows ACLs as well.
fn check_installation(path: &Path) -> Result<(), &'static str> {
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(Component::Prefix(p))
        if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return Err("Expected a trusted library on a local drive");
    }
    let mut current = PathBuf::new();
    for part in path.components() {
        current.push(part.as_os_str());
        if matches!(part, Component::Prefix(_)) {
            continue;
        }
        let file = std::fs::symlink_metadata(&current)
            .map_err(|_| "The host could not inspect the library installation")?;
        if (current == path && !file.is_file()) || (current != path && !file.is_dir()) {
            return Err("Expected a regular library file and ordinary parent directories");
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            if (file.uid() != 0 && file.uid() != rustix::process::geteuid().as_raw())
                || file.mode() & 0o022 != 0
            {
                return Err(
                    "The library or a parent directory is writable or owned by another account",
                );
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
            if file.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err("A library path cannot traverse a reparse point");
            }
        }
    }
    Ok(())
}

#[allow(unsafe_code)]
fn installed(path: &Path) -> Result<bindings::TrustedLibrary<'_>, bindings::Error> {
    check_installation(path).map_err(|reason| {
        bindings::Error::new(
            bindings::Status::Denied,
            reason,
            "The library was not opened",
        )
    })?;
    // SAFETY: Only an operator-supplied absolute service argument reaches
    // this private helper. The operator attests that this image and all its
    // dependencies are protected and obey the native ABI. The checks above
    // reject redirected installations but cannot establish code safety.
    Ok(unsafe { bindings::TrustedLibrary::new(path) })
}

fn rollback(logger: &Logger, diagnostic: bindings::Diagnostic) {
    let mut warning = Warning::new(
        "A portable library reported a cleanup problem during startup",
        &diagnostic.reason,
        "The host keeps the original load failure and continues with other providers.",
    )
    .for_operation("provider.cleanup", FailureAction::Degrade);
    warning.audit_id = diagnostic.audit_id;
    let _ = logger.record_warning(warning);
}

pub(super) fn attach(mut pairing: Pairing, libraries: Libraries) -> Pairing {
    for (index, path) in libraries.sessions.into_iter().enumerate() {
        // Use registration order for diagnostics, never plugin-provided
        // identities or local deployment paths.
        let owner = format!("vibeshine-host.session.{}", index + 1);
        let logger = vibeshine_module_state::diagnostic_logger(&owner);
        pairing = pairing.with_session_hook_factory(&logger, move |context| {
            installed(&path)
                .and_then(|library| {
                    Listener::load_trusted_with(library, |d| rollback(context.logger(), d))
                })
                .inspect_err(|error| {
                    let mut warning = Warning::new(
                        "Could not load a trusted session library",
                        &error.diagnostic.reason,
                        "This library will contribute no session settings or events until restart.",
                    )
                    .for_operation("session.open", FailureAction::Degrade);
                    warning.audit_id = error.diagnostic.audit_id;
                    let _ = context.logger().record_warning(warning);
                })
                .map_err(Error::from)
        });
    }
    for (index, (path, sources)) in libraries.media.into_iter().enumerate() {
        let owner = format!("vibeshine-host.media.{}", index + 1);
        let logger = vibeshine_module_state::diagnostic_logger(&owner);
        if let Err(reason) = check_installation(&path) {
            let _ = logger.log_warning(
                "Could not register a trusted media library",
                reason,
                "Media delivery continues without this observer until restart.",
            );
            continue;
        }
        // Each explicitly selected provider gets a separate instance. A
        // provider might open long after startup, so check again at use.
        let rollback_log = worker_logger(&logger);
        let observers = sources.observers(move || {
            bindings::Host::load_trusted_with(installed(&path)?, |d| rollback(&rollback_log, d))
        });
        pairing = pairing.with_stream_hooks(observers.with_logger(&logger));
    }
    pairing
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn installation_checks_the_file_and_each_parent_before_loading() {
        let program = Path::new("/bin/sh").canonicalize().unwrap();
        check_installation(&program).unwrap();
        assert!(check_installation(Path::new("/proc/self/exe")).is_err());
        assert!(check_installation(program.parent().unwrap()).is_err());
        assert!(check_installation(Path::new("/usr/no-such-portable-library")).is_err());
    }

    #[test]
    fn only_explicit_distinct_paths_are_selected_before_server_options() {
        let root = std::env::current_exe().unwrap();
        let path = root.with_file_name("trusted plugin").display().to_string();
        let other = root.with_file_name("other").display().to_string();
        let mut args = vec![SESSION.into(), path.clone(), SESSION.into(), other.clone()];
        args.extend(["--init-port".into(), "48989".into(), "--lan".into()]);
        let (libraries, rest) = parse_prefix(&args).unwrap();
        assert_eq!(
            libraries.sessions,
            [PathBuf::from(&path), PathBuf::from(other)]
        );
        assert!(libraries.media.is_empty());
        assert_eq!(rest, ["--init-port", "48989", "--lan"]);
        assert_eq!(parse_prefix(rest).unwrap(), (Libraries::default(), rest));
        assert_eq!(parse_prefix(&[]).unwrap(), (Libraries::default(), &[][..]));
        assert!(parse_prefix(&[SESSION.into()]).is_err());
        assert!(parse_prefix(&[SESSION.into(), "plugin.so".into()]).is_err());
        let parent = root.join("..").join("other").display().to_string();
        assert!(parse_prefix(&[SESSION.into(), parent]).is_err());
        assert!(parse_prefix(&[SESSION.into(), path.clone(), SESSION.into(), path]).is_err());
    }

    #[test]
    fn a_media_observer_requires_separate_explicit_source_grants() {
        let path = std::env::current_exe().unwrap();
        let name = path.display().to_string();
        let args = [MEDIA.into(), "opus,coded-video".into(), name.clone()];
        let (libraries, rest) = parse_prefix(&args).unwrap();
        assert!(rest.is_empty());
        assert!(libraries.sessions.is_empty());
        assert_eq!(
            libraries.media,
            [(
                path,
                Sources {
                    raw: false,
                    coded: true,
                    opus: true
                }
            )]
        );
        assert!(parse_prefix(&args[..2]).is_err());
        assert!(parse_prefix(&[args.clone(), args].concat()).is_err());
        for invalid in ["", "*", "opus,opus", "raw-video,", "raw-video,all"] {
            assert!(parse_prefix(&[MEDIA.into(), invalid.into(), name.clone()]).is_err());
        }
        let both = [
            SESSION.into(),
            name.clone(),
            MEDIA.into(),
            "raw-video".into(),
            name,
        ];
        let libraries = parse_prefix(&both).unwrap().0;
        assert_eq!(libraries.sessions, [libraries.media[0].0.clone()]);
        assert_eq!(
            libraries.media[0].1,
            Sources {
                raw: true,
                ..Sources::default()
            }
        );
    }

    #[test]
    fn startup_cleanup_keeps_its_own_audit_receipt_even_if_logging_fails() {
        use std::sync::mpsc;
        let (tx, rx) = mpsc::channel();
        let logger = Logger::new(move |failure| {
            tx.send(failure.clone()).unwrap();
            Err(std::io::ErrorKind::BrokenPipe.into())
        });
        rollback(
            &logger,
            bindings::Diagnostic::new("Could not release the test provider", "Retry cleanup")
                .with_audit_id(47),
        );
        let failure = rx.try_recv().unwrap();
        assert_eq!(failure.operation, "provider.cleanup");
        assert_eq!(failure.audit_id, Some(47));
        assert_eq!(failure.action, FailureAction::Degrade);
        assert!(
            failure
                .reason
                .contains("Could not release the test provider")
        );
        assert!(failure.reason.contains("keeps the original load failure"));
    }

    #[test]
    fn each_source_argument_opens_only_its_own_observer() {
        use std::{sync::mpsc, time::Duration};
        use vibeshine_sdk::{
            audio::AudioHooks,
            encoder::{BitDepth, Chroma, Codec, EncoderHooks},
            lifecycle::ProviderScope,
            session::{StreamHooks, StreamInfo},
        };
        let info = StreamInfo {
            session_id: 1,
            generation: 1,
            resuming: false,
            app_id: 1,
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_bps: 7_000_000,
            codec: Codec::H264,
            bit_depth: BitDepth::Eight,
            chroma: Chroma::Yuv420,
            hdr_requested: false,
            audio: true,
            audio_duration_ms: 5,
            controller: true,
            haptics_pcm: false,
        };
        let scope = ProviderScope::new(Logger::stderr("provider"));
        for (source, operation) in [
            ("raw-video", "media.raw_video"),
            ("coded-video", "media.coded_video"),
            ("opus", "media.opus"),
        ] {
            let (tx, rx) = mpsc::channel();
            let logger = Logger::new(move |failure| {
                tx.send(failure.operation.clone()).unwrap();
                Ok(())
            });
            let observers = Sources::parse(source)
                .unwrap()
                .observers(|| {
                    Err(bindings::Error::new(
                        bindings::Status::Unavailable,
                        "Test instance unavailable",
                        "Media continues",
                    ))
                })
                .with_logger(&logger);
            let mut video = EncoderHooks::default();
            let mut audio = AudioHooks::default();
            observers.encoder(&info, &scope.context(), &mut video);
            observers.audio(&info, &scope.context(), &mut audio);
            assert!(video.is_empty() && audio.is_empty());
            drop((observers, logger));
            let next = || rx.recv_timeout(Duration::from_secs(2));
            assert_eq!(next().unwrap(), operation);
            assert_eq!(next(), Err(mpsc::RecvTimeoutError::Disconnected));
        }
    }
}
