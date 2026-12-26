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
use vibeshine_sdk::{
    audio::AudioHooks,
    encoder::{Codec, EncoderHooks},
    lifecycle::ProviderContext,
    session::{
        ApplicationPhase, CaptureFrame, Phase, SessionEvent, StreamHooks, StreamInfo, StreamPlan,
    },
    stream::{CaptureHooks, FeedbackHooks, InputHooks},
};

mod color;
#[cfg(any(windows, test))]
mod desktop;
mod events;
mod graph;
use events::Listeners;
pub(super) use events::Watch;
pub use graph::SessionPlugins;

#[cfg(windows)]
pub(super) use vibeshine_sdk::application::windows::{
    ClientDesktopFactory, DesktopLaunch, DesktopWorker, JobLimiter,
};

#[derive(Clone, Default)]
pub(crate) struct Extensions {
    #[cfg(windows)]
    pub(super) job_limiter: Option<JobLimiter>,
    native: Arc<Vec<Arc<dyn StreamHooks>>>,
    gamepads: Option<Arc<dyn StreamHooks>>,
    #[cfg(any(windows, test))]
    gamepad_environment: &'static [(&'static str, &'static str)],
    #[cfg(windows)]
    pub(super) desktop_launch: Option<DesktopLaunch>,
    #[cfg(windows)]
    pub(super) desktops: Option<ClientDesktopFactory>,
    #[cfg(windows)]
    pub(super) worker: Option<DesktopWorker>,
    listeners: Listeners,
    #[cfg(all(test, target_os = "linux"))]
    pub(super) test_frame_plan: bool,
    #[cfg(all(test, target_os = "linux"))]
    pub(super) test_first_encoder: Option<Arc<std::sync::OnceLock<String>>>,
}

#[cfg(all(test, target_os = "linux"))]
impl Pairing {
    /// Observe the backend that actually produced the synthetic IDR.
    pub(crate) fn with_test_playback(
        mut self,
        tint: bool,
        first_encoder: Arc<std::sync::OnceLock<String>>,
    ) -> Self {
        self.extensions.test_frame_plan = tint;
        self.extensions.test_first_encoder = Some(first_encoder);
        self
    }
}

impl Pairing {
    /// Install a trusted factory for all new Moonlight providers. Earlier
    /// registrations wrap later ones. Reopens build fresh, local hook stacks.
    pub fn with_stream_hooks(mut self, hooks: impl StreamHooks) -> Self {
        Arc::make_mut(&mut self.extensions.native).push(Arc::new(hooks));
        self
    }
}

impl Extensions {
    #[cfg(any(windows, test))]
    pub(super) fn replaces_gamepads(&self) -> bool {
        #[cfg(windows)]
        if self.desktops.is_some() {
            return true;
        }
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
        primary: bool,
    ) -> Self {
        let mut scoped = self.clone();
        // CURRENT has one active and one retained slot for the primary
        // game. Other connections still run their plans and event hooks.
        if !primary {
            scoped.listeners.monitor = None;
        }
        if let Some(session) = session {
            #[cfg(windows)]
            if let Some(factory) = &self.desktops {
                let desktop = session
                    .desktop
                    .get_or_init(|| factory(&session.client.uuid(), &session.client.name));
                scoped.worker = Some(desktop.worker.clone());
                scoped.job_limiter = Some(desktop.limiter.clone());
                scoped.gamepads = Some(desktop.gamepads.clone());
                Arc::make_mut(&mut scoped.native).push(desktop.preparation.clone());
            }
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
        if self.native.is_empty() && self.gamepads.is_none() && !self.listeners.needs_watch() {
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
        let (plan, color, watch) = self.listeners.prepare(info, deadline);
        let bound = Bound {
            info,
            native: self.native.clone(),
            gamepads: self.gamepads.clone(),
            listeners: self.listeners.clone(),
            color,
            plan,
        };
        (
            Bindings {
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
    pub(super) client: Option<Arc<crate::client::stream::Session>>,
}

struct Bound {
    listeners: Listeners,
    info: StreamInfo,
    native: Arc<Vec<Arc<dyn StreamHooks>>>,
    gamepads: Option<Arc<dyn StreamHooks>>,
    color: Option<vibeshine_sdk::session::ColorMatrix>,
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
        configure: impl Fn(&dyn StreamHooks, &StreamInfo, &ProviderContext, &mut H),
        mut append: impl FnMut(H),
    ) {
        let Some(bound) = &self.bound else { return };
        for factory in bound.native.iter() {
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
            |f, s, c, h| f.encoder(s, c, h),
            |group| hooks.append(group),
        );
        hooks
    }

    pub(super) fn audio(&self, context: &ProviderContext) -> AudioHooks {
        let mut hooks = AudioHooks::default();
        self.install(
            context,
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
