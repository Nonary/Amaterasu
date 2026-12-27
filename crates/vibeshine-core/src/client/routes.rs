//! Invoke only the operation attached to an approved route. Revalidate
//! ownership on both sides of the call. Never replay a timed-out effect.
use super::*;
use crate::pairing::Failure;
use std::collections::{BTreeMap, BTreeSet};
use vibeshine::stream_layers::ServiceLayer;
use vibeshine_network_reporting::ReasonCode;
use vibeshine_sdk::{
    client::{
        Action, ActionRequest, Invocation, Route, Scope, Service, ServiceError, ServiceGrant,
        Source, Target,
        hooks::{Outcome, Stage},
    },
    interfaces::Descriptor,
    outcome::Decision,
};

pub(crate) mod metadata;
mod objects;

type ServiceResponse = Completion<Result<sdk::Response, ServiceError>>;

fn valid_response(response: &sdk::Response, limit: usize) -> bool {
    use sdk::{Content, Success};
    response.body.len() <= limit
        && response.etag.as_deref().is_none_or(|tag| {
            !tag.is_empty()
                && tag.len() <= 96
                && tag
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
        && if response.status == Success::NoContent {
            response.body.is_empty() && response.etag.is_none()
        } else {
            match response.content {
                Content::Text => std::str::from_utf8(&response.body).is_ok(),
                Content::Json => {
                    serde_json::from_slice::<serde::de::IgnoredAny>(&response.body).is_ok()
                }
                Content::Png => response.body.starts_with(b"\x89PNG\r\n\x1a\n"),
                Content::Jpeg => response.body.starts_with(&[255, 216, 255]),
                Content::Webp => {
                    response.body.starts_with(b"RIFF") && response.body.get(8..12) == Some(b"WEBP")
                }
                Content::Binary => true,
            }
        }
}
fn adjustment_reply(response: &sdk::Response) -> bool {
    response.etag.is_none()
        && response.numbers.is_empty()
        && matches!(response.content, sdk::Content::Text | sdk::Content::Json)
        && valid_response(response, sdk::MAX_INLINE)
}

enum Call {
    Available(String),
    Invoke {
        caller: String,
        operation: String,
        parameters: Fields,
        fields: Fields,
        device_handle: String,
        body: Vec<u8>,
    },
}
enum ResultValue {
    Available(bool),
    Invoked(ServiceResponse),
}

pub(super) struct Resource {
    descriptor: Descriptor,
    grants: BTreeMap<String, Vec<vibeshine_sdk_security::Operation>>,
    layer: ServiceLayer<Call, ResultValue>,
}

impl Pairing {
    /// Share one local service across the listed providers. Each receives
    /// only its own methods. Verify every grant before starting the service.
    pub fn with_client_service(
        mut self,
        service: impl Service,
        access: impl IntoIterator<Item = ServiceGrant>,
    ) -> Result<Self, Error> {
        let descriptor = service.descriptor();
        descriptor.validate()?;
        if descriptor.id == vibeshine_sdk_security::WORKER_INTERFACE
            || descriptor.id == vibeshine_sdk::interfaces::display::ID
            || descriptor
                .operations
                .iter()
                .any(|op| op.starts_with(vibeshine_sdk::settings::peer::PREFIX))
        {
            return Err("Host-managed operations cannot be client services".into());
        }
        if self
            .protocol
            .services
            .iter()
            .any(|s| s.descriptor.id == descriptor.id && s.descriptor.major == descriptor.major)
        {
            return Err("Duplicate client service and major version".into());
        }
        let mut grants = BTreeMap::new();
        for ServiceGrant { owner, operations } in access {
            if !self.protocol.installed().any(|p| p.owner == owner)
                || operations.is_empty()
                || operations
                    .iter()
                    .any(|op| !descriptor.operations.contains(op))
                || grants.contains_key(&owner)
            {
                return Err("Invalid, unbound or duplicate client service grant".into());
            }
            grants.insert(
                owner,
                operations
                    .into_iter()
                    .map(|operation| vibeshine_sdk_security::Operation {
                        interface: descriptor.id.clone(),
                        major: descriptor.major,
                        operation,
                    })
                    .collect(),
            );
        }
        if grants.is_empty() {
            return Err("An installed client service needs an explicit grant".into());
        }
        let logger = vibeshine_module_state::diagnostic_logger(&descriptor.id);
        let layer = ServiceLayer::start_with_context(&logger, move |context| {
            Ok(move |call| match call {
                Call::Available(op) => ResultValue::Available(service.available(&op)),
                Call::Invoke {
                    caller,
                    operation,
                    parameters,
                    fields,
                    device_handle,
                    body,
                } => ResultValue::Invoked(Completion::run(|d| {
                    service.respond(
                        Invocation {
                            parameters: &parameters,
                            fields: &fields,
                            device_handle: &device_handle,
                            caller: &caller,
                            operation: &operation,
                            body: &body,
                        },
                        context.logger(),
                        d,
                    )
                })),
            })
        })?;
        self.protocol.services.push(Resource {
            descriptor,
            grants,
            layer,
        });
        Ok(self)
    }

    pub(crate) fn device_record(&self, cert: &[u8]) -> StateResult<Value> {
        let id = HEXLOWER.encode(&hash(&[cert]));
        self.host
            .records
            .get(&format!("client-settings/{id}"))?
            .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| StateError::InvalidValue))
            .transpose()
            .map(|v| v.unwrap_or_else(|| json!({})))
    }
}

