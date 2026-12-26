//! Freeze stream metadata and a group of trusted hook factories for each
//! PLAY. No broker calls run on the media path or under the session lock.
use super::{negotiation::Config, settings::StreamSettings};
use crate::Pairing;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Instant;
use vibeshine_sdk::session::LaunchTarget;
#[cfg(any(windows, test))]
use vibeshine_sdk::session::Resources;
use vibeshine_sdk::{
    audio::AudioHooks,
    encoder::{Codec, EncoderHooks},
    lifecycle::ProviderContext,
    session::{
        ApplicationPhase, CaptureFrame, Phase, SessionEvent, StreamHooks, StreamInfo, StreamPlan,
    },
    stream::{CaptureHooks, FeedbackHooks, InputHooks},
};

mod events;
#[cfg(target_os = "linux")]
mod graph;
use events::Listeners;
pub(super) use events::Watch;
#[cfg(target_os = "linux")]
pub use graph::SessionPlugins;

/// The trusted launcher gets the pinned desktop shell PID, never a token or
/// a client-supplied user. Keep its cross-host reservation through creation.
#[cfg(windows)]
pub(super) type DesktopLaunch = fn(
    &vibeshine_sdk::logging::Logger,
    u32,
    Box<dyn FnOnce(&str, bool) -> std::io::Result<()> + '_>,
) -> std::io::Result<()>;

/// A linked policy gets a revocable view only after managed launch.
/// The Windows adapter retains the job, worker and connection state.
#[cfg(windows)]
pub(super) type WorkloadObserver = fn(
    &ProviderContext,
    vibeshine_sdk::session::Workload,
    vibeshine_sdk::frame_limiter::FrameRate,
    u8,
    bool,
) -> std::io::Result<()>;

#[derive(Clone, Default)]
pub(crate) struct Extensions {
    features: Vec<LaunchTarget>,
    #[cfg(windows)]
    pub(super) workload_observer: Option<WorkloadObserver>,
    native: Arc<Vec<Arc<dyn StreamHooks>>>,
    gamepads: Option<Arc<dyn StreamHooks>>,
    #[cfg(any(windows, test))]
    gamepad_environment: &'static [(&'static str, &'static str)],
    #[cfg(windows)]
    pub(super) desktop_launch: Option<DesktopLaunch>,
    session_audio: bool,
    listeners: Listeners,
}

impl Extensions {
    pub(super) fn has_targets(&self) -> bool {
        !self.features.is_empty()
    }
    pub(crate) fn suggestions(&self) -> String {
        let mut xml = String::new();
        for f in &self.features {
            if let Some(cap) = f.current() {
                let f = f.contract;
                xml.push_str(&format!(
                    r#"<Feature provider="{}" id="{}" client="{}" version="{}" capability="{cap}"/>"#,
                    f.provider, f.feature, f.client, f.version,
                ));
            }
        }
        if xml.is_empty() {
            xml
        } else {
            format!(r#"<VibeshinePlugins version="1">{xml}</VibeshinePlugins>"#)
        }
    }

    pub(super) fn resolves(&self, route: &str) -> bool {
        let Some((prefix, key)) = route.split_once('/') else {
            return false;
        };
        self.features
            .iter()
            .any(|f| f.contract.prefix() == prefix && f.current() == Some(key))
    }
}

impl Pairing {
    /// The distribution grants the route. Discovery alone grants nothing.
    pub fn with_launch_target(mut self, target: LaunchTarget) -> Result<Self, crate::Error> {
        let c = target.contract;
        let features = &mut self.extensions.features;
        if features.len() >= 16
            || !c.valid()
            || features.iter().any(|f| {
                f.contract.feature == c.feature
                    || f.contract.client == c.client
                    || f.contract.prefix() == c.prefix()
            })
        {
            return Err("Invalid or duplicate launch target".into());
        }
        features.push(target);
        Ok(self)
    }

    /// Supply the optional per-job limiter for interactive desktop launches.
    #[cfg(windows)]
    pub fn with_windows_workload_observer(mut self, limiter: WorkloadObserver) -> Self {
        self.extensions.workload_observer = Some(limiter);
        self
    }

