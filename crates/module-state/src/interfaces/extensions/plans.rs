//! Signed plans are authorized independently of ordinary service calls.
//! The operator's hook membership determines which channels may be offered.
use super::{HookConfig, Mode, Run, SessionInterfaces};
use crate::{
    Error,
    interfaces::{Backend, Provider},
    permissions::ActivationGate,
};
use serde::Deserialize;
use std::sync::Arc;
use vibeshine_sdk::session::{
    FRAME_PLAN, StreamInfo,
    processing::{AUDIO_PLAN, GAMEPAD_PLAN, INPUT_PLAN, LAUNCH_PLAN},
};

const PLAN_CHANNELS: [(&str, &str); 5] = [
    (FRAME_PLAN.name(), "frame_plan"),
    (AUDIO_PLAN.name(), "audio_plan"),
    (INPUT_PLAN.name(), "input_plan"),
    (GAMEPAD_PLAN.name(), "gamepad_plan"),
    (LAUNCH_PLAN.name(), "launch_plan"),
];

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProcessingScope {
    applications: Option<Vec<u32>>,
    gamepad_slots: Option<u16>,
}

impl ProcessingScope {
    // The graph digest binds the entire policy. Also show the concrete
    // targets in the operator's existing approval dialog and CLI review.
    pub(crate) fn describe(&self, role: &mut String, channels: &[&str]) {
        if !channels.iter().any(|name| *name != "frame_plan") {
            return;
        }
        let apps = match self.applications.as_deref() {
            None => "all authorized".into(),
            Some([]) => "none".into(),
            Some(ids) if ids.len() <= 16 => format!("{ids:?}"),
            Some(ids) => format!("{:?} and {} more in graph", &ids[..16], ids.len() - 16),
        };
        role.push_str(&format!(" · processing apps {apps}"));
        if channels.contains(&"gamepad_plan") {
            let slots = match self.gamepad_slots.unwrap_or(u16::MAX) {
                0 => "none".into(),
                u16::MAX => "all authorized".into(),
                mask => {
                    let slots: Vec<_> = (0..16).filter(|i| mask & (1 << i) != 0).collect();
                    format!("{slots:?}")
                }
            };
            role.push_str(&format!(" · local gamepad slots {slots}"));
        }
    }

    fn slots(&self, app_id: u32) -> Option<u16> {
        self.applications
            .as_ref()
            .is_none_or(|ids| ids.contains(&app_id))
            .then_some(self.gamepad_slots.unwrap_or(u16::MAX))
    }

    pub(super) fn permits(&self, channel: &str, run: &Run) -> bool {
        // Frame plans retain their original payload and independent scope.
        if channel == "frame_plan" {
            return true;
        }
        run.mode == Mode::Broadcast
            && serde_json::from_str::<StreamInfo>(&run.payload)
                .ok()
                .and_then(|info| self.slots(info.app_id))
                .is_some_and(|mask| channel != "gamepad_plan" || mask != 0)
    }
}

impl HookConfig {
    pub(super) fn plan_channel(&self) -> Option<&'static str> {
        PLAN_CHANNELS
            .iter()
            .find_map(|&(hook, channel)| (hook == self.name).then_some(channel))
    }

    /// Shared by operator review and activation. A layer can replace the
    /// result only when it wraps this participant's specific operation.
    pub(crate) fn plan_channels<'a>(
        hooks: impl IntoIterator<Item = &'a Self>,
        id: &str,
        major: u16,
        operations: Option<&[String]>,
    ) -> Vec<&'static str> {
        hooks
            .into_iter()
            .filter(|hook| {
                hook.participants.iter().any(|p| {
                    p.interface == id
                        && p.major == major
                        && operations.is_none_or(|ops| ops.contains(&p.operation))
                })
            })
            .filter_map(Self::plan_channel)
            .collect()
    }
}

/// Validity of one signed plan's original provider and every applicable layer.
/// Reapproval never renews an existing lease.
#[derive(Clone)]
pub struct PlanLease(Arc<[ActivationGate]>);

impl PlanLease {
    /// Lock-free validity check for the media path. No worker or database call.
    pub fn active(&self) -> bool {
        self.0.iter().all(ActivationGate::active)
    }
}

impl Provider {
    pub(in crate::interfaces) fn plan_lease(
        &self,
        operation: &str,
        channel: &str,
    ) -> Option<PlanLease> {
        let Backend::Signed(endpoint) = &self.endpoint else {
            return None;
        };
        let mut gates = vec![endpoint.activation.as_ref()?.user_gate(channel)?];
        for layer in &self.layers {
            if layer.operations.iter().any(|op| op == operation) {
                let activation = layer.endpoint.as_ref()?.activation.as_ref()?;
                gates.push(activation.user_gate(channel)?);
            }
        }
        let lease = PlanLease(gates.into());
        lease.active().then_some(lease)
    }
}

