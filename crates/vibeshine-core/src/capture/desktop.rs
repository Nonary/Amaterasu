//! Shared desktop capture worker for Amaterasu and existing host pipelines.
use super::{CaptureRequest, FrameCheck};
use crate::Pairing;
use std::sync::Arc;
use vibeshine::{
    encoder::EncoderVideo,
    stream_layers::{CaptureLayer, LayerError, VideoLayer},
};
use vibeshine_module_state::{
    diagnostic_logger,
    operation::{Builder, Operation},
};
use vibeshine_sdk::{
    encoder::{AccessUnit, EncoderFrame},
    lifecycle::ProviderContext,
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    stream::{CaptureHooks, CaptureProvider, ProviderResult},
};

pub type CapturePluginsBuilder = Builder<(), Option<EncoderFrame>, CaptureRequest>;
pub(crate) type Acquisition = Operation<(), Option<EncoderFrame>, CaptureRequest>;
type Hooks = CaptureHooks<EncoderFrame>;

/// A cloneable handle, without a running stream or any desktop access.
/// Use `Pairing::desktop_capture` to share the console's provider selection.
/// The default handle runs the original provider directly.
#[derive(Clone, Default)]
pub struct DesktopCapture {
    acquisition: Option<Arc<Acquisition>>,
    startup_timeout: Option<std::time::Duration>,
}

impl DesktopCapture {
    /// Register once with an existing host manager without opening a pairing
    /// service or provisioning an Amaterasu identity.
    pub fn register(
        manager: &crate::PluginManager,
        configure: impl FnOnce(&mut CapturePluginsBuilder) -> Result<(), vibeshine_sdk::settings::Error>,
    ) -> Result<Self, crate::Error> {
        let operation = Pairing::register_capture_plugins(manager, configure)?;
        Ok(Self {
            acquisition: Some(Arc::new(operation)),
            startup_timeout: None,
        })
    }

    #[cfg(windows)]
    pub(crate) fn with_startup_timeout(&self, timeout: std::time::Duration) -> Self {
        Self {
            acquisition: self.acquisition.clone(),
            startup_timeout: Some(timeout),
        }
    }

    /// Deliver frames to an existing encoder worker.
    pub fn start_encoder(
        &self,
        request: CaptureRequest,
        encoder: &EncoderVideo,
        configure: impl FnOnce(&ProviderContext, &CaptureRequest, &mut Hooks) + Send + 'static,
    ) -> Result<CaptureLayer<Vec<AccessUnit>>, LayerError> {
        self.start(request, encoder.video(), configure)
    }

