//! Authenticated client extension dispatch. A provider gets only the
//! selected operation and its declared inputs, never the transport.
use super::*;
use crate::client::{
    hooks::Observation,
    routes::{ActionError, Request},
    validation::public_field,
};
use vibeshine_sdk::client::{
    Content, Fields, Response, Source, Success,
    hooks::{Outcome, Stage},
    operations,
};

fn action_outcome<T>(result: &Result<T, ActionError>) -> Outcome {
    match result {
        Ok(_) => Outcome::Completed,
        Err(ActionError::Denied(..) | ActionError::Declined) => Outcome::Denied,
        Err(_) => Outcome::Failed,
    }
}

impl PairingHandler {
    pub(super) fn observed_dispatch<T>(
        &self,
        incoming: Incoming<'_>,
        run: impl FnOnce() -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        if !self.pairing.protocol.hooks.enabled() {
            return run();
        }
        let Incoming {
            context,
            transport: wire,
            target,
            ..
        } = incoming;
        let path = target.split('?').next().unwrap_or_default();
        let (op, stages) = match launch_route(path).0 {
            "/pair" => (
                operations::PAIR,
                Some((Stage::BeforePair, Stage::AfterPair)),
            ),
            "/unpair" => (operations::FORGET, None),
            "/serverinfo" => (
                operations::DISCOVER,
                Some((Stage::BeforeDiscovery, Stage::AfterDiscovery)),
            ),
            "/applist" => (
                operations::CATALOG,
                Some((Stage::BeforeCatalog, Stage::AfterCatalog)),
            ),
            "/appasset" => (
                operations::ASSET,
                Some((Stage::BeforeCatalog, Stage::AfterCatalog)),
            ),
            "/launch" => (operations::LAUNCH, None),
            "/resume" => (operations::RESUME, None),
            "/cancel" => (operations::CANCEL, None),
            "/pyrowave-bandwidth-probe" | "/pyrowave-udp-probe" => (operations::PROBE, None),
            _ => return run(),
        };
        let mut event = Observation::begin(
            &self.pairing,
            context,
            op,
            matches!(wire, Transport::Https(_)),
        );
        let mut entered = false;
        let result = (|| {
            event.authenticate(wire.leaf().ok())?;
            event.check(Stage::BeforeDispatch, None)?;
            if let Some((before, _)) = stages {
                entered = true;
                event.check(before, None)?;
            }
            run()
        })();
        let outcome = match &result {
            Ok(_) => Outcome::Completed,
            #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
            Err(Failure::Terminated(_)) => Outcome::Completed,
            Err(Failure::Deny(..) | Failure::PairingDisabled) => Outcome::Denied,
            #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
            Err(Failure::Forbidden(_)) => Outcome::Denied,
            Err(_) => Outcome::Failed,
        };
        if entered && let Some((_, after)) = stages {
            event.finish(after, outcome);
        }
        event.finish(Stage::AfterDispatch, outcome);
        result
    }

    pub(super) fn dispatch_extension(
        &self,
        incoming: Incoming<'_>,
        source: Source,
        fallback_operation: &str,
        body: &[u8],
        metadata: metadata::Received,
    ) -> Result<(Response, Decision, metadata::Extra), ActionError> {
        let Incoming {
            context,
            transport: wire,
            target,
            ..
        } = incoming;
        let map = |error| match error {
            Failure::Deny(code, detail) => ActionError::Denied(401, code, detail),
            _ => ActionError::Unavailable,
        };
        #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
        let stream = wire
            .leaf()
            .ok()
            .and_then(|cert| self.sessions.as_ref().and_then(|s| s.connected(cert)));
        // Bind the operation once. Hooks also observe failed authentication
        // and malformed requests, which never enter a protocol or service.
        let selection = (|| {
            let cert = wire.leaf().map_err(map)?;
            if !self.pairing.host.trusted(cert)? {
                return Err(ActionError::Denied(
                    401,
                    ReasonCode::AuthInvalid,
                    "A paired TLS certificate is required",
                ));
            }
            let query = target.split_once('?').map_or("", |(_, query)| query);
            let mut fields = Fields::new();
            for (key, value) in form_urlencoded::parse(query.as_bytes()) {
                if !public_field(&key)
                    || fields.len() >= 32
                    || value.len() > 1024
                    || fields
                        .insert(key.into_owned(), value.into_owned())
                        .is_some()
                {
                    return Err(ActionError::BadRequest);
                }
            }
            #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
            let session = stream
                .as_deref()
                .map(|s| s as &dyn crate::client::routes::Connection);
            #[cfg(not(any(target_os = "linux", all(windows, target_arch = "x86_64"))))]
            let session = None;
            let request = Request {
                queued: None,
                metadata,
                context,
                cert,
                source,
                fields,
                body,
                session,
            };
            let (provider, route) = self.pairing.resolve_action(&request)?;
            Ok((request, provider, route))
        })();
        let op = selection
            .as_ref()
            .map_or(fallback_operation, |(_, _, route)| &route.operation);
        let mut event = Observation::begin(
            &self.pairing,
            context,
            op,
            matches!(wire, Transport::Https(_)),
        );
        let hooks = self.pairing.protocol.hooks.enabled();
        let result = (|| {
            if hooks {
                event.authenticate(wire.leaf().ok()).map_err(map)?;
            }
            let (request, provider, route) = selection?;
            if hooks {
                event.check(Stage::BeforeDispatch, None).map_err(map)?;
            }
            use vibeshine_sdk::client::Target;
            let (op, before, after) = match route.target {
                Target::Catalog { .. } | Target::Library { .. } => (
                    operations::CATALOG,
                    Stage::BeforeCatalog,
                    Stage::AfterCatalog,
                ),
                Target::Cover => (operations::ASSET, Stage::BeforeCatalog, Stage::AfterCatalog),
                Target::Availability | Target::LiveStreams => (
                    operations::DISCOVER,
                    Stage::BeforeDiscovery,
                    Stage::AfterDiscovery,
                ),
                _ => return self.pairing.action_on(request, provider, route, None),
            };
            #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
            if self.sessions.is_none() {
                return Err(ActionError::Disabled);
            }
            let mut resource = Observation::begin(&self.pairing, context, op, true);
            let mut entered = false;
            let reply = (|| {
                if hooks {
                    resource.authenticate(Some(request.cert)).map_err(map)?;
                    resource.check(Stage::BeforeDispatch, None).map_err(map)?;
                    entered = true;
                    resource.check(before, None).map_err(map)?;
                }
                #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
                let sessions = self
                    .sessions
                    .as_deref()
                    .map(|s| s as &dyn crate::client::routes::SessionView);
                #[cfg(not(any(target_os = "linux", all(windows, target_arch = "x86_64"))))]
                let sessions = None;
                self.pairing.action_on(request, provider, route, sessions)
            })();
            if hooks {
                let outcome = action_outcome(&reply);
                if entered {
                    resource.finish(after, outcome);
                }
                resource.finish(Stage::AfterDispatch, outcome);
            }
            reply
        })();
        if hooks {
            event.finish(Stage::AfterDispatch, action_outcome(&result));
        }
        result
    }

