//! One online start per remembered Steam login across interactive desktops.
use std::io;
use vibeshine_sdk::logging::Logger;

mod command;
#[cfg(windows)]
pub(super) mod windows;

#[cfg(windows)]
pub fn handoff() -> vibeshine_sdk::application::windows::DesktopLaunch {
    use vibeshine_sdk::application::windows::DesktopLaunch;
    DesktopLaunch {
        handles: |line| command::arguments(line).is_some(),
        launch: |logger, pid, line, create| {
            let args = command::arguments(line)
                .ok_or_else(|| unavailable(logger, "Unrecognized Steam command"))?;
            windows::launch(
                logger,
                pid,
                Box::new(move |exe, offline| {
                    let line = command::line(exe, args, offline)?;
                    create(exe, &line)
                }),
            )
        },
    }
}

// PID alone can be recycled across a client restart.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Instance {
    pid: u32,
    created: u64,
}

struct Client {
    local: bool,
    // A second desktop using this Windows profile shares Steam's client
    // files and bootstrap. Offline mode alone cannot isolate that client.
    shared_profile: bool,
    instance: Option<Instance>,
    login: Option<String>,
}

fn unavailable(logger: &Logger, reason: &'static str) -> io::Error {
    let _ = logger.log_warning(
        "Multiuser Steam launch unavailable",
        reason,
        "No Steam command was sent. Existing clients are unchanged. Retry after checking this desktop's Steam setup",
    );
    io::Error::other(reason)
}