impl SessionInterfaces {
    pub(in crate::interfaces) fn plan_channels(
        &self,
        id: &str,
        major: u16,
        operations: Option<&[String]>,
    ) -> Vec<&'static str> {
        HookConfig::plan_channels(self.routes.extensions.hooks.values(), id, major, operations)
    }

    pub(crate) fn set_processing_scope(&mut self, scope: ProcessingScope) -> Result<(), Error> {
        self.configuring()?.extensions.processing = scope;
        Ok(())
    }

    /// Application scope for audio, input, gamepad and launch plans.
    /// None excludes this application. A zero mask disables only gamepads.
    pub fn processing_slots(&self, app_id: u32) -> Option<u16> {
        self.routes.extensions.processing.slots(app_id)
    }

    /// Resolve the exact participant identified by a broker answer. The
    /// immutable registry keeps these endpoints fixed for the whole session.
    pub fn plan_lease(
        &self,
        hook: &str,
        interface: &str,
        major: u16,
        operation: &str,
    ) -> Option<PlanLease> {
        let config = self.routes.extensions.hooks.get(hook)?;
        let channel = config.plan_channel()?;
        let target = config
            .participants
            .iter()
            .find(|p| p.interface == interface && p.major == major && p.operation == operation)?;
        let grants = self.hook_grants(hook)?;
        let builtin = self.scoped_builtin("moonlight", &grants, None).ok()?;
        let access = builtin.access();
        let provider = access
            .provider(&target.requirement(), Some(operation))
            .ok()?;
        provider.plan_lease(operation, channel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interfaces::{Participant, WorkerAccount};

    #[test]
    fn offered_channels_match_exact_provider_and_layer_operations() {
        let mut registry = SessionInterfaces::new(WorkerAccount::for_test()).unwrap();
        let hooks = PLAN_CHANNELS
            .into_iter()
            .chain([("session.custom.v1", "custom")])
            .map(|(name, operation)| HookConfig {
                name: name.into(),
                participants: vec![Participant {
                    interface: "test.mix".into(),
                    major: 3,
                    min_minor: 0,
                    operation: format!("provide_{operation}"),
                }],
                timeout_ms: 100,
            })
            .collect::<Vec<_>>();
        let mut offered = HookConfig::plan_channels(&hooks, "test.mix", 3, None);
        offered.sort_unstable();
        assert_eq!(
            offered,
            [
                "audio_plan",
                "frame_plan",
                "gamepad_plan",
                "input_plan",
                "launch_plan"
            ]
        );
        for hook in hooks {
            registry.register_hook(hook).unwrap();
        }
        let mut live = registry.plan_channels("test.mix", 3, None);
        live.sort_unstable();
        assert_eq!(live, offered);
        for channel in offered {
            let operations = [format!("provide_{channel}")];
            assert_eq!(
                registry.plan_channels("test.mix", 3, Some(&operations)),
                [channel]
            );
        }
        for (id, major, operations) in [
            ("test.other", 3, None),
            ("test.mix", 2, None),
            ("test.mix", 3, Some(&["provide_custom".into()][..])),
        ] {
            assert!(registry.plan_channels(id, major, operations).is_empty());
        }
    }

    #[test]
    fn application_and_slot_restrictions_are_independent_and_exclude_frame_plans() {
        use serde_json::json;
        let mut registry = SessionInterfaces::new(WorkerAccount::for_test()).unwrap();
        assert_eq!(registry.processing_slots(41), Some(u16::MAX));
        let scope = |json| serde_json::from_value::<ProcessingScope>(json);
        assert!(scope(json!({"application": [41]})).is_err());
        assert!(scope(json!({"gamepad_slots":65536})).is_err());
        registry
            .set_processing_scope(scope(json!({"applications":[41],"gamepad_slots":5})).unwrap())
            .unwrap();
        assert_eq!(registry.processing_slots(41), Some(5));
        assert_eq!(registry.processing_slots(43), None);
        let mut run = Run {
            mode: Mode::Broadcast,
            payload: json!({
                "session_id":1,"generation":2,"resuming":false,"app_id":41,
                "width":1280,"height":720,"fps":60,"bitrate_bps":2000000,
                "codec":"H264","bit_depth":"Eight","chroma":"Yuv420",
                "hdr_requested":false,"audio":true,"audio_duration_ms":5,
                "controller":true,"haptics_pcm":false
            })
            .to_string(),
        };
        let disabled = scope(json!({"applications":[]})).unwrap();
        let no_pads = scope(json!({"gamepad_slots":0})).unwrap();
        for channel in ["audio_plan", "input_plan", "gamepad_plan", "launch_plan"] {
            assert!(!disabled.permits(channel, &run));
            assert_eq!(no_pads.permits(channel, &run), channel != "gamepad_plan");
            assert!(registry.routes.extensions.processing.permits(channel, &run));
        }
        run.mode = Mode::Chain;
        assert!(!no_pads.permits("launch_plan", &run));
        run.mode = Mode::Broadcast;
        run.payload = "{}".into();
        assert!(!no_pads.permits("input_plan", &run));
        assert!(disabled.permits("frame_plan", &run));
    }
}