    /// Run catalog commands in this Windows desktop's interactive profile.
    /// Steam starts go through the supplied policy independent of pad grants.
    #[cfg(windows)]
    pub fn with_windows_desktop_launch(mut self, launch: DesktopLaunch) -> Self {
        self.extensions.desktop_launch = Some(launch);
        self
    }

    /// Install a trusted factory for all new Moonlight providers. Earlier
    /// registrations wrap later ones. Reopens build fresh, local hook stacks.
    pub fn with_stream_hooks(mut self, hooks: impl StreamHooks) -> Self {
        Arc::make_mut(&mut self.extensions.native).push(Arc::new(hooks));
        self
    }

    /// The distribution explicitly approves these claims. Reject conflicts
    /// before any factory runs. Only trusted platform glue supplies environment.
    #[cfg(any(windows, test))]
    pub fn with_stream_provider(
        mut self,
        hooks: impl StreamHooks,
        resources: Resources,
        environment: &'static [(&'static str, &'static str)],
    ) -> Result<Self, crate::Error> {
        if resources.exclusive_controller && self.extensions.gamepads.is_some()
            || resources.verified_audio_capture && self.extensions.session_audio
            || !resources.exclusive_controller && !environment.is_empty()
        {
            return Err("Conflicting or invalid stream provider claims".into());
        }
        self.extensions.session_audio |= resources.verified_audio_capture;
        if resources.exclusive_controller {
            self.extensions.gamepads = Some(Arc::new(hooks));
            self.extensions.gamepad_environment = environment;
        } else {
            self = self.with_stream_hooks(hooks);
        }
        Ok(self)
    }
}

impl Extensions {
    #[cfg(any(windows, test))]
    pub(super) fn replaces_gamepads(&self) -> bool {
        self.gamepads.is_some()
    }

    #[cfg(any(windows, test))]
    pub(super) fn gamepad_environment(
        &self,
        session: Option<&crate::client::stream::Session>,
    ) -> &'static [(&'static str, &'static str)] {
        if session.is_some_and(|s| s.controller_allowed()) {
            self.gamepad_environment
        } else {
            &[]
        }
    }

    pub(super) fn for_connection(
        &self,
        pairing: &Arc<Pairing>,
        session: Option<&Arc<crate::client::stream::Session>>,
        _primary: bool,
    ) -> Self {
        let mut scoped = self.clone();
        // CURRENT has one active and one retained slot for the primary
        // game. Other connections still run their plans and event hooks.
        #[cfg(target_os = "linux")]
        if !_primary {
            scoped.listeners.monitor = None;
        }
        if let Some(session) = session {
            if pairing.protocol.has_controls() {
                pairing.protocol.actions.prepare(pairing);
            }
            if let Some(listener) = session.protocol_listener() {
                scoped.listeners.add(listener, &pairing.protocol.logger);
            }
            if let Some(listener) = session.application_listener(pairing) {
                scoped.listeners.add(listener, &pairing.protocol.logger);
            }
            if let Some(listener) = session.listener(pairing) {
                scoped.listeners.add(listener, &pairing.protocol.logger);
            }
        }
        scoped
    }
    pub(super) fn begin(
        &self,
        config: Config,
        settings: &StreamSettings,
        app_id: u32,
        retained: Option<u64>,
        deadline: Instant,
    ) -> (Bindings, Watch) {
        if !self.session_audio
            && self.native.is_empty()
            && self.gamepads.is_none()
            && !self.listeners.needs_watch()
        {
            return Default::default();
        }
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let generation = NEXT.fetch_add(1, Ordering::Relaxed);
        let (codec, chroma, bit_depth) = match config.pyrowave {
            Some(wire) => (Codec::PyroWave, wire.chroma, wire.bit_depth),
            None => (
                config.video.codec,
                config.video.chroma,
                config.video.bit_depth,
            ),
        };
        let info = StreamInfo {
            session_id: retained.unwrap_or(generation),
            generation,
            resuming: retained.is_some(),
            app_id,
            width: config.mode.width,
            height: config.mode.height,
            fps: config.encoding_fps(),
            bitrate_bps: config.bitrate_bps,
            codec,
            bit_depth,
            chroma,
            hdr_requested: config.hdr_requested,
            audio: settings.audio,
            audio_duration_ms: config.audio_duration_ms,
            controller: settings.controller,
            haptics_pcm: config.haptics_pcm,
        };
        let (plan, watch) = self.listeners.prepare(info, deadline);
        let bound = Bound {
            info,
            native: self.native.clone(),
            gamepads: self.gamepads.clone(),
            listeners: self.listeners.clone(),
            plan,
        };
        (
            Bindings {
                #[cfg(any(windows, test))]
                session_audio: self.session_audio,
                bound: Some(Arc::new(bound)),
                ..Default::default()
            },
            watch,
        )
    }
}

