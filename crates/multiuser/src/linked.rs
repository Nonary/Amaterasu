//! Multiuser supplies workers and their transport. The distribution owns
//! process entry points, provider registration and all resource grants.
use crate::{Controller, MODULE_ID, controller};
use std::{fs::File, sync::Arc};
use vibeshine_sdk::{
    logging::Logger,
    session::{ClientFeature, WorkerFactory},
    state::ProtectedStateStore,
};

type Error = Box<dyn std::error::Error + Send + Sync>;

/// Only console hosts advertise the account status and optional worker.
pub fn offers_profiles(feature: ClientFeature) -> bool {
    (feature.capability)() == Some("console")
}

pub fn session_worker(
    store: Arc<dyn ProtectedStateStore>,
) -> Option<(&'static str, WorkerFactory)> {
    if !controller::enabled() {
        return None;
    }
    Some((
        "isolated",
        Box::new(move |id, w, h, preferences| {
            let mut controller = controller::Controller::start(&store, id, w, h, preferences)?;
            Ok(Box::new(move |data, timeout, reply| {
                let mut received = controller.exchange(data, timeout)?;
                std::mem::swap(reply, &mut *received);
                Ok(())
            }))
        }),
    ))
}

/// Claim only this plugin's worker commands. Verify the parent and pipe
/// before handing the transport to the host's ordinary worker loop.
pub fn worker_command(args: &[String]) -> Result<Option<(File, Controller, ClientFeature)>, Error> {
    let [cmd, name, seat, user, parent] = args else {
        return Ok(None);
    };
    if !matches!(cmd.as_str(), "managed-worker" | "managed-worker-vhf") {
        return Ok(None);
    }
    let open = || -> Result<_, Error> {
        let seat = seat.parse()?;
        let parent = parent.parse()?;
        let pipe = controller::worker_pipe(name, seat, user, parent)?;
        let pads = if cmd == "managed-worker-vhf" {
            crate::native_worker_pads(parent, seat)
        } else {
            crate::session_pads()
        };

        Ok(Some((
            pipe,
            Controller::Worker(pads),
            crate::suggestion(crate::seat_capability),
        )))
    };
    open().inspect_err(|_| {
        let _ = Logger::stderr(MODULE_ID).log_warning(
            "Desktop worker unavailable",
            "Worker arguments or private pipe ownership could not be verified",
            "The worker did not start.",
        );
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_and_worker_use_existing_hooks() {
        let (driver, _) = crate::configure("sdl".as_ref(), || {
            |_: &vibeshine_sdk::network::Purpose| panic!("unexpected listen")
        })
        .unwrap();
        assert!(driver.session_audio() && driver.preparation().is_none());
        assert!(!driver.game_environment().is_empty());
        use vibeshine_sdk::application::windows::DesktopProfile;
        let private = Controller::Private(crate::session_pads());
        let worker = Controller::Worker(crate::session_pads());
        for controller in [&private, &driver, &Controller::Managed] {
            assert_eq!(
                controller.launch_options().profile,
                DesktopProfile::Interactive
            );
        }
        let options = worker.launch_options();
        assert_eq!(
            options.profile,
            DesktopProfile::CurrentProcess {
                defaults: &["steam_master_ipc_name_override"],
            }
        );
        assert!(options.placement.fit_fullscreen);
        assert_eq!(options.placement.attempts.get(), 8);
        assert!(worker.preparation().is_some() && !worker.session_audio());
        assert!(worker.game_environment().is_empty());
        assert!(offers_profiles(crate::suggestion(|| Some("console"))));
        assert!(!offers_profiles(crate::suggestion(|| Some("isolated"))));
    }

    #[test]
    fn commands_are_claimed_only_by_the_provider() -> Result<(), Error> {
        assert!(worker_command(&["serve".into()])?.is_none());
        assert!(
            worker_command(
                &["managed-worker", "invalid", "bad", "unused", "bad"].map(String::from)
            )
            .is_err()
        );
        assert!(
            crate::diagnostics(&["multiuser-check".into(), "invalid".into()])
                .unwrap()
                .is_err()
        );
        assert_eq!(
            crate::diagnostics(&["multiuser-check".into(), "vhf".into()])
                .unwrap()?
                .len(),
            2
        );
        Ok(())
    }
}
