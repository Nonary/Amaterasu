//! Use the display engine's identity checks, OS reservations and restoration.
//! Never substitute another output or silently accept a refresh fallback.
use super::fail;
use crate::Error;
use serde::{Deserialize, Serialize};
use vibeshine_display_engine::Mode;
use vibeshine_sdk::{interfaces::InterfaceError, lifecycle::ProviderContext, outcome::Decision};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Output {
    #[cfg(target_os = "linux")]
    card: u32,
    #[cfg(target_os = "linux")]
    connector: u32,
    #[cfg(windows)]
    device_name: String,
    #[cfg(windows)]
    monitor_interface: String,
    /// Require a separate, explicit operator choice to change modes.
    #[cfg(windows)]
    #[serde(default)]
    allow_temporary_mode: bool,
    width: u32,
    height: u32,
    refresh_millihz: u32,
}

impl Output {
    pub(super) fn validate(&self) -> Result<(), Error> {
        if self.width == 0 || self.height == 0 || self.refresh_millihz == 0 {
            return Err("display mode must specify positive dimensions and refresh".into());
        }
        #[cfg(windows)]
        for value in [&self.device_name, &self.monitor_interface] {
            if value.trim().is_empty() || value.len() > 1024 || value.chars().any(char::is_control)
            {
                return Err("display requires a device name and a monitor interface".into());
            }
        }
        Ok(())
    }

    pub(super) fn prepare(
        &self,
        ctx: &ProviderContext,
        cancelled: &dyn Fn() -> bool,
        decision: &mut Decision,
    ) -> Result<(), InterfaceError> {
        let mode = Mode {
            width: self.width,
            height: self.height,
            refresh_millihz: self.refresh_millihz,
        };
        #[cfg(target_os = "linux")]
        let report = {
            use vibeshine_display_engine::linux::{Request, prepare_monitor};
            prepare_monitor(
                Request {
                    card: Some(self.card),
                    connector: self.connector,
                    mode,
                },
                None,
                ctx.logger().clone(),
                cancelled,
            )
        };
        #[cfg(windows)]
        let report = {
            use vibeshine_display_engine::windows::{Request, prepare};
            prepare(
                Request {
                    device_name: self.device_name.clone(),
                    expected_monitor_interface: Some(self.monitor_interface.clone()),
                    mode,
                    allow_temporary_mode: self.allow_temporary_mode,
                },
                ctx.logger().clone(),
                cancelled,
            )
        };

        *decision = report.decision;
        let session = report.result.map_err(|_| InterfaceError::ProviderFailed)?;
        #[cfg(target_os = "linux")]
        let matches = session.owned_extension() && !session.used_refresh_fallback();
        #[cfg(windows)]
        let matches = !session.used_mode_fallback();
        if !matches {
            return Err(fail(
                ctx,
                decision,
                "The display engine could not confirm the assigned output and mode",
            ));
        }
        ctx.defer_cleanup(move || {
            drop(session);
            Ok(())
        });
        Ok(())
    }
}

#[cfg(windows)]
pub(super) fn active() -> Result<Vec<Output>, Error> {
    Ok(
        vibeshine_display_engine::windows::active_monitor_bindings()?
            .into_iter()
            .map(|(desktop, monitor_interface)| Output {
                device_name: desktop.device_name,
                monitor_interface,
                width: desktop.mode.width,
                height: desktop.mode.height,
                refresh_millihz: desktop.mode.refresh_millihz,
                allow_temporary_mode: false,
            })
            .collect(),
    )
}