#[derive(Clone, Default)]
pub(crate) struct Bindings {
    bound: Option<Arc<Bound>>,
    #[cfg(windows)]
    pub(super) desktop_input: super::input::DesktopInput,
    #[cfg(any(windows, test))]
    pub(super) session_audio: bool,
    pub(super) client: Option<Arc<crate::client::stream::Session>>,
}

struct Bound {
    listeners: Listeners,
    info: StreamInfo,
    native: Arc<Vec<Arc<dyn StreamHooks>>>,
    gamepads: Option<Arc<dyn StreamHooks>>,
    plan: StreamPlan,
}

impl Bindings {
    pub(super) fn filter_feedback(
        &self,
        messages: &mut Vec<vibeshine_sdk::stream::GamepadFeedback>,
    ) {
        if let Some(session) = &self.client
            && session.client.profile.suppress_rumble
        {
            messages.retain(|m| {
                !matches!(
                    m.effect,
                    vibeshine_sdk::stream::GamepadEffect::Rumble { .. }
                )
            });
        }
    }

    pub(super) fn virtual_mode(&self, mode: super::Mode) -> vibeshine_display_engine::Mode {
        let plan = self.client.as_ref().and_then(|s| s.plan.as_ref());
        super::compatibility::display_mode(
            mode,
            plan.map(crate::client::stream::Plan::virtual_mode),
        )
    }

    pub(super) fn base_display_mode(&self, mode: super::Mode) -> vibeshine_display_engine::Mode {
        let plan = self.client.as_ref().and_then(|s| s.plan.as_ref());
        super::compatibility::display_mode(mode, plan.map(|p| p.display))
    }

    fn install<H: Default>(
        &self,
        context: &ProviderContext,
        include_owner: bool,
        configure: impl Fn(&dyn StreamHooks, &StreamInfo, &ProviderContext, &mut H),
        mut append: impl FnMut(H),
    ) {
        let Some(bound) = &self.bound else { return };
        let owner = bound.gamepads.iter().filter(|_| include_owner);
        for factory in bound.native.iter().chain(owner) {
            // Do not publish a partially constructed group. The provider
            // scope still owns all registered cleanup steps.
            let result = catch_unwind(AssertUnwindSafe(|| {
                let mut group = H::default();
                configure(factory.as_ref(), &bound.info, context, &mut group);
                group
            }));
            match result {
                Ok(group) => append(group),
                Err(_) => {
                    let _ = context.logger().log_warning(
                        "A stream hook group could not be installed",
                        "The trusted hook factory panicked during initialization",
                        "The provider continues with the other configured hooks",
                    );
                }
            }
        }
    }