impl Adapter {
    pub(crate) fn route(&self, source: &Source) -> Option<(&Installed, &Route)> {
        self.matching(source).next()
    }

    pub(crate) fn body_limit(&self, source: &Source) -> Option<usize> {
        // Framing comes before authentication. The actual route enforces its
        // own limit again before any provider sees the request.
        self.matching(source).map(|(_, r)| r.max_body).max()
    }

    fn matching<'a>(&'a self, source: &Source) -> impl Iterator<Item = (&'a Installed, &'a Route)> {
        self.installed().filter_map(move |p| {
            if matches!(
                source,
                Source::Negotiated { .. } | Source::Interval { .. } | Source::FrameSent
            ) {
                return None;
            }
            p.manifest
                .routes
                .iter()
                .find(|r| r.source.parameters(source).is_some())
                .map(|r| (p.as_ref(), r))
        })
    }

    fn resource(&self, p: &Installed, route: &Route) -> Option<&Resource> {
        let Target::Service {
            interface,
            operation,
        } = &route.target
        else {
            return None;
        };
        self.services.iter().find(|s| {
            s.descriptor.id == interface.id
                && s.descriptor.major == interface.major
                && s.descriptor.minor >= interface.min_minor
                && s.grants
                    .get(&p.owner)
                    .is_some_and(|ops| p.permits_service(ops, interface, operation))
        })
    }

    pub(crate) fn available_operations(
        &self,
        profile: &Profile,
        grants: Grants,
    ) -> BTreeSet<String> {
        self.operations_for(
            profile.provider.as_deref(),
            grants,
            !profile.commands.is_empty(),
            |op| profile.allowed_routes.contains(op),
        )
    }

    fn operations_for(
        &self,
        provider: Option<&Installed>,
        grants: Grants,
        has_commands: bool,
        permitted: impl Fn(&str) -> bool,
    ) -> BTreeSet<String> {
        let mut available: BTreeSet<_> = access::OPERATIONS
            .iter()
            .filter(|(mask, _)| grants.allows(*mask))
            .map(|(_, op)| op.to_string())
            .collect();
        if let Some(p) = provider {
            if p.manifest
                .device
                .rules
                .iter()
                .any(|r| r.operation == sdk::operations::VIDEO_PLAN)
                && permitted(sdk::operations::VIDEO_PLAN)
            {
                available.insert(sdk::operations::VIDEO_PLAN.into());
            }
            for route in &p.manifest.routes {
                if !permitted(&route.operation) {
                    continue;
                }
                match &route.target {
                    Target::Service { operation, .. }
                        if !self.resource(p, route).is_some_and(|s| {
                            matches!(
                                s.layer.invoke_when_ready(
                                    Call::Available(operation.clone()),
                                    Instant::now() + Duration::from_millis(100)
                                ),
                                Ok(ResultValue::Available(true))
                            )
                        }) =>
                    {
                        continue;
                    }
                    Target::LiveStreams if !grants.view() => continue,
                    Target::ConfiguredShortcut | Target::ShortcutNames if !has_commands => {
                        continue;
                    }
                    Target::Catalog { .. } | Target::Library { .. } | Target::Cover
                        if !grants.catalog() =>
                    {
                        continue;
                    }
                    _ => (),
                }
                available.insert(route.operation.clone());
            }
        }
        available
    }
}

