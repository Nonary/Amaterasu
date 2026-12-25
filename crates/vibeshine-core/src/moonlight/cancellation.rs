//! A request to close the current application, through any client route,
//! is bound to a single game generation before invoking the policy hooks.
use super::*;
use protocol::hooks::{Outcome, Stage};
use vibeshine_sdk::client::SessionAction as Control;

#[derive(Clone)]
pub(super) struct Target {
    replacement: Option<protocol::Entry>,
    app: Option<u32>,
    generation: Option<Weak<()>>,
    control: Option<Control>,
    channels: Vec<remote::Generation>,
}

impl Target {
    pub(super) fn capture(
        sessions: &Sessions,
        slot: Option<&Launch>,
        paused: Option<&Paused>,
    ) -> Self {
        let (app, generation) = if let Some(retained) = paused {
            (
                Some(retained.app.as_ref().map_or(1, |app| app.id)),
                Some(Arc::downgrade(&retained.game.lifetime)),
            )
        } else if let Some(active) = slot {
            (
                Some(active.app.as_ref().map_or(1, |app| app.id)),
                Some(Arc::downgrade(&active.game.lifetime)),
            )
        } else {
            (
                sessions.input_entry().map(|e| e.id),
                sessions.input_source(),
            )
        };
        Self {
            replacement: None,
            app,
            generation,
            control: None,
            channels: Vec::new(),
        }
    }

    pub(super) fn replacing(mut self, app: protocol::Entry) -> Self {
        self.replacement = Some(app);
        self
    }

    pub(super) fn bind_control(
        &mut self,
        sessions: &Sessions,
        owner: [u8; 32],
        button: &protocol::SessionButton,
        game: Option<u32>,
    ) -> Result<(), Failure> {
        let action = button.action;
        self.control = Some(action);
        if action == Control::Terminate {
            if game.is_none() {
                return Err(stale());
            }
        } else {
            self.app = Some(button.entry.id);
            self.channels = sessions.remote_generations(owner, action);
        }
        Ok(())
    }

