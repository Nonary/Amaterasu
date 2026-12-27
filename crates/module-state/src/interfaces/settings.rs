//! Host-owned methods attached to a live provider. They have no layer,
//! callback, caller-selected destination or general configuration endpoint.
use super::{Access, Backend, Provider};
use crate::settings::PeerSettings;
use vibeshine_sdk::{
    interfaces::{InterfaceError, ReportedCall, Requirement, worker::encode},
    outcome::{Completion, Decision},
    privileges::Level,
    settings::{PeerEdits, peer},
};
use vibeshine_sdk_security::SettingsTarget;

impl Access<'_> {
    fn permits_edit(
        &self,
        provider: &Provider,
        interface: &Requirement,
        operation: &str,
        edits: PeerEdits,
    ) -> bool {
        // Older worker formats do not have a reviewed field grant.
        if self.activation.is_none() && !self.caller.starts_with("builtin:") {
            return false;
        }
        let minimum = match &provider.endpoint {
            Backend::Builtin(_) => Level::User,
            Backend::Signed(target) => {
                let Some(a) = &target.activation else {
                    return false;
                };
                if !a.allows_worker("settings") {
                    return false;
                }
                a.mediator().grants().level()
            }
        };
        let minimum = if minimum == Level::User && self.routes.admin(interface, operation) {
            Level::Admin
        } else {
            minimum
        };
        let target = SettingsTarget {
            owner: &provider.owner,
            minimum,
            edits,
        };
        target
            .access()
            .is_some_and(|floor| self.permits_effect(interface, operation, floor))
            && self
                .authority()
                .permits_edit(self.caller, self.grants, interface, operation, target)
    }

    pub(super) fn visible_edits(
        &self,
        provider: &Provider,
        interface: &Requirement,
    ) -> Vec<String> {
        if !self.grants.iter().any(|g| {
            g.interface == interface.id
                && g.major == interface.major
                && peer::field(&g.operation).is_some()
        }) {
            return Vec::new();
        }
        provider.settings.as_ref().map_or_else(Vec::new, |target| {
            target.visible(|key, policy| {
                self.permits_edit(
                    provider,
                    interface,
                    &format!("{}{key}", peer::PREFIX),
                    policy,
                )
            })
        })
    }

    pub(super) fn edit_setting(
        &self,
        interface: &Requirement,
        operation: &str,
        payload: &str,
    ) -> ReportedCall<String> {
        let key = peer::field(operation).ok_or(InterfaceError::Denied)?;
        if !self.allowed(interface, Some(operation)) {
            return Err(InterfaceError::Denied);
        }
        let provider = self.provider(interface, None)?;
        let target: &PeerSettings = provider.settings.as_ref().ok_or(InterfaceError::Denied)?;
        if self.activation.is_some_and(|a| !a.refresh())
            || matches!(&provider.endpoint, Backend::Signed(endpoint) if !endpoint.activation.as_ref().is_some_and(|a| a.refresh()))
        {
            return Err(InterfaceError::Denied);
        }
        let change = serde_json::from_str(payload).map_err(|_| InterfaceError::InvalidPayload)?;
        let reply = target.edit(key, change, |policy| {
            self.request_deadline
                .is_none_or(|until| std::time::Instant::now() < until)
                && self.permits_edit(provider, interface, operation, policy)
        })?;
        Ok(Completion {
            result: Ok(encode(&reply)?),
            decision: Decision::fulfilled(),
        })
    }
}