pub(crate) enum ActionError {
    Denied(u16, ReasonCode, &'static str),
    /// The provider declined its own action. This is not evidence for
    /// the Network SDK to reject a session or classify a security violation.
    Declined,
    Problem(sdk::ProblemStatus, String),
    BadRequest,
    ShortcutUnavailable,
    Unconfirmed,
    SnapshotChanged,
    Missing,
    Unavailable,
    Disabled,
}

impl From<StateError> for ActionError {
    fn from(_: StateError) -> Self {
        Self::Unavailable
    }
}

impl ActionError {
    fn forbidden(status: u16, cause: &'static str) -> Self {
        Self::Denied(status, ReasonCode::AuthorizationDenied, cause)
    }
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Denied(_, _, reason) => reason,
            Self::ShortcutUnavailable => {
                "The selected shortcut is absent, changed or no longer available"
            }
            Self::Declined => "The selected plugin declined its own operation",
            Self::Problem(..) => "The selected plugin reported an application error",
            Self::BadRequest => "The client action or supplied parameters are invalid",
            Self::Unavailable => "The selected service could not confirm the operation",
            Self::Unconfirmed => "The live adapter did not confirm the requested setting in time",
            Self::SnapshotChanged => {
                "The live stream snapshot was incomplete or changed during the request"
            }
            Self::Missing => "The requested game or its artwork is unavailable",
            Self::Disabled => "The operator disabled this client extension",
        }
    }
}

/// Read only from the session owner serving this request. A process may
/// host more than one listener. Never fall back to a different listener.
pub(crate) trait SessionView {
    fn visible_game(&self, cert: &[u8]) -> Option<u32>;
    fn live_streams(&self, cert: &[u8], provider: &str)
    -> Option<BTreeMap<String, sdk::LiveVideo>>;
}

pub(crate) trait Connection {
    fn view_only(&self) -> bool;
    fn owner(&self) -> Option<&str>;
    fn handle(&self) -> String;
    fn tuning(&self) -> Option<sdk::Tuning>;
    fn adjust(
        &self,
        value: sdk::Adjustment,
        observed: Option<sdk::Tuning>,
        epoch: u32,
        confirm: bool,
    ) -> Result<(), ActionError>;
    fn epoch(&self) -> u32;
    fn channels(&self) -> Vec<String>;
    fn negotiated_numbers(&self) -> BTreeMap<String, u32>;
    fn emit(
        &self,
        operation: &str,
        channel: &str,
        kind: u16,
        body: Vec<u8>,
        epoch: u32,
    ) -> Option<()>;
    fn device(&self) -> &str;
    fn live(&self) -> bool;
    fn shortcut_names(&self, pairing: &Pairing) -> Result<Vec<String>, Error>;
    fn shortcut(&self, pairing: &Pairing, index: u16) -> Result<(), Error>;
}

/// A queued operation belongs to the permissions and time at intake.
/// Changing grants and restoring them cannot revive an old message.
#[derive(Clone, Copy)]
pub(crate) enum Queued {
    Control {
        epoch: u32,
        received_ns: Option<u64>,
    },
    Frame {
        epoch: u32,
        frame: sdk::FrameSent,
    },
    Interval {
        epoch: u32,
        deadline: Instant,
    },
}

pub(crate) struct Request<'a> {
    pub queued: Option<Queued>,
    pub metadata: metadata::Received,
    pub context: &'a hooks::RequestContext,
    pub cert: &'a [u8],
    pub source: Source,
    pub fields: Fields,
    pub body: &'a [u8],
    pub session: Option<&'a dyn Connection>,
}

