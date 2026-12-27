//! Provider selection happens once on the pairing builder. Neither the map
//! nor any of the ownership checks enter the stream callback stack.
use crate::windows_providers::{Conflict, Provider, Resource};
use crate::{Error, Pairing};
use std::{collections::BTreeMap, sync::Arc};
use vibeshine_sdk::{interfaces::Requirement, session::StreamHooks};

const UNNAMED: &str = "<legacy>";

#[cfg(windows)]
struct UnboundDesktop;
#[cfg(windows)]
impl StreamHooks for UnboundDesktop {}

impl Pairing {
    /// Selected native provider identities for this host. Ordinary hooks
    /// remain composable and have no exclusive entries here.
    pub fn windows_provider_owners(&self) -> &BTreeMap<Resource, &'static str> {
        &self.windows_owners
    }

    /// Options belong to the launch owner and are installed with its group.
    /// Per-client factories always supply their own worker identity.
    #[cfg(windows)]
    pub fn register_windows_providers_with_options(
        &mut self,
        owner: &'static str,
        providers: impl IntoIterator<Item = Provider>,
        options: vibeshine_sdk::application::windows::DesktopLaunchOptions,
    ) -> Result<(), Error> {
        use vibeshine_sdk::application::windows::DesktopProfile;

        let providers: Vec<_> = providers.into_iter().collect();
        let claims = |resource| providers.iter().any(|p| p.resources().contains(&resource));
        if !claims(Resource::DesktopLaunch)
            || (claims(Resource::ClientDesktop) && options.profile != DesktopProfile::Interactive)
        {
            let reason = "Launch options require a matching desktop launch provider and identity";
            let _ = self.protocol.logger.log_warning(
                "Desktop provider registration failed",
                reason,
                "The previous desktop configuration remains active.",
            );
            return Err(reason.into());
        }
        self.register_windows_providers(owner, providers)?;
        self.extensions.launch_options = options;
        Ok(())
    }

    /// Install a group atomically. Only a trusted loader may supply the module
    /// ID. On conflict the caller can still use the original configuration.
    pub fn register_windows_providers(
        &mut self,
        owner: &'static str,
        providers: impl IntoIterator<Item = Provider>,
    ) -> Result<(), Error> {
        let providers: Vec<_> = providers.into_iter().collect();
        let mut owners = self.windows_owners.clone();
        let result = (|| -> Result<(), Error> {
            Requirement::new(owner, 1, 0).validate()?;
            if providers.is_empty() {
                return Err("Empty desktop provider registration".into());
            }
            for provider in &providers {
                for &resource in provider.resources() {
                    if let Some(selected) = owners.insert(resource, owner) {
                        return Err(Conflict {
                            resource,
                            selected,
                            requested: owner,
                        }
                        .into());
                    }
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            let _ = self.protocol.logger.log_warning(
                "Desktop provider registration failed",
                &error.to_string(),
                "No providers from this registration were installed. Existing desktop routes are unchanged.",
            );
            return Err(error);
        }
        self.windows_owners = owners;
        let ext = &mut self.extensions;
        for provider in providers {
            match provider {
                Provider::Gamepads {
                    hooks,
                    game_environment,
                } => {
                    ext.gamepads = Some(hooks);
                    ext.gamepad_environment = game_environment;
                }
                #[cfg(windows)]
                Provider::DesktopLaunch(launch) => ext.desktop_launch = Some(launch),
                #[cfg(windows)]
                Provider::JobLimiter(limiter) => ext.job_limiter = Some(limiter),
                #[cfg(windows)]
                Provider::Managed { launch, desktops } => {
                    ext.desktop_launch = Some(launch);
                    ext.desktops = Some(desktops);
                    // A connection without a verified desktop must never fall
                    // back to the global VHF provider. for_connection replaces
                    // this guard only in the paired connection's clone.
                    ext.gamepads = Some(Arc::new(UnboundDesktop));
                }
            }
        }
        Ok(())
    }

    // Existing embedders cannot return a conflict from their builder calls.
    // Preserve their original precedence, but never displace a named binding.
    fn legacy_registration(&mut self, resources: &[Resource]) -> bool {
        // A managed desktop must never inherit a named launch policy. The
        // two legacy setters together form a single implicit launch binding.
        for &resource in resources {
            if let Some(&selected) = self.windows_owners.get(&resource)
                && selected != UNNAMED
            {
                let _ = self.protocol.logger.log_warning(
                    "Conflicting desktop providers",
                    &format!("{} already selected for {}", selected, resource.name()),
                    "The selected provider remains active. The legacy registration was skipped",
                );
                return false;
            }
        }
        for &resource in resources {
            if self.windows_owners.insert(resource, UNNAMED).is_none() {
                continue;
            }
            #[cfg(windows)]
            if resource == Resource::DesktopLaunch
                && (resources.contains(&Resource::ClientDesktop)
                    || self.extensions.desktop_launch.is_none())
            {
                continue;
            }
            let _ = self.protocol.logger.log_warning(
                "Conflicting desktop providers",
                &format!("Two unnamed providers registered for {}", resource.name()),
                "The legacy desktop provider selection rules still apply",
            );
        }
        true
    }

    /// Replace the Windows controller backend for this host, including early
    /// attachment. Only input and feedback hooks are used. Settings are static
    /// and limited to direct game launches with controller access.
    /// Prefer register_windows_providers for atomic installation.
    pub fn with_windows_gamepad_hooks(
        mut self,
        hooks: impl StreamHooks,
        game_environment: &'static [(&'static str, &'static str)],
    ) -> Self {
        if self.legacy_registration(&[Resource::Gamepads]) {
            self.extensions.gamepads = Some(Arc::new(hooks));
            self.extensions.gamepad_environment = game_environment;
        }
        self
    }

    /// Supply the per-job limiter for interactive desktop launches.
    #[cfg(windows)]
    pub fn with_windows_job_limiter(mut self, limiter: super::JobLimiter) -> Self {
        if self.legacy_registration(&[Resource::JobLimiter]) {
            self.extensions.job_limiter = Some(limiter);
        }
        self
    }

    /// Bind a worker, preparation, controllers and limiter to a verified pairing.
    /// Use Provider::Managed to register the launch policy atomically.
    #[cfg(windows)]
    pub fn with_windows_client_desktops(mut self, factory: super::ClientDesktopFactory) -> Self {
        if self.legacy_registration(Resource::MANAGED) {
            self.extensions.desktops = Some(factory);
        }
        self
    }

    /// Launch catalog commands under the interactive profile independently of pad grants.
    #[cfg(windows)]
    pub fn with_windows_desktop_launch(mut self, launch: super::DesktopLaunch) -> Self {
        if self.legacy_registration(&[Resource::DesktopLaunch]) {
            self.extensions.desktop_launch = Some(launch);
        }
        self
    }
}