    pub(super) fn reply_extension(
        &self,
        wire: Transport,
        result: Result<(Response, Decision, metadata::Extra), ActionError>,
        condition: Option<&str>,
        logger: &Logger,
    ) -> Result<Decision, Error> {
        let warn = |reason: &str, audit| {
            let mut warning = Warning::new(
                "Paired operation unavailable",
                reason,
                "This request fails without affecting the stream",
            )
            .for_operation("client.action", FailureAction::FailOperation);
            warning.audit_id = audit;
            Decision::explained(logger, warning)
        };
        match result {
            Ok((response, decision, extra)) => {
                let mime = match response.content {
                    Content::Text => "text/plain; charset=utf-8",
                    Content::Json => "application/json",
                    Content::Png => "image/png",
                    Content::Jpeg => "image/jpeg",
                    Content::Webp => "image/webp",
                    Content::Binary => "application/octet-stream",
                };
                let tag = response.etag.as_deref();
                let status = match response.status {
                    Success::Ok | Success::Partial { .. } if tag.is_some() && tag == condition => {
                        304
                    }
                    Success::Ok => 200,
                    Success::Partial { .. } => 206,
                    Success::Created => 201,
                    Success::Accepted => 202,
                    Success::NoContent => 204,
                };
                let body = if status == 304 {
                    &[][..]
                } else {
                    &response.body
                };
                wire.representation(
                    status,
                    mime,
                    body,
                    tag,
                    None,
                    (status != 304).then_some(&extra),
                )?;
                Ok(decision)
            }
            Err(ActionError::Problem(status, body)) => {
                use vibeshine_sdk::client::ProblemStatus;
                let mut extra = None;
                let code = match status {
                    ProblemStatus::BadRequest => 400,
                    ProblemStatus::NotFound => 404,
                    ProblemStatus::Conflict => 409,
                    ProblemStatus::PreconditionFailed => 412,
                    ProblemStatus::RangeNotSatisfiable { length } => {
                        extra = Some(metadata::Extra::unsatisfied(length));
                        416
                    }
                    ProblemStatus::UnprocessableContent => 422,
                    ProblemStatus::TooManyRequests => 429,
                    ProblemStatus::Unavailable => 503,
                };
                let decision = warn("The handler reported an application error", None);
                wire.representation(
                    code,
                    "application/json",
                    body.as_bytes(),
                    None,
                    None,
                    extra.as_ref(),
                )?;
                Ok(decision)
            }
            Err(ActionError::Denied(status, reason, cause)) => self.refuse(
                wire,
                status,
                Condition::new(reason).with_error(cause),
                HostEvidence::VerifiedSecurityViolation,
                RefusalSubject::Extension,
                warn,
            ),
            Err(error) => {
                let decision = warn(error.reason(), None);
                let status = match error {
                    ActionError::Disabled | ActionError::Missing => 404,
                    ActionError::Declined => 403,
                    ActionError::BadRequest => 400,
                    ActionError::Unconfirmed | ActionError::SnapshotChanged => 503,
                    _ => 500,
                };
                wire.text(status, "", None)?;
                Ok(decision)
            }
        }
    }
}