impl Pairing {
    fn check_action(
        &self,
        p: &Installed,
        route: &Route,
        request: &Request<'_>,
        revision: u64,
    ) -> Result<Value, ActionError> {
        if let Some(queued) = request.queued {
            // Recheck after the callback as well. An expired interval must
            // neither queue a late adjustment nor disable a healthy next tick.
            let epoch = match queued {
                Queued::Control { epoch, .. } | Queued::Frame { epoch, .. } => epoch,
                Queued::Interval { epoch, deadline } => {
                    if Instant::now() >= deadline {
                        return Err(ActionError::Unavailable);
                    }
                    epoch
                }
            };
            if !request
                .session
                .is_some_and(|s| s.live() && s.epoch() == epoch)
            {
                return Err(ActionError::Disabled);
            }
        }
        if !self.host.trusted(request.cert)? {
            return Err(ActionError::Denied(
                401,
                ReasonCode::AuthInvalid,
                "A trusted client certificate is required",
            ));
        }
        let settings = p.settings().map_err(|_| ActionError::Unavailable)?;
        if !settings.enabled || settings.revision != revision {
            return Err(ActionError::Disabled);
        }
        let record = self.device_record(request.cert)?;
        if !self.protocol.permits(&record, &route.operation) {
            return Err(ActionError::forbidden(
                401,
                "The paired operation is not granted",
            ));
        }
        if matches!(route.target, Target::Availability | Target::LiveStreams)
            && !self.protocol.permits(&record, sdk::operations::DISCOVER)
        {
            return Err(ActionError::forbidden(
                403,
                "Discovery is not permitted for this device",
            ));
        }
        if matches!(route.target, Target::LiveStreams) && !self.protocol.grants(&record).view() {
            return Err(ActionError::forbidden(
                403,
                "Viewing streams is not permitted for this device",
            ));
        }
        if matches!(
            route.target,
            Target::Catalog { .. } | Target::Library { .. } | Target::Cover
        ) && (!self.protocol.grants(&record).catalog()
            || (matches!(route.target, Target::Cover)
                && !self.protocol.permits(&record, sdk::operations::ASSET)))
        {
            return Err(ActionError::forbidden(
                403,
                "The device cannot read this library resource",
            ));
        }
        if request.session.is_some_and(Connection::view_only)
            && (matches!(
                route.target,
                Target::Service { .. } | Target::ConfiguredShortcut | Target::ShortcutNames
            ) || (route.scope == Scope::Connected
                && !matches!(request.source, Source::FrameSent)
                && !matches!(
                    route.target,
                    Target::Adjust(_)
                        | Target::Catalog { .. }
                        | Target::Library { .. }
                        | Target::Cover
                )))
        {
            return Err(ActionError::forbidden(
                403,
                "A view-only stream cannot use this operation",
            ));
        }
        if route.scope == Scope::Connected
            && !request.session.is_some_and(|session| {
                session.device() == HEXLOWER.encode(&hash(&[request.cert]))
                    && session.live()
                    && self.protocol.grants(&record).view()
            })
        {
            return Err(ActionError::forbidden(
                403,
                "The device has no live stream for this operation",
            ));
        }
        Ok(record)
    }