    /// Open the platform's built-in provider only when selected.
    /// The embedding app controls the OS consent flow.
    pub fn start<O: Send + 'static>(
        &self,
        request: CaptureRequest,
        video: &VideoLayer<EncoderFrame, O>,
        configure: impl FnOnce(&ProviderContext, &CaptureRequest, &mut Hooks) + Send + 'static,
    ) -> Result<CaptureLayer<O>, LayerError> {
        self.start_mapped(
            diagnostic_logger("vibeshine-core.capture"),
            request,
            video,
            move |ctx, request, _, hooks| configure(ctx, request, hooks),
            CaptureRequest::open_builtin,
            std::convert::identity,
        )
    }

    /// Keep an existing owner, including a thread-affine capture implementation.
    /// The owner factory, plugin callbacks and cleanup run on the capture
    /// worker. A selected replacement never evaluates `open`.
    pub fn start_with_provider<O, P>(
        &self,
        request: CaptureRequest,
        video: &VideoLayer<EncoderFrame, O>,
        configure: impl FnOnce(&ProviderContext, &CaptureRequest, &mut Hooks) + Send + 'static,
        open: impl FnOnce(&CaptureRequest, &ProviderContext) -> ProviderResult<P> + Send + 'static,
    ) -> Result<CaptureLayer<O>, LayerError>
    where
        O: Send + 'static,
        P: CaptureProvider<Frame = EncoderFrame> + 'static,
    {
        self.start_mapped(
            diagnostic_logger("vibeshine-core.capture"),
            request,
            video,
            move |ctx, request, _, hooks| configure(ctx, request, hooks),
            move |request, context| {
                let adapter = request.pinned_adapter(context)?;
                Ok((open(request, context)?, adapter))
            },
            std::convert::identity,
        )
    }

    /// The Moonlight host also needs the selected GPU before its first texture
    /// is forwarded. Preserve the owner's measured format and typed denials.
    pub(crate) fn start_mapped<F, O, P>(
        &self,
        logger: Logger,
        request: CaptureRequest,
        video: &VideoLayer<F, O>,
        configure: impl FnOnce(&ProviderContext, &CaptureRequest, Option<&str>, &mut Hooks)
        + Send
        + 'static,
        open: impl FnOnce(&CaptureRequest, &ProviderContext) -> ProviderResult<(P, Option<String>)>
        + Send
        + 'static,
        map: impl FnMut(EncoderFrame) -> F + Send + 'static,
    ) -> Result<CaptureLayer<O>, LayerError>
    where
        F: Send + 'static,
        O: Send + 'static,
        P: CaptureProvider<Frame = EncoderFrame> + 'static,
    {
        let timeout = self
            .startup_timeout
            .unwrap_or(CaptureRequest::STARTUP_TIMEOUT);
        let Some(acquisition) = self.acquisition.clone() else {
            return start_worker(logger, timeout, request, video, configure, open, map, false);
        };
        start_worker(
            logger,
            timeout,
            request,
            video,
            configure,
            move |request, context| {
                // None means the owner never opened. Some(None) is a real CPU
                // owner with no GPU affinity. Never probe a skipped capture backend.
                let mut measured = None;
                let active = acquisition
                    .open_capture_for(request, |_| {
                        let (source, adapter) = open(request, context)?;
                        measured = Some(adapter);
                        Ok(source)
                    })
                    .map_err(|failure| failure.into_cause())?;
                let adapter = match measured {
                    Some(adapter) => adapter,
                    None => request.pinned_adapter(context)?,
                };
                Ok((active, adapter))
            },
            map,
            true,
        )
    }
}

fn start_worker<F, O, P>(
    logger: Logger,
    timeout: std::time::Duration,
    request: CaptureRequest,
    video: &VideoLayer<F, O>,
    configure: impl FnOnce(&ProviderContext, &CaptureRequest, Option<&str>, &mut Hooks) + Send + 'static,
    open: impl FnOnce(&CaptureRequest, &ProviderContext) -> ProviderResult<(P, Option<String>)>
    + Send
    + 'static,
    map: impl FnMut(EncoderFrame) -> F + Send + 'static,
    managed: bool,
) -> Result<CaptureLayer<O>, LayerError>
where
    F: Send + 'static,
    O: Send + 'static,
    P: CaptureProvider<Frame = EncoderFrame>,
{
    CaptureLayer::start_with_context_mapped_bounded(
        logger,
        Some(timeout),
        move |context| {
            let (provider, adapter) = open(&request, &context)?;
            let mut hooks = Hooks::default();
            if managed {
                // The first hook runs last on return. Check the final resource
                // after the selected provider, decorators and host hooks.
                let check = FrameCheck::new(&request, adapter.as_deref());
                let logger = context.logger().clone();
                hooks.push(move |(), next, decision| {
                    let frame = next.call(())?;
                    if let Some(frame) = &frame
                        && let Err(reason) = check.validate(frame)
                    {
                        *decision = Decision::explained(
                            &logger,
                            Warning::new(
                                "Desktop capture returned an incompatible frame",
                                reason,
                                "The host discards the frame before handing it to the encoder.",
                            )
                            .for_operation("capture.frame", FailureAction::FailOperation),
                        );
                        return Err(reason.into());
                    }
                    Ok(frame)
                });
            }
            configure(&context, &request, adapter.as_deref(), &mut hooks);
            Ok(hooks.wrap(provider))
        },
        video,
        map,
    )
}

#[cfg(test)]
#[path = "desktop/tests.rs"]
mod tests;
