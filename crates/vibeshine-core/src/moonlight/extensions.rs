//! Project Moonlight requests into the SDK's host hooks. Client access,
//! display composition, protocol listeners and device policy stay local.
use super::{negotiation::Config, settings::StreamSettings};
use crate::Pairing;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Instant;
use vibeshine_module_state::extensions as sdk;
use vibeshine_sdk::{
    audio::AudioHooks,
    encoder::{Codec, EncoderHooks},
    lifecycle::ProviderContext,
    session::{ApplicationPhase, CaptureFrame, StreamHooks, StreamInfo},
    stream::{CaptureHooks, FeedbackHooks, InputHooks},
};

mod events;
#[cfg(any(target_os = "linux", windows))]
mod graph;
#[cfg(any(target_os = "linux", windows))]
pub use sdk::SessionPlugins;
pub(super) use sdk::Watch;

#[cfg(target_os = "macos")]
type ControllerPcm = Arc<dyn Fn(vibeshine_input_devices::usbip::SessionPcm) + Send + Sync>;

#[derive(Clone, Default)]
pub(crate) struct Extensions {
    #[cfg(target_os = "macos")]
    pub(super) controller_pcm: Option<ControllerPcm>,
    registry: sdk::Extensions,
}

impl Pairing {
    /// Supply controller audio from the embedding application instead of
    /// native USB playback. Called for each negotiated input provider. Move
    /// the handle to the audio producer and return promptly. Handles expire
    /// on disconnect or loss of permission and never follow another player.
    #[cfg(target_os = "macos")]
    pub fn with_controller_pcm(
        mut self,
        open: impl Fn(vibeshine_input_devices::usbip::SessionPcm) + Send + Sync + 'static,
    ) -> Self {
        self.extensions.controller_pcm = Some(Arc::new(open));
        self
    }

    /// Install a trusted factory for all new Moonlight providers. Earlier
    /// registrations wrap later ones. Reopens build fresh, local hook stacks.
    pub fn with_stream_hooks(mut self, hooks: impl StreamHooks) -> Self {
        self.extensions.registry.add_stream_hooks(hooks);
        self
    }
}

impl Extensions {
    pub(super) fn for_connection(
        &self,
        pairing: &Arc<Pairing>,
        session: Option<&Arc<crate::client::stream::Session>>,
        _primary: bool,
    ) -> Self {
        let mut scoped = self.clone();
        // CURRENT has one active and one retained slot for the primary
        // game. Other connections still run their plans and event hooks.
        #[cfg(any(target_os = "linux", windows))]
        if !_primary {
            scoped.registry.disable_monitor();
        }
        if let Some(session) = session {
            if pairing.protocol.has_controls() {
                pairing.protocol.actions.prepare(pairing);
            }
            if let Some(listener) = session.protocol_listener() {
                scoped
                    .registry
                    .add_session_hooks(listener, &pairing.protocol.logger);
            }
            if let Some(listener) = session.application_listener(pairing) {
                scoped
                    .registry
                    .add_session_hooks(listener, &pairing.protocol.logger);
            }
            if let Some(listener) = session.listener(pairing) {
                scoped
                    .registry
                    .add_session_hooks(listener, &pairing.protocol.logger);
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
        if self.registry.is_empty() {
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
        let (sdk, watch) = self.registry.begin(info, deadline);
        (
            Bindings {
                sdk,
                ..Default::default()
            },
            watch,
        )
    }
}

#[derive(Clone, Default)]
pub(crate) struct Bindings {
    #[cfg(target_os = "macos")]
    pub(super) controller_pcm: Option<ControllerPcm>,
    sdk: sdk::Bindings,
    #[cfg(any(windows, target_os = "macos"))]
    pub(super) desktop_input: super::input::DesktopInput,
    pub(super) client: Option<Arc<crate::client::stream::Session>>,
}

impl Bindings {
    pub(super) fn application(
        &self,
        context: &ProviderContext,
    ) -> impl FnMut(ApplicationPhase) + '_ {
        self.sdk.application(context)
    }

    pub(crate) fn capture(&self, context: &ProviderContext) -> CaptureHooks<CaptureFrame> {
        self.sdk.capture(context)
    }

    pub(super) fn prefer_encoder(&self) -> Option<&str> {
        self.sdk.prefer_encoder()
    }

    pub(super) fn encoder(&self, context: &ProviderContext) -> EncoderHooks {
        self.sdk.encoder(context)
    }

    pub(super) fn audio(&self, context: &ProviderContext) -> AudioHooks {
        self.sdk.audio(context)
    }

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

    #[cfg(not(target_os = "macos"))]
    pub(super) fn virtual_mode(&self, mode: super::Mode) -> vibeshine_display_engine::Mode {
        let plan = self.client.as_ref().and_then(|s| s.plan.as_ref());
        super::compatibility::display_mode(
            mode,
            plan.map(crate::client::stream::Plan::virtual_mode),
        )
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn base_display_mode(&self, mode: super::Mode) -> vibeshine_display_engine::Mode {
        let plan = self.client.as_ref().and_then(|s| s.plan.as_ref());
        super::compatibility::display_mode(mode, plan.map(|p| p.display))
    }

    pub(super) fn input(
        &self,
        context: &ProviderContext,
        #[cfg(windows)] player_one: Option<super::input::PlayerOneRoute>,
    ) -> (InputHooks, FeedbackHooks) {
        let (mut input, mut feedback) = self.sdk.input(context);
        if let Some(client) = self.client.clone() {
            if client.supports_pointer(crate::client::access::MOUSE) {
                client.pointers.attach(&client, context);
            }
            #[cfg(windows)]
            // Plain Moonlight clients use this provider too. The inner
            // permission hook checks current grants before any device I/O.
            let gamepad = client.controller_enabled.then_some(client.windows_gamepad);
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
            #[cfg(windows)]
            if let Some(mode) = gamepad {
                super::input::vhf::install(context, mode, player_one, &mut input, &mut feedback);
            }
        }
        (input, feedback)
    }
}

#[cfg(test)]
mod tests;
