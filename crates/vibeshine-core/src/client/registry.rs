//! Wire bindings come from the graph the operator chose to install.
//! A selector is a preference. It never changes grants or identifies a peer.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Default,
    Dialect,
    Extension,
    System,
}

impl Adapter {
    #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
    pub(crate) fn session_menu(&self) -> Option<&Installed> {
        self.system.as_deref()
    }

    pub(super) fn installed(&self) -> impl Iterator<Item = &Arc<Installed>> {
        self.primary
            .iter()
            .chain(&self.dialects)
            .chain(&self.addons)
            .chain(&self.system)
    }

    pub(super) fn install(&mut self, provider: Installed) -> Result<(), Error> {
        let m = &provider.manifest;
        if (provider.role == Role::System) != m.sessions.is_some()
            || (provider.role == Role::System && self.system.is_some())
        {
            return Err("Only one operator-selected menu may bind session actions".into());
        }
        if provider.role != Role::Default
            && (m.bindings.shortcuts.is_some()
                || m.bindings.transitions.is_some()
                || m.bindings.pairing.is_some()
                || m.bindings.discovery.is_some()
                || m.invitation_proof.is_some()
                || m.console.links.is_some()
                || m.console.invitation_title.is_some()
                || m.console.applications
                || m.console.devices
                || m.console.launch
                || m.console.reorder
                || !m.device.exports.is_empty())
        {
            return Err(
                "Only the default protocol may bind host settings, commands, links or exported fields"
                    .into(),
            );
        }
        if (m.viewer.is_some() || m.cancel_app_key.is_some())
            && !matches!(provider.role, Role::Default | Role::Dialect)
        {
            return Err("Only a protocol may bind a viewer or cancellation request".into());
        }
        if (provider.role == Role::Dialect) != !m.selectors.is_empty()
            || (provider.role == Role::Extension
                && (!m.remember_on.is_empty()
                    || m.target_key.is_some()
                    || m.display_key.is_some()
                    || m.routes.iter().any(|r| {
                        matches!(
                            r.source,
                            sdk::Source::Negotiated { .. }
                                | sdk::Source::Interval { .. }
                                | sdk::Source::FrameSent
                        ) || matches!(r.target, sdk::Target::Adjust(_) | sdk::Target::LiveStreams)
                    })))
            || (provider.role == Role::System
                && (m.bindings.disable_when.is_some()
                    || m.routes.iter().any(|r| {
                        matches!(r.target, sdk::Target::Adjust(_) | sdk::Target::LiveStreams)
                            || matches!(
                                r.source,
                                sdk::Source::Negotiated { .. }
                                    | sdk::Source::Interval { .. }
                                    | sdk::Source::FrameSent
                            )
                    })))
            || provider.role != Role::Default
                && m.routes
                    .iter()
                    .any(|r| matches!(r.target, sdk::Target::ConfiguredShortcut))
        {
            return Err(
                "A dialect requires explicit selectors and only a protocol may bind launch fields"
                    .into(),
            );
        }
        let mut announcements = std::collections::BTreeSet::new();
        if self
            .installed()
            .flat_map(|p| &p.manifest.announcements)
            .chain(&m.announcements)
            .any(|(name, _)| {
                !announcements.insert(name.to_ascii_lowercase()) || announcements.len() > 64
            })
        {
            return Err("Conflicting or excessive client advertisements".into());
        }
        let overlaps = |proof: &Option<sdk::InvitationProof>, query: &[String]| {
            proof
                .as_ref()
                .is_some_and(|k| query.iter().any(|q| q.eq_ignore_ascii_case(&k.field)))
        };
        let ambiguous_binding = |a: &sdk::Manifest, b: &sdk::Manifest| {
            a.viewer.as_ref().is_some_and(|binding| {
                b.query.contains(&binding.field) && b.viewer.as_ref() != Some(binding)
            }) || a
                .cancel_app_key
                .as_ref()
                .is_some_and(|key| b.query.contains(key) && b.cancel_app_key.as_ref() != Some(key))
        };
        if self.installed().any(|p| {
            p.owner == provider.owner
                || ambiguous_binding(&p.manifest, m)
                || ambiguous_binding(m, &p.manifest)
                || p.id == provider.id
                || overlaps(&p.manifest.invitation_proof, &m.query)
                || overlaps(&m.invitation_proof, &p.manifest.query)
                || m.target_key
                    .as_ref()
                    .is_some_and(|k| Some(k) == p.manifest.display_key.as_ref())
                || m.display_key
                    .as_ref()
                    .is_some_and(|k| Some(k) == p.manifest.target_key.as_ref())
                || p.manifest.routes.iter().any(|r| {
                    provider.manifest.routes.iter().any(|n| {
                        // Two independently selected protocols can speak the
                        // same wire operation. A partial template overlap or an
                        // add-on intercepting an existing path is ambiguous.
                        !matches!(
                            (&n.source, &r.source),
                            (
                                sdk::Source::Negotiated { .. },
                                sdk::Source::Negotiated { .. }
                            ) | (sdk::Source::Interval { .. }, sdk::Source::Interval { .. })
                                | (sdk::Source::FrameSent, sdk::Source::FrameSent)
                        ) && n.source.overlaps(&r.source)
                            && !(matches!(p.role, Role::Default | Role::Dialect)
                                && matches!(provider.role, Role::Default | Role::Dialect)
                                && n.source.path().is_some()
                                && n.source == r.source)
                    })
                })
        }) {
            return Err("Conflicting provider identity, private query field or route".into());
        }
        let provider = Arc::new(provider);
        self.hooks.subscribe(&provider);
        match provider.role {
            Role::Default => self.primary = Some(provider),
            Role::System => {
                Arc::make_mut(&mut self.buttons).active = provider
                    .manifest
                    .sessions
                    .clone()
                    .ok_or("Missing session bindings")?;
                self.system = Some(provider);
            }
            Role::Dialect => self.dialects.push(provider),
            Role::Extension => self.addons.push(provider),
        }
        Ok(())
    }