    pub(super) fn application(
        &self,
        context: &ProviderContext,
    ) -> impl FnMut(ApplicationPhase) + '_ {
        self.install(
            context,
            true,
            |factory, info, context, _: &mut ()| factory.application(info, context),
            |()| {},
        );
        let mut last = None;
        move |phase| {
            if let Some(bound) = &self.bound
                && last != Some(phase)
            {
                last = Some(phase);
                bound.listeners.send(SessionEvent {
                    stream: bound.info,
                    phase: Phase::Application(phase),
                });
            }
        }
    }

    pub(crate) fn capture(&self, context: &ProviderContext) -> CaptureHooks<CaptureFrame> {
        let mut hooks = CaptureHooks::default();
        self.install(
            context,
            true,
            |f, s, c, h| f.capture(s, c, h),
            |group| hooks.append(group),
        );
        hooks
    }

    pub(super) fn prefer_encoder(&self) -> Option<&str> {
        self.bound.as_ref()?.plan.prefer_encoder.as_deref()
    }

    pub(super) fn encoder(&self, context: &ProviderContext) -> EncoderHooks {
        let mut hooks = EncoderHooks::default();
        self.install(
            context,
            true,
            |f, s, c, h| f.encoder(s, c, h),
            |group| hooks.append(group),
        );
        hooks
    }

    pub(super) fn audio(&self, context: &ProviderContext) -> AudioHooks {
        let mut hooks = AudioHooks::default();
        self.install(
            context,
            true,
            |f, s, c, h| f.audio(s, c, h),
            |group| hooks.append(group),
        );
        hooks
    }

    pub(super) fn input(
        &self,
        context: &ProviderContext,
        #[cfg(windows)] player_one: Option<super::input::PlayerOneRoute>,
    ) -> (InputHooks, FeedbackHooks) {
        let mut input = InputHooks::default();
        let mut feedback = FeedbackHooks::default();
        if let Some(bound) = &self.bound
            && bound.info.controller
        {
            let plan = &bound.plan;
            let deadzone = plan.stick_deadzone.unwrap_or_default();
            let left = plan.invert_left_y.unwrap_or_default();
            let right = plan.invert_right_y.unwrap_or_default();
            if deadzone != 0 || left || right {
                input.push(move |mut event, next, _| {
                    event.adjust_sticks(deadzone, left, right);
                    next.call(event)
                });
            }
            let rumble = plan.rumble_percent.unwrap_or(100);
            let pcm = plan.haptics_percent.unwrap_or(100);
            if rumble < 100 || pcm < 100 {
                feedback.push(move |(), next, _| {
                    let mut messages = next.call(())?;
                    for message in &mut messages {
                        message.effect.attenuate(rumble, pcm);
                    }
                    Ok(messages)
                });
            }
        }
        self.install(
            context,
            false,
            |f, s, c, (i, r)| f.input(s, c, i, r),
            |(apply, poll)| {
                input.append(apply);
                feedback.append(poll);
            },
        );
        if let Some(client) = self.client.clone() {
            if client.supports_pointer(crate::client::access::MOUSE) {
                client.pointers.attach(&client, context);
            }
            let enabled = client.controller_enabled;
            #[cfg(windows)]
            let mode = client.windows_gamepad;
            crate::client::input::protect_input(
                &mut input,
                &mut feedback,
                move || {
                    if client.live() {
                        client.grants()
                    } else {
                        crate::client::access::Grants(0)
                    }
                },
                context.logger().clone(),
            );
            // Both backends run inside the translated-event permission
            // check. Keep a failed replacement closed to the default route.
            if enabled {
                if let Some(bound) = &self.bound
                    && let Some(factory) = &bound.gamepads
                {
                    let result = catch_unwind(AssertUnwindSafe(|| {
                        let mut apply = InputHooks::default();
                        let mut poll = FeedbackHooks::default();
                        factory.input(&bound.info, context, &mut apply, &mut poll);
                        (apply, poll)
                    }));
                    match result {
                        Ok((apply, poll)) => {
                            input.append(apply);
                            feedback.append(poll);
                        }
                        Err(_) => {
                            let _ = context.logger().log_warning(
                                "Controller provider could not start",
                                "The selected controller factory panicked",
                                "Controller input is unavailable on this worker. Desktop input continues",
                            );
                        }
                    }
                    // An empty, failed or forwarding replacement must never
                    // reach another controller backend. Desktop events pass.
                    let logger = context.logger().clone();
                    let mut suppressed = None;
                    input.push(move |event, next, decision| {
                        if event.controller_slot().is_some() {
                            // Record once per attachment. Retain the cause on every
                            // affected decision even if the log sink has failed.
                            *decision = suppressed
                                .get_or_insert_with(|| {
                                    vibeshine_sdk::outcome::Decision::explained(
                                        &logger,
                                        vibeshine_sdk::logging::Warning::new(
                                            "Controller input suppressed",
                                            "The exclusive provider left the event unhandled",
                                            "The event was dropped. No default device received it",
                                        ),
                                    )
                                })
                                .clone();
                            Ok(())
                        } else {
                            next.call(event)
                        }
                    });
                    feedback.push(|(), _, decision| decision.fulfill(Ok(Vec::new())));
                } else {
                    #[cfg(windows)]
                    super::input::vhf::install(
                        context,
                        mode,
                        player_one,
                        &mut input,
                        &mut feedback,
                    );
                }
            }
        }
        (input, feedback)
    }
}

#[cfg(test)]
mod tests;