    pub(super) fn message(&self) -> &'static str {
        match self.control {
            Some(Control::DisconnectMonitor) => "Private display disconnected successfully.",
            Some(Control::DisconnectInput) => "Input stream disconnected successfully.",
            Some(Control::Terminate) => {
                "Active stream terminated. Independent display and input sessions remain connected."
            }
            _ => "App terminated.",
        }
    }

    fn matches(&self, other: &Self) -> bool {
        self.app == other.app
            && match (&self.generation, &other.generation) {
                (Some(a), Some(b)) => Weak::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

fn stale() -> Failure {
    Failure::StreamTargetUnavailable("The requested application is no longer running")
}

impl Sessions {
    pub(crate) fn request_cancel(
        &self,
        pairing: &Pairing,
        cert: &[u8],
        client: &client::Client,
        fields: &compatibility::Fields<'_>,
        request_context: &client::hooks::RequestContext,
    ) -> Result<(), Failure> {
        let target = pairing.authorize_launch(cert, || {
            self.cancel_permission(pairing, cert, client)?;
            let targets = || {
                fields
                    .iter()
                    .filter(|(k, v)| !v.is_empty() && pairing.protocol.required_identifier(k))
            };
            if targets().any(|(_, id)| pairing.protocol.buttons.by_uuid(id).is_some()) {
                // A synthetic app's cached /cancel cannot close the real game.
                return Err(stale());
            }
            let explicit = targets().any(|(k, _)| pairing.protocol.protocol_identifier(k));
            let profile = &client.profile;
            if explicit && !profile.active {
                return Err(Failure::Invalid);
            }
            let selected = if fields.contains_key("appid") || targets().next().is_some() {
                let requested = self
                    .resolve_target(pairing, profile, fields, certificate_id(cert), None, None)?
                    .ok_or_else(stale)?;
                if requested.control.is_some() {
                    return Err(stale());
                }
                Some(requested.id)
            } else {
                None
            };
            let mut expected = fields
                .get("pairedSessionApp")
                .map(|app| app.parse().map_err(|_| Failure::Invalid))
                .transpose()?;
            // A supplied precondition can only narrow this request. Keep it
            // even if its declaring worker is unavailable or not selected.
            for key in pairing.protocol.cancel_app_keys() {
                let Some(value) = fields.get(key) else {
                    continue;
                };
                let id = value.parse::<u32>().map_err(|_| Failure::Invalid)?;
                if id == 0
                    || !value.bytes().all(|b| b.is_ascii_digit())
                    || expected.is_some_and(|other| other != id)
                {
                    return Err(Failure::Invalid);
                }
                expected = Some(id);
            }
            if expected.zip(selected).is_some_and(|(a, b)| a != b) {
                return Err(Failure::Invalid);
            }
            let slot = self.lock();
            let target = Target::capture(self, slot.as_ref(), self.paused().as_ref());
            if expected
                .or(selected)
                .is_some_and(|id| target.app != Some(id))
            {
                return Err(stale());
            }
            Ok(target)
        })?;
        self.close_selected(pairing, cert, client, target, request_context)
    }

    fn cancel_permission(
        &self,
        pairing: &Pairing,
        cert: &[u8],
        client: &client::Client,
    ) -> Result<(), Failure> {
        // Check both a pending guest and an active one. An independent
        // /cancel, replacement or control tile may omit the original flag.
        let owner = certificate_id(cert);
        if client.profile.participation != client::Participation::Ordinary
            || self.additional().iter().any(|c| {
                c.lock().as_ref().is_some_and(|l| {
                    l.owner == owner
                        && l.extension
                            .as_ref()
                            .is_some_and(|s| s.client.profile.view_only())
                })
            })
        {
            return Err(Failure::Forbidden(
                "A view-only connection cannot terminate the application",
            ));
        }
        if !pairing
            .protocol
            .grants(&pairing.device_record(cert)?)
            .allows(access::LAUNCH)
        {
            return Err(Failure::Forbidden(
                "The paired client cannot terminate applications",
            ));
        }
        if !client.current(pairing)? {
            return Err(Failure::StreamTargetUnavailable(
                "The selected application policy changed before cancellation",
            ));
        }
        Ok(())
    }

    pub(super) fn close_selected(
        &self,
        pairing: &Pairing,
        cert: &[u8],
        client: &client::Client,
        target: Target,
        request_context: &client::hooks::RequestContext,
    ) -> Result<(), Failure> {
        let mut event = client::hooks::Observation::begin(
            pairing,
            request_context,
            protocol::operations::CANCEL,
            true,
        );
        let hooks = pairing.protocol.hooks.enabled();
        let result = (|| {
            if hooks {
                event.verified(cert, pairing.connected(cert));
                event.check(Stage::BeforeCancel, target.app)?;
            }
            pairing.authorize_launch(cert, || {
                self.cancel_permission(pairing, cert, client)?;
                self.close_verified(pairing, certificate_id(cert), &target)
            })
        })();
        if hooks {
            event.finish(
                Stage::AfterCancel,
                match &result {
                    Ok(()) | Err(Failure::Terminated(_)) => Outcome::Completed,
                    Err(Failure::Deny(..) | Failure::Forbidden(_)) => Outcome::Denied,
                    Err(_) => Outcome::Failed,
                },
            );
        }
        result
    }

    // The stream registration lock covers the post-hook recheck, any
    // confirmation, and dispatch to the original game or remote channels.
    fn close_verified(
        &self,
        pairing: &Pairing,
        owner: [u8; 32],
        target: &Target,
    ) -> Result<(), Failure> {
        {
            let slot = self.lock();
            if let Some(control @ (Control::DisconnectInput | Control::DisconnectMonitor)) =
                target.control
            {
                let current = self.remote_generations(owner, control);
                if current
                    .iter()
                    .any(|g| !target.channels.iter().any(|original| original.ptr_eq(g)))
                {
                    return Err(stale());
                }
                self.stop_remote(owner, control);
                return Ok(());
            }
            let paused = self.paused();
            let current = Target::capture(self, slot.as_ref(), paused.as_ref());
            if !target.matches(&current) {
                return Err(stale());
            }
            let game_owner = paused
                .as_ref()
                .map(|p| p.owner)
                .unwrap_or_else(|| slot.as_ref().map(|l| l.owner));
            if let Some(next) = &target.replacement {
                // Recheck the exact catalog identity after both the launch
                // and cancellation hooks have returned.
                if self.inventory().any()
                    || self.console_busy()
                    || self.stopping.load(Ordering::Acquire)
                {
                    return Err(stale());
                }
                let replacement = if next.id == 1 {
                    None
                } else {
                    Some(
                        library::find_app(pairing, next.id)?
                            .filter(|app| app.monitor_overrides.is_none() && app.entry() == *next)
                            .ok_or_else(stale)?,
                    )
                };
                let settings = pairing.config.snapshot()?;
                // A known invalid preparation must leave the current game
                // usable, even when replacement confirmation is disabled.
                library::launch_prep(&settings.value, replacement.as_ref())?;
                #[cfg(target_os = "macos")]
                display_request::macos_output(
                    &settings.value,
                    replacement.as_ref().map(|app| &app.display),
                    replacement
                        .as_ref()
                        .is_some_and(|app| app.compatibility.virtual_display),
                )?;
                let require_confirmation = settings
                    .value
                    .option("remote_monitor_confirm_app_replacement")
                    != Some(&serde_json::Value::Bool(false));
                if require_confirmation
                    && !self.remote.confirm(
                        owner,
                        target.generation.as_ref().ok_or_else(stale)?,
                        Some(next),
                    )
                {
                    return Err(Failure::Terminated(
                        "Launch this app again within 60 seconds to replace the running application.",
                    ));
                }
            } else if game_owner != Some(owner) {
                if target.control == Some(Control::Terminate) {
                    let direct = pairing
                        .config
                        .snapshot()?
                        .value
                        .option("remote_monitor_terminate_on_first_request")
                        == Some(&serde_json::Value::Bool(true));
                    if !direct
                        && !self.remote.confirm(
                            owner,
                            target.generation.as_ref().ok_or_else(stale)?,
                            None,
                        )
                    {
                        return Err(Failure::Terminated(
                            "Launch Terminate again within 60 seconds to close the active application.",
                        ));
                    }
                } else if self.inventory().any() {
                    return Err(Failure::Forbidden(
                        "Only the game owner can cancel while remote sessions are active",
                    ));
                }
            }
        }
        self.cancel_generation(Some(target), target.app)
    }

    #[cfg(test)]
    pub(super) fn cancel_paired(&self, expected_app: Option<u32>) -> Result<(), Failure> {
        self.cancel_generation(None, expected_app)
    }

    fn cancel_generation(
        &self,
        target: Option<&Target>,
        expected_app: Option<u32>,
    ) -> Result<(), Failure> {
        let mut slot = self.lock();
        let mut paused = self.paused();
        let current = Target::capture(self, slot.as_ref(), paused.as_ref());
        if target.is_some_and(|t| !t.matches(&current))
            || expected_app.is_some_and(|id| {
                current.app != Some(id)
                    || slot
                        .as_ref()
                        .is_some_and(|active| active.app.as_ref().map_or(1, |a| a.id) != id)
            })
        {
            return Err(stale());
        }
        let game = paused.take();
        drop(paused);
        for channel in self.additional() {
            let mut guest = channel.lock();
            if !guest
                .as_ref()
                .is_some_and(|l| l.extension.as_ref().is_some_and(|s| s.remote.is_some()))
            {
                cancel_launch(&mut guest);
            }
        }
        let Some(generation) = cancel_launch(&mut slot) else {
            drop(slot);
            drop(game);
            return Ok(());
        };
        let (slot, wait) = self
            .retired
            .wait_timeout_while(slot, vibeshine::plugin_cleanup::CLEANUP_GRACE, |slot| {
                slot.as_ref()
                    .is_some_and(|launch| Arc::ptr_eq(&launch.cancelled, &generation))
            })
            .unwrap_or_else(|error| error.into_inner());
        drop(slot);
        drop(game);
        if wait.timed_out() {
            let _ = self.logger.log_warning(
                "Moonlight session is still retiring",
                "A media provider is releasing the previous session's resources",
                "The cancelled session is closed. Its conflicting resources remain reserved until released.",
            );
        }
        Ok(())
    }
}

#[test]
fn closing_an_old_generation_cannot_cancel_a_new_launch_of_the_same_app() {
    let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
    let (sessions, _) = super::tests::sessions_fixture();
    let start = || {
        super::tests::reserve_desktop(&sessions, &pairing)
            .unwrap_or_else(|_| panic!("reserve"))
            .sent()
    };
    start();
    let original = Target::capture(&sessions, sessions.lock().as_ref(), None);
    assert_eq!(original.app, Some(1));
    assert!(sessions.cancel_paired(Some(1)).is_ok());
    start();
    assert!(matches!(
        sessions.cancel_generation(Some(&original), Some(1)),
        Err(Failure::StreamTargetUnavailable(_))
    ));
    assert!(sessions.lock().is_some());
    assert!(sessions.cancel_paired(Some(1)).is_ok());
}

#[cfg(target_os = "macos")]
#[test]
fn private_monitor_request_cannot_replace_the_physical_desktop() {
    let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
    let (sessions, _) = super::tests::sessions_fixture();
    super::tests::reserve_desktop(&sessions, &pairing)
        .unwrap_or_else(|_| panic!("desktop reservation failed"))
        .sent();
    let desktop = sessions.connect_fixture();
    assert!(!desktop.reused_display);
    let cert = b"paired fixture certificate";
    let owner = certificate_id(cert);
    let monitor = vibeshine_remote_sessions::Control::Monitor.id().to_string();
    assert!(matches!(
        super::tests::reserve_desktop_with(&sessions, &pairing, &[("appid", &monitor)]),
        Err(Failure::StreamTargetUnavailable(_))
    ));
    assert!(!sessions.inventory().has_monitor(owner));
    assert!(sessions.connected(cert).is_some());
    desktop.pause();
    assert!(sessions.cancel_paired(Some(1)).is_ok());
}

#[cfg(not(target_os = "macos"))]
#[test]
fn disconnect_follows_the_same_monitor_into_pause_but_never_a_new_transport() {
    let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
    let (sessions, _) = super::tests::sessions_fixture();
    let cert = b"paired fixture certificate";
    let owner = certificate_id(cert);
    let start = || {
        super::tests::reserve_desktop_with(
            &sessions,
            &pairing,
            &[(
                "appid",
                &vibeshine_remote_sessions::Control::Monitor.id().to_string(),
            )],
        )
        .unwrap_or_else(|_| panic!("monitor reservation failed"))
        .sent();
        sessions.connect_fixture()
    };
    let capture = || {
        let mut target = Target::capture(&sessions, None, None);
        target
            .bind_control(
                &sessions,
                owner,
                pairing
                    .protocol
                    .buttons
                    .button(Control::DisconnectMonitor)
                    .unwrap(),
                None,
            )
            .unwrap_or_else(|_| panic!("target"));
        target
    };
    let close = |target| {
        let client = pairing
            .request_client(Some(cert), "/launch", |_| None)
            .unwrap();
        sessions.close_selected(
            &pairing,
            cert,
            &client,
            target,
            &crate::client::hooks::RequestContext::new(),
        )
    };
    let first = start();
    let disconnect = capture();
    first.pause();
    assert!(close(disconnect).is_ok());
    assert!(!sessions.inventory().has_monitor(owner));

    let second = start();
    let stale = capture();
    second.pause();
    let third = start();
    assert!(matches!(
        close(stale),
        Err(Failure::StreamTargetUnavailable(_))
    ));
    assert!(sessions.connected(cert).is_some());
    third.pause();
    assert!(close(capture()).is_ok());
}