fn offline_start(
    logger: &Logger,
    login: Option<&str>,
    clients: &[Client],
    previous_offline: Option<Instance>,
) -> io::Result<bool> {
    // Ignore stale registry entries. Only live Steam processes count. When
    // two entries overlap during an update use the oldest local instance.
    let local = clients
        .iter()
        .filter(|c| c.local)
        .min_by_key(|c| c.instance.map(|i| i.created));
    let mut conflict = None;
    let mut repeat_offline = false;
    for peer in clients.iter().filter(|c| !c.local) {
        if peer.shared_profile {
            if let (Some(own), Some(other)) = (local.and_then(|c| c.instance), peer.instance)
                && own.created < other.created
            {
                continue;
            }
            return Err(unavailable(
                logger,
                "Steam is running on another desktop in this Windows profile. Use a separate Windows profile for a second Steam client",
            ));
        }
        match (login, peer.login.as_deref()) {
            (Some(a), Some(b)) if !a.eq_ignore_ascii_case(b) => continue,
            (Some(_), Some(_)) => {
                conflict = Some("Another desktop is using the same remembered Steam login");
            }
            _ => {
                conflict.get_or_insert(
                    "The Steam login could not be distinguished from another desktop's live client",
                );
            }
        }
        if let Some(own) = local {
            // A command line cannot change an already-running client's mode.
            // Allow handoff to the original client or our specific offline start.
            if let Some(own) = own.instance {
                if Some(own) == previous_offline {
                    repeat_offline = true;
                    continue;
                }
                if peer
                    .instance
                    .is_some_and(|other| own.created < other.created)
                {
                    continue;
                }
            }
            return Err(unavailable(
                logger,
                "Exit Steam on the joining desktop first. Offline mode requires a fresh Steam start",
            ));
        }
    }
    if let (None, Some(reason)) = (local, conflict) {
        let _ = logger.log_warning(
            "Requesting Steam Offline Mode",
            reason,
            "Steam starts with -offlinemode on this desktop. Online features may be unavailable and the first client is unchanged",
        );
        return Ok(true);
    }
    // If a known offline bootstrap exits between inspection and dispatch,
    // its replacement still needs the startup flag.
    Ok(repeat_offline)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use vibeshine_sdk::logging::{Diagnostic, Warning};

    fn recording() -> (Logger, mpsc::Receiver<Warning>) {
        let (tx, rx) = mpsc::channel();
        (
            Logger::with_diagnostics(move |record| {
                if let Diagnostic::Warning(warning) = record {
                    tx.send(warning.clone()).unwrap();
                }
                Ok(())
            }),
            rx,
        )
    }

    fn client(local: bool, created: u64, login: &str) -> Client {
        Client {
            local,
            shared_profile: false,
            instance: Some(Instance {
                pid: created as u32,
                created,
            }),
            login: Some(login.to_owned()),
        }
    }

    #[test]
    fn first_and_distinct_logins_start_normally_only_same_login_joins_offline() {
        let (logger, warnings) = recording();
        let start =
            |login, clients: &[Client]| offline_start(&logger, Some(login), clients, None).unwrap();
        assert!(!start("sample-login", &[]));
        let first = client(false, 1, "Sample-Login");
        assert!(!start("different-login", std::slice::from_ref(&first)));
        assert!(warnings.try_recv().is_err());
        assert!(start(
            "sample-login",
            &[client(false, 2, "different-login"), first]
        ));
        let warning = warnings.try_recv().unwrap();
        assert!(warning.reason.contains("same remembered Steam login"));
        assert!(warning.outcome.contains("-offlinemode"));
        assert!(
            !format!("{warning:?}")
                .to_lowercase()
                .contains("sample-login")
        );
        // An exited client does not leave a persistent online reservation.
        assert!(!start("sample-login", &[]));
        assert!(warnings.try_recv().is_err());
    }

    #[test]
    fn shared_windows_profile_never_sends_a_second_bootstrap() {
        let (logger, warnings) = recording();
        let mut peer = client(false, 1, "shared");
        peer.shared_profile = true;
        let own = client(true, 2, "shared");
        // The joining process cannot rely on the remembered login or
        // even a previous offline launch to protect the other desktop.
        assert!(offline_start(&logger, None, std::slice::from_ref(&peer), None).is_err());
        assert!(
            warnings
                .try_recv()
                .unwrap()
                .reason
                .contains("Windows profile")
        );
        let known = own.instance;
        assert!(offline_start(&logger, Some("different"), &[peer, own], known).is_err());
        assert!(
            warnings
                .try_recv()
                .unwrap()
                .outcome
                .contains("No Steam command")
        );
        let mut later = client(false, 2, "shared");
        later.shared_profile = true;
        let original = client(true, 1, "shared");
        assert!(!offline_start(&logger, None, &[original, later], None).unwrap());
        assert!(warnings.try_recv().is_err());
    }

    #[test]
    fn running_joiner_needs_a_fresh_start_until_this_exact_offline_client_is_known() {
        let (logger, warnings) = recording();
        let other = client(false, 1, "shared");
        let second = client(true, 2, "shared");
        let known = second.instance;
        let both = [other, second];
        let attempt = |previous| offline_start(&logger, Some("shared"), &both, previous);
        assert!(attempt(None).is_err());
        assert!(
            warnings
                .try_recv()
                .unwrap()
                .reason
                .contains("fresh Steam start")
        );
        assert!(attempt(known).unwrap());
        assert!(attempt(Some(Instance { pid: 2, created: 1 })).is_err());
        assert!(
            warnings
                .try_recv()
                .unwrap()
                .outcome
                .contains("No Steam command")
        );
        // An earlier local process can always receive another game handoff.
        assert!(
            !offline_start(
                &logger,
                Some("shared"),
                &[client(true, 1, "shared"), client(false, 2, "shared")],
                None
            )
            .unwrap()
        );
        assert!(warnings.try_recv().is_err());
    }

    #[test]
    fn unknown_identity_protects_live_peer_even_if_logging_fails() {
        let broken = Logger::with_diagnostics(|_| Err(io::Error::other("sink lost")));
        let mut peer = client(false, 1, "shared");
        assert!(offline_start(&broken, None, std::slice::from_ref(&peer), None).unwrap());
        peer.login = None;
        let (logger, warnings) = recording();
        assert!(offline_start(&logger, Some("shared"), &[peer], None).unwrap());
        assert!(
            warnings
                .try_recv()
                .unwrap()
                .reason
                .contains("could not be distinguished")
        );
        assert!(!offline_start(&logger, None, &[], None).unwrap());
        assert!(warnings.try_recv().is_err());
    }
}