    pub(crate) fn announcements(&self) -> Vec<(String, String)> {
        self.installed()
            .filter(|p| !p.manifest.announcements.is_empty())
            .filter(|p| match p.settings() {
                Ok(s) => s.enabled,
                Err(_) => {
                    let _ = p.logger.log_warning(
                        "Client announcement omitted",
                        "Provider settings are unavailable",
                        "The host publishes server information without this provider's metadata",
                    );
                    false
                }
            })
            .flat_map(|p| p.manifest.announcements.iter().cloned())
            .collect()
    }

    pub(crate) fn required_identifier(&self, name: &str) -> bool {
        self.installed()
            .any(|p| p.manifest.target_key.as_deref() == Some(name))
    }

    #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
    pub(crate) fn cancel_app_keys(&self) -> impl Iterator<Item = &str> {
        self.installed()
            .filter_map(|p| p.manifest.cancel_app_key.as_deref())
    }

    pub(crate) fn viewer_identifier(&self, name: &str) -> bool {
        self.installed()
            .any(|p| p.manifest.viewer.as_ref().is_some_and(|v| v.field == name))
    }

    // Role is an explicit constraint on what the host may do. A stale
    // remembered dialect, an unavailable callback or a second selector
    // cannot turn a spectator request into a launch. No other protocol
    // receives this field unless it registered the same binding.
    pub(super) fn participation<'a>(
        &self,
        field: impl Fn(&str) -> Option<&'a str>,
    ) -> Participation {
        let mut supplied = None;
        let mut role = Participation::Ordinary;
        for binding in self.installed().filter_map(|p| p.manifest.viewer.as_ref()) {
            let Some(value) = field(&binding.field) else {
                continue;
            };
            if supplied.is_some_and(|name| name != &binding.field) {
                return Participation::Invalid;
            }
            supplied = Some(&binding.field);
            role = if value == binding.view_only {
                Participation::ViewOnly
            } else if value == binding.ordinary {
                Participation::Ordinary
            } else {
                return Participation::Invalid;
            };
        }
        role
    }

    pub(crate) fn display_identifier(&self, name: &str) -> bool {
        self.installed()
            .any(|p| p.manifest.display_key.as_deref() == Some(name))
    }

    pub(crate) fn system_identifier(&self) -> Option<&str> {
        self.system.as_ref()?.manifest.target_key.as_deref()
    }

    pub(crate) fn display_keys<'a>(
        &'a self,
        profile: &'a Profile,
    ) -> impl Iterator<Item = &'a str> {
        profile
            .provider
            .iter()
            .filter(|_| profile.active)
            .chain(&self.system)
            .filter_map(|p| p.manifest.display_key.as_deref())
    }

    pub(crate) fn protocol_identifier(&self, name: &str) -> bool {
        self.primary
            .iter()
            .chain(&self.dialects)
            .any(|p| p.manifest.target_key.as_deref() == Some(name))
    }

    pub(super) fn select<'a>(
        &self,
        field: impl Fn(&str) -> Option<&'a str>,
        remembered: Option<&[u8]>,
    ) -> Option<&Arc<Installed>> {
        // A fresh explicit selection outranks a paired device's last successful
        // choice. Ties follow installation order. Do not call every worker just
        // to probe a request, or forward one provider's inputs to another.
        self.dialects
            .iter()
            .find(|p| {
                p.manifest.selectors.iter().any(|s| {
                    field(&s.field).is_some_and(|v| {
                        !v.is_empty() && s.value.as_deref().is_none_or(|expected| expected == v)
                    })
                })
            })
            .or_else(|| {
                self.dialects
                    .iter()
                    .find(|p| Some(p.owner.as_bytes()) == remembered)
            })
            .or(self.primary.as_ref())
    }
}