    /// Resolve exactly once for the whole request, including BeforeDispatch.
    /// A shared path follows the current PLAY, then the explicit or saved
    /// dialect. A missed match, denial or provider failure never tries a sibling.
    pub(crate) fn resolve_action<'a>(
        &'a self,
        request: &Request<'_>,
    ) -> Result<(&'a Installed, &'a Route), ActionError> {
        if !matches!(
            (&request.source, request.queued),
            (Source::FrameSent, Some(Queued::Frame { .. }))
                | (Source::Interval { .. }, Some(Queued::Interval { .. }))
                | (
                    Source::Negotiated { .. } | Source::Control(_),
                    Some(Queued::Control { .. })
                )
                | (
                    Source::Get(_)
                        | Source::Post(_)
                        | Source::Patch(_)
                        | Source::Put(_)
                        | Source::Delete(_),
                    None
                )
        ) {
            return Err(ActionError::Disabled);
        }
        if matches!(
            request.source,
            Source::Negotiated { .. } | Source::Interval { .. } | Source::FrameSent
        ) {
            let session = request.session.ok_or(ActionError::Disabled)?;
            if let Source::Negotiated { channel, .. } | Source::Interval { channel, .. } =
                &request.source
                && (!session.channels().contains(channel)
                    || matches!(request.source, Source::Negotiated {exact_size: Some(n), ..} if n != request.body.len()))
            {
                return Err(ActionError::Disabled);
            }
            let p = self
                .protocol
                .installed()
                .find(|p| Some(p.owner.as_str()) == session.owner())
                .ok_or(ActionError::Disabled)?;
            let route = p
                .manifest
                .routes
                .iter()
                .find(|r| r.source == request.source)
                .ok_or(ActionError::Disabled)?;
            return Ok((p.as_ref(), route));
        }
        let mut matches = self.protocol.matching(&request.source);
        let first = matches.next().ok_or(ActionError::Disabled)?;
        let active = request
            .session
            .filter(|s| s.live())
            .and_then(Connection::owner);
        if matches.next().is_none() {
            if matches!(request.source, Source::Control(_))
                && first.0.role == Role::Default
                && active.is_some_and(|id| id != first.0.owner)
            {
                return Err(ActionError::Disabled);
            }
            return Ok(first);
        }

        let owner = if let Some(owner) = active {
            owner
        } else {
            let key = format!(
                "client-provider/{}",
                HEXLOWER.encode(&hash(&[request.cert]))
            );
            let marker = self.host.records.get(&key)?;
            &self
                .protocol
                .select(
                    |key| request.fields.get(key).map(String::as_str),
                    marker.as_deref(),
                )
                .ok_or(ActionError::Disabled)?
                .owner
        };
        self.protocol
            .matching(&request.source)
            .find(|(p, _)| p.owner == owner)
            .ok_or(ActionError::Disabled)
    }

    pub(crate) fn action(
        &self,
        request: Request<'_>,
    ) -> Result<(sdk::Response, Decision), ActionError> {
        let (p, route) = self.resolve_action(&request)?;
        self.action_on(request, p, route, None)
            .map(|(response, decision, _)| (response, decision))
    }

    pub(crate) fn action_on(
        &self,
        request: Request<'_>,
        p: &Installed,
        route: &Route,
        sessions: Option<&dyn SessionView>,
    ) -> Result<(sdk::Response, Decision, metadata::Extra), ActionError> {
        let selected = request
            .session
            .filter(|s| s.live() && s.owner() == Some(&p.owner) && route.scope == Scope::Connected);
        if matches!(
            route.target,
            Target::ConfiguredShortcut | Target::ShortcutNames
        ) && request
            .session
            .and_then(Connection::owner)
            .is_some_and(|owner| owner != p.owner)
        {
            return Err(ActionError::Disabled);
        }
        if matches!(route.target, Target::Adjust(_)) && selected.is_none() {
            return Err(ActionError::Disabled);
        }
        let epoch = selected.map(Connection::epoch);
        let settings = p.settings().map_err(|_| ActionError::Unavailable)?;
        let record = self.check_action(p, route, &request, settings.revision)?;
        // Peer input stays subject to max_body. Only the queue can supply
        // encoded observations on this host-only, zero-input source.
        let frame = match request.queued {
            Some(Queued::Frame { frame, .. }) => Some(frame),
            _ => None,
        };
        let datagrams = matches!(route.target, Target::Datagrams);
        if datagrams {
            if !matches!(request.source, Source::FrameSent)
                || frame.is_none()
                || selected.is_none()
                || !(1..=sdk::MAX_PACKET).contains(&request.body.len())
            {
                return Err(ActionError::BadRequest);
            }
        } else if request.body.len() > route.max_body {
            return Err(ActionError::BadRequest);
        }
        // Resolve and authorize the import before any provider or layer sees
        // the action. The provider never gets the service bytes or a handle.
        let service = if matches!(route.target, Target::Service { .. }) {
            Some(self.protocol.resource(p, route).ok_or_else(|| {
                ActionError::forbidden(403, "The host did not grant this provider operation")
            })?)
        } else {
            None
        };
        let mut hooks = hooks::Observation::begin(self, request.context, &route.operation, true);
        let control = matches!(
            request.source,
            Source::Control(_)
                | Source::Negotiated { .. }
                | Source::Interval { .. }
                | Source::FrameSent
        );
        let interval = matches!(request.source, Source::Interval { .. });
        let guard = |error| match error {
            Failure::Deny(reason, cause) => ActionError::Denied(403, reason, cause),
            _ => ActionError::Unavailable,
        };
        if self.protocol.hooks.enabled() {
            hooks.verified(request.cert, request.session.is_some_and(|s| s.live()));
        }
        let result = (|| {
            if self.protocol.hooks.enabled() {
                hooks.check(Stage::BeforeAction, None).map_err(guard)?;
            }
            let revalidate = || {
                hooks.revalidate().map_err(guard)?;
                if service.is_some() && self.protocol.resource(p, route).is_none() {
                    return Err(ActionError::forbidden(
                        403,
                        "The service grant is no longer available",
                    ));
                }
                if self.check_action(p, route, &request, settings.revision)? != record {
                    return Err(ActionError::forbidden(
                        403,
                        "Access changed during the request",
                    ));
                }
                Ok(())
            };
            if self.protocol.hooks.enabled() {
                revalidate()?;
            }
            let current = || sessions.and_then(|s| s.visible_game(request.cert));
            let catalog = match &route.target {
                Target::Catalog { offset } => {
                    let start = request
                        .fields
                        .get(offset)
                        .map(|n| n.parse::<u32>())
                        .transpose()
                        .map_err(|_| ActionError::BadRequest)?
                        .unwrap_or_default();
                    Some(self.client_library(p, Some(start as usize), current())?)
                }
                Target::Library { .. } => Some(self.client_library(p, None, current())?),
                _ => None,
            };
            if catalog.is_some() {
                revalidate()?;
            }
            let segment_sample = datagrams && request.body.len() > sdk::MAX_INLINE;
            let range = request.metadata.range(&route.target)?;
            let available = if matches!(route.target, Target::Availability) {
                #[cfg(not(any(target_os = "linux", all(windows, target_arch = "x86_64"))))]
                return Err(ActionError::Disabled);
                #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
                {
                    let grants = self.advertised_grants(self.protocol.grants(&record), true);
                    let has_commands = settings
                        .shortcuts
                        .as_ref()
                        .and_then(Value::as_str)
                        .and_then(actions::commands)
                        .is_some_and(|list| !list.is_empty());
                    let available =
                        self.protocol
                            .operations_for(Some(p), grants, has_commands, |op| {
                                self.protocol.permits(&record, op)
                            });
                    // A service readiness check can overlap a permission change.
                    revalidate()?;
                    available
                }
            } else {
                BTreeSet::new()
            };
            let live = || {
                sessions
                    .ok_or(ActionError::Disabled)?
                    .live_streams(request.cert, &p.owner)
                    .ok_or(ActionError::SnapshotChanged)
            };
            let streams = if matches!(route.target, Target::LiveStreams) {
                let streams = live()?;
                revalidate()?;
                streams
            } else {
                BTreeMap::new()
            };
            let mut input = ActionRequest {
                streams,
                available,
                range,
                numbers: request.metadata.inputs(&route.target, request.body)?,
                choices: request.metadata.choices(&route.target)?,
                shortcuts: if matches!(route.target, Target::ShortcutNames) {
                    request
                        .session
                        .ok_or(ActionError::Disabled)?
                        .shortcut_names(self)
                        .map_err(|_| ActionError::ShortcutUnavailable)?
                } else {
                    Vec::new()
                },
                catalog,
                channels: selected.map(Connection::channels).unwrap_or_default(),
                negotiated: selected
                    .map(Connection::negotiated_numbers)
                    .unwrap_or_default(),
                connection: selected.map(Connection::handle),
                device_handle: p.device_handle(request.cert),
                tuning: selected.and_then(Connection::tuning),
                frame,
                datagrams: Vec::new(),
                received_ns: match request.queued {
                    Some(Queued::Control {
                        received_ns: Some(time),
                        ..
                    }) if matches!(request.source, Source::Negotiated { .. })
                        && selected.is_some()
                        && p.manifest.routes.iter().any(|r| {
                            matches!(r.target, Target::Datagrams)
                                && self.protocol.permits(&record, &r.operation)
                        }) =>
                    {
                        Some(time)
                    }
                    _ => None,
                },
                parameters: route
                    .source
                    .parameters(&request.source)
                    .ok_or(ActionError::BadRequest)?,
                operation: route.operation.clone(),
                fields: p.public_fields(|key| request.fields.get(key).map(String::as_str)),
                attributes: p.attributes(&record),
                settings: settings.values,
                connected: request.session.is_some_and(|s| s.live()),
                control,
                size: request.body.len(),
                transfer: None,
                body: if service.is_some()
                    || segment_sample
                    || matches!(route.target, Target::Object { .. } | Target::Packet { .. })
                {
                    Vec::new()
                } else {
                    request.body.to_vec()
                },
            };
            let extra = metadata::Extra::from_query(&route.target, &input.fields)?;
            let Completion {
                result: action,
                decision: handler,
            } = if segment_sample {
                // Read-only. The transport requires a positive reply bound.
                objects::call(p, &mut input, request.body, 1, revalidate)?
            } else if let Target::Object { max_reply, .. }
            | Target::Packet { max_reply }
            | Target::Library { max_reply } = route.target
            {
                objects::call(p, &mut input, request.body, max_reply, revalidate)?
            } else {
                p.reported(sdk::ACTION, &input)
                    .ok_or(ActionError::Unavailable)?
            };
            if matches!(
                action,
                Action::Denied | Action::Invalid | Action::Unavailable | Action::Problem { .. }
            ) && handler.explanation().is_none()
            {
                report_violation(
                    &p.logger,
                    "client.action",
                    "The handler skipped an operation without an explanation",
                    "The request fails and no service or shortcut is invoked",
                );
                return Err(ActionError::Unavailable);
            }
            if service.is_none() {
                revalidate()?;
            }
            // Never release a status body for a retired PLAY or reuse it
            // for the next connection of the same paired device.
            if matches!(route.target, Target::LiveStreams) && live()? != input.streams {
                return Err(ActionError::SnapshotChanged);
            }
            if !vibeshine_sdk_security::client::permits_action(
                &route.target,
                &action,
                frame.is_some(),
            ) {
                report_violation(
                    &p.logger,
                    "client.action",
                    if frame.is_some() {
                        "An observer returned an effect"
                    } else {
                        "The callback requested an effect outside its configured route"
                    },
                    "The host ignores this response and continues the stream",
                );
                return Err(ActionError::Unavailable);
            }
            let (text, decision) = match (action, &route.target) {
                (Action::Problem { status, body }, target) if !control => {
                    let limit = match target {
                        Target::Handler
                        | Target::Availability
                        | Target::LiveStreams
                        | Target::Catalog { .. }
                        | Target::Cover
                        | Target::Adjust(_) => sdk::MAX_INLINE,
                        Target::Object { max_reply, .. } | Target::Library { max_reply } => {
                            (*max_reply).min(sdk::MAX_INLINE)
                        }
                        _ => return Err(ActionError::Unavailable),
                    };
                    if let sdk::ProblemStatus::RangeNotSatisfiable { length } = status
                        && !range.is_some_and(|r| r.resolve(length).is_none())
                    {
                        return Err(ActionError::Unavailable);
                    }
                    if !body.is_object()
                        || !handler.explanation().is_some_and(|w| {
                            w.action == vibeshine_sdk::logging::FailureAction::Degrade
                        })
                    {
                        return Err(ActionError::Unavailable);
                    }
                    let json = body.to_string();
                    if json.len() > limit {
                        return Err(ActionError::Unavailable);
                    }
                    return Err(ActionError::Problem(status, json));
                }
                (Action::Cover(id), Target::Cover) => {
                    let cover = self.client_cover(id)?.ok_or(ActionError::Missing)?;
                    (sdk::Response::new(sdk::Content::Png, cover.bytes), handler)
                }
                (
                    Action::Reply(text),
                    Target::Handler
                    | Target::Availability
                    | Target::LiveStreams
                    | Target::Catalog { .. }
                    | Target::ShortcutNames,
                ) if !interval && text.len() <= sdk::MAX_INLINE => {
                    (sdk::Response::text(text), handler)
                }
                (Action::Idle, _)
                    if interval
                        || frame.is_some()
                        || matches!(request.source, Source::Negotiated { .. })
                            && matches!(
                                route.target,
                                Target::Packet { .. } | Target::Handler | Target::Adjust(_)
                            ) =>
                {
                    (sdk::Response::text(""), handler)
                }
                (
                    Action::AdjustAndRespond {
                        adjustment,
                        response,
                    },
                    Target::Adjust(kind),
                ) if !control
                    && adjustment.kind() == *kind
                    && matches!(response.status, sdk::Success::Ok | sdk::Success::Accepted)
                    && adjustment_reply(&response) =>
                {
                    // Validate the entire proposed reply before submitting
                    // anything. Only this HTTP worker waits for the receipt.
                    selected.ok_or(ActionError::Disabled)?.adjust(
                        adjustment,
                        input.tuning,
                        epoch.ok_or(ActionError::Disabled)?,
                        response.status == sdk::Success::Ok,
                    )?;
                    (response, handler)
                }
                // A report can be complete without requesting a change.
                (Action::Respond(response), Target::Adjust(_))
                    if !control
                        && response.status == sdk::Success::Ok
                        && adjustment_reply(&response) =>
                {
                    (response, handler)
                }
                (Action::Adjust(value), Target::Adjust(kind)) if value.kind() == *kind => {
                    let session = selected.ok_or(ActionError::Disabled)?;
                    session.adjust(
                        value,
                        input.tuning,
                        epoch.ok_or(ActionError::Disabled)?,
                        false,
                    )?;
                    let mut response = sdk::Response::text("");
                    response.status = sdk::Success::Accepted;
                    (response, handler)
                }
                (
                    Action::Emit {
                        channel,
                        kind,
                        body,
                    },
                    Target::Handler | Target::Packet { .. },
                ) => {
                    if !matches!(route.target, Target::Packet { .. })
                        && body.len() > sdk::MAX_INLINE
                    {
                        return Err(ActionError::Unavailable);
                    }
                    if let Source::Negotiated {
                        channel: expected, ..
                    }
                    | Source::Interval {
                        channel: expected, ..
                    } = &request.source
                        && *expected != channel
                    {
                        return Err(ActionError::Disabled);
                    }
                    let session = selected.ok_or(ActionError::Disabled)?;
                    session
                        .emit(
                            &route.operation,
                            &channel,
                            kind,
                            body,
                            epoch.ok_or(ActionError::Disabled)?,
                        )
                        .ok_or(ActionError::Unavailable)?;
                    (sdk::Response::text(""), handler)
                }
                (
                    Action::Respond(response),
                    Target::Handler
                    | Target::Availability
                    | Target::LiveStreams
                    | Target::Catalog { .. }
                    | Target::ShortcutNames,
                ) if !control && valid_response(&response, sdk::MAX_INLINE) => (response, handler),
                (
                    Action::Respond(response),
                    Target::Object { max_reply, .. } | Target::Library { max_reply },
                ) if !control && valid_response(&response, *max_reply) => (response, handler),
                (Action::Forward, Target::Service { operation, .. }) => {
                    let service = service.ok_or(ActionError::Unavailable)?;
                    // Other providers can share this resource. Acquire its
                    // slot without holding a pin or stream lock, then verify
                    // current authority before releasing bytes to the service.
                    let invoke = service
                        .layer
                        .reserve_until(Instant::now() + Duration::from_secs(3))
                        .map_err(|_| ActionError::Unavailable)?;
                    revalidate()?;
                    let reply = invoke(Call::Invoke {
                        caller: p.owner.clone(),
                        parameters: input.parameters,
                        fields: input.fields,
                        device_handle: input.device_handle,
                        operation: operation.clone(),
                        body: request.body.to_vec(),
                    })
                    .map_err(|_| ActionError::Unavailable)?;
                    let ResultValue::Invoked(reply) = reply else {
                        return Err(ActionError::Unavailable);
                    };
                    let decision = reply.decision.clone();
                    let success = reply.result.is_ok();
                    let result = self
                        .protocol
                        .check("client.service", reply, success)
                        .ok_or(ActionError::Unavailable)?;
                    match result {
                        Ok(text) if valid_response(&text, sdk::MAX_BODY) => (
                            text,
                            if decision.explanation().is_some() {
                                decision
                            } else {
                                handler
                            },
                        ),
                        Err(ServiceError::Invalid) => return Err(ActionError::BadRequest),
                        _ => return Err(ActionError::Unavailable),
                    }
                }
                (Action::Shortcut(index), Target::ConfiguredShortcut) => {
                    let session = request.session.ok_or(ActionError::Unavailable)?;
                    session
                        .shortcut(self, index)
                        .map_err(|_| ActionError::ShortcutUnavailable)?;
                    (sdk::Response::text(""), handler)
                }
                (Action::Invalid, _) => return Err(ActionError::BadRequest),
                (Action::Denied, _) => return Err(ActionError::Declined),
                _ => return Err(ActionError::Unavailable),
            };
            let spec = match &route.target {
                Target::Object { headers, .. } => headers.as_deref(),
                _ => None,
            };
            let extra = extra.project(spec, range, &text)?;
            revalidate()?;
            if p.manifest.remember_on.contains(&route.operation)
                && request.session.and_then(Connection::owner).is_none()
            {
                self.remember_owner(request.cert, p);
            }
            Ok((text, decision, extra))
        })();
        if self.protocol.hooks.enabled() {
            hooks.finish(
                Stage::AfterAction,
                match result {
                    Ok(_) => Outcome::Completed,
                    Err(ActionError::Denied(..) | ActionError::Declined) => Outcome::Denied,
                    Err(_) => Outcome::Failed,
                },
            );
        }
        result
    }
}

#[cfg(not(any(target_os = "linux", all(windows, target_arch = "x86_64"))))]
impl Pairing {
    fn client_library(
        &self,
        _: &Installed,
        _: Option<usize>,
        _: Option<u32>,
    ) -> Result<sdk::LibraryPage, ActionError> {
        Err(ActionError::Disabled)
    }

    fn client_cover(&self, _: u32) -> Result<Option<crate::artwork::Cover>, ActionError> {
        Err(ActionError::Disabled)
    }
}
