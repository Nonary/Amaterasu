//! Resolve signed endpoint contributions once per PLAY. The hot path
//! reads only bounded host data and atomic generation/grant liveness.
use super::Bindings;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
#[cfg(any(target_os = "linux", windows))]
use vibeshine_module_state::interfaces::PlanLease;
use vibeshine_sdk::session::processing::{AudioPlan, GamepadPlan, InputPlan, LaunchPlan};

#[derive(Clone)]
pub(crate) struct Leased<T> {
    value: T,
    generation: Arc<AtomicBool>,
    lease: Authority,
}
#[derive(Clone)]
enum Authority {
    #[cfg(any(target_os = "linux", windows))]
    Broker(PlanLease),
    #[cfg(test)]
    Fixture,
}

impl<T> Leased<T> {
    pub(crate) fn current(&self) -> Option<&T> {
        if !self.generation.load(Ordering::Acquire) {
            return None;
        }
        #[cfg(all(target_os = "macos", not(test)))]
        match self.lease {}
        #[cfg(any(target_os = "linux", windows, test))]
        match &self.lease {
            #[cfg(any(target_os = "linux", windows))]
            Authority::Broker(grant) => grant.active().then_some(&self.value),
            #[cfg(test)]
            Authority::Fixture => Some(&self.value),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(value: T) -> (Self, Arc<AtomicBool>) {
        let generation = Arc::new(AtomicBool::new(true));
        (
            Self {
                value,
                generation: generation.clone(),
                lease: Authority::Fixture,
            },
            generation,
        )
    }
}

#[derive(Default)]
pub(super) struct Plans {
    pub(super) audio: Option<Leased<AudioPlan>>,
    pub(super) input: Option<Leased<InputPlan>>,
    pub(super) gamepad: Option<Leased<GamepadPlan>>,
    pub(super) launch: Option<Leased<LaunchPlan>>,
}

impl Bindings {
    pub(in crate::moonlight) fn audio_plan(&self) -> Option<Leased<AudioPlan>> {
        self.bound.as_ref()?.processing.audio.clone()
    }
    pub(super) fn input_plan(&self) -> Option<Leased<InputPlan>> {
        self.bound.as_ref()?.processing.input.clone()
    }
    pub(super) fn gamepad_plan(&self) -> Option<Leased<GamepadPlan>> {
        self.bound.as_ref()?.processing.gamepad.clone()
    }
    pub(in crate::moonlight) fn launch_plan(&self) -> Option<Leased<LaunchPlan>> {
        self.bound.as_ref()?.processing.launch.clone()
    }
}

#[cfg(any(target_os = "linux", windows))]
pub(super) use broker::Source;

#[cfg(any(target_os = "linux", windows))]
mod broker {
    use super::super::graph::{CALLER, SessionPlugins};
    use super::*;
    use std::time::Instant;
    use vibeshine_module_state::interfaces::{Grant, SessionInterfaces};
    use vibeshine_sdk::{
        interfaces::{InterfaceError, extensions::Hook},
        logging::{FailureAction, Warning},
        outcome::Decision,
        session::{
            StreamInfo,
            processing::{AUDIO_PLAN, GAMEPAD_PLAN, INPUT_PLAN, LAUNCH_PLAN},
        },
    };
    use vibeshine_sdk_security::session::Subject;
    #[derive(Clone)]
    pub(in crate::moonlight::extensions) struct Source {
        graph: Arc<SessionInterfaces>,
        grants: [Option<Vec<Grant>>; 4],
    }

    const HOOKS: [&str; 4] = [
        AUDIO_PLAN.name(),
        INPUT_PLAN.name(),
        GAMEPAD_PLAN.name(),
        LAUNCH_PLAN.name(),
    ];

    impl Source {
        pub(in crate::moonlight::extensions) fn configured(graph: &SessionInterfaces) -> bool {
            HOOKS.iter().any(|name| graph.hook_grants(name).is_some())
        }

        pub(in crate::moonlight::extensions) fn bind(
            graph: &Arc<SessionInterfaces>,
        ) -> Result<Option<Self>, crate::Error> {
            let grants = HOOKS.map(|name| graph.hook_grants(name));
            if grants.iter().all(Option::is_none) {
                return Ok(None);
            }
            for methods in grants.iter().flatten() {
                graph.builtin(CALLER, methods)?;
            }
            Ok(Some(Self {
                graph: graph.clone(),
                grants,
            }))
        }

        pub(in crate::moonlight::extensions) fn prepare(
            &self,
            plans: &mut Plans,
            info: &StreamInfo,
            subject: &Subject,
            generation: &Arc<AtomicBool>,
            deadline: Instant,
        ) {
            let Some(mask) = self.graph.processing_slots(info.app_id) else {
                return;
            };
            let request = Request {
                graph: &self.graph,
                info,
                subject,
                generation,
                deadline,
            };
            let [audio, input, gamepad, launch] = &self.grants;
            if info.audio && plans.audio.is_none() {
                plans.audio = request.select(audio, &AUDIO_PLAN, |_, _| true);
            }
            if plans.input.is_none() {
                plans.input = request.select(input, &INPUT_PLAN, |_, _| true);
            }
            if info.controller && mask != 0 && plans.gamepad.is_none() {
                plans.gamepad = request.select(gamepad, &GAMEPAD_PLAN, |plan, slots| {
                    plan.slots() & !slots == 0
                });
            }
            if !info.resuming && info.app_id > 1 && plans.launch.is_none() {
                plans.launch = request.select(launch, &LAUNCH_PLAN, |plan, _| plan.matches(info));
            }
        }
    }

    struct Request<'a> {
        graph: &'a SessionInterfaces,
        info: &'a StreamInfo,
        subject: &'a Subject,
        generation: &'a Arc<AtomicBool>,
        deadline: Instant,
    }

    impl Request<'_> {
        fn select<T: serde::de::DeserializeOwned>(
            &self,
            grants: &Option<Vec<Grant>>,
            hook: &Hook<StreamInfo, Option<T>>,
            allowed: impl Fn(&T, u16) -> bool,
        ) -> Option<Leased<T>> {
            let grants = grants.as_deref()?;
            let logger = vibeshine_module_state::diagnostic_logger("vibeshine-core.session");
            let skip = |reason: &str, audit| {
                let mut warning = Warning::new(
                    "Skipped a session processing plan",
                    reason,
                    "The host keeps the endpoint and can use another approved plan",
                )
                .for_operation(hook.name(), FailureAction::Degrade);
                warning.audit_id = audit;
                Decision::explained(&logger, warning)
            };
            if Instant::now() >= self.deadline {
                skip("Optional processing exhausted the shared PLAY budget", None);
                return None;
            }
            let replies = self
                .graph
                .builtin_for_play(grants, self.info, self.subject, self.deadline)
                .map_err(|_| InterfaceError::Unavailable)
                .and_then(|host| hook.broadcast(&host, self.info));
            let mut selected = None;
            let mut outcome = Decision::fulfilled();
            SessionPlugins::report(
                &logger,
                hook.name(),
                &mut outcome,
                replies,
                |value, audit, (interface, major, operation)| {
                    let value = value?;
                    if selected.is_some() {
                        return None;
                    }
                    let Some(grant) = self.graph.plan_lease_for_play(
                        hook.name(),
                        interface,
                        major,
                        operation,
                        self.info,
                        self.subject,
                    ) else {
                        return Some(skip(
                            "The exact provider or layer no longer has this grant",
                            audit,
                        ));
                    };
                    if !allowed(&value, grant.slots()) {
                        return Some(skip(
                            "The reply targets an unassigned slot, application or launch generation",
                            audit,
                        ));
                    }
                    selected = Some(Leased {
                        value,
                        generation: self.generation.clone(),
                        lease: Authority::Broker(grant),
                    });
                    None
                },
            );
            if selected.is_some() && Instant::now() >= self.deadline {
                skip("The processing plan arrived after the PLAY deadline", None);
                return None;
            }
            selected
        }
    }
}
