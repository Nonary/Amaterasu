//! A single authorized action, with independent bounded frames for its data.
//! Neither the worker, a layer nor a transfer ID can select another resource.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
use vibeshine_sdk::outcome::Disposition;

pub(super) fn call(
    provider: &Installed,
    input: &mut ActionRequest,
    body: &[u8],
    max_reply: usize,
    revalidate: impl Fn() -> Result<(), ActionError>,
) -> Result<Completion<Action>, ActionError> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let catalog = input
        .catalog
        .take()
        .map(|page| serde_json::to_vec(&page))
        .transpose()
        .map_err(|_| ActionError::Unavailable)?;
    if let Some(bytes) = &catalog {
        if body.len() > sdk::MAX_INLINE
            || input.body != body
            || input.control
            || bytes.len() > sdk::MAX_BODY
        {
            return Err(ActionError::Unavailable);
        }
        input.size = bytes.len();
    }
    input.transfer = Some(sdk::Transfer {
        id,
        max_reply,
        catalog: catalog.is_some(),
    });
    let body = catalog.as_deref().unwrap_or(body);
    let deadline = Instant::now() + Duration::from_secs(3);
    let check = || {
        revalidate()?;
        if Instant::now() >= deadline {
            return Err(ActionError::Unavailable);
        }
        Ok(())
    };
    let segment = |offset, bytes| {
        check()?;
        let reply = provider
            .reported_method(
                sdk::SEGMENT,
                &sdk::Segment {
                    id,
                    offset,
                    bytes,
                    operation: input.operation.clone(),
                    device_handle: input.device_handle.clone(),
                },
            )
            .ok_or(ActionError::Unavailable)?;
        if reply.decision.disposition() != Disposition::Fulfilled {
            return Err(ActionError::Unavailable);
        }
        Ok(reply.result)
    };
    for (i, part) in body.chunks(sdk::CHUNK).enumerate() {
        if !segment(i * sdk::CHUNK, Some(part.to_vec()))?.is_empty() {
            return Err(ActionError::Unavailable);
        }
    }
    check()?;
    let mut reply = provider
        .reported(sdk::ACTION, input)
        .ok_or(ActionError::Unavailable)?;
    let download = |size: usize| {
        if size > max_reply || size <= sdk::MAX_INLINE {
            return Err(ActionError::Unavailable);
        }
        let mut body = Vec::with_capacity(size);
        while body.len() < size {
            let bytes = segment(body.len(), None)?;
            if bytes.len() != (size - body.len()).min(sdk::CHUNK) {
                return Err(ActionError::Unavailable);
            }
            body.extend(bytes);
        }
        Ok(body)
    };
    reply.result = match reply.result {
        Action::Download { mut head, size } if !input.control && head.body.is_empty() => {
            head.body = download(size)?;
            Action::Respond(head)
        }
        Action::PacketDownload {
            channel,
            kind,
            size,
        } if input.control => Action::Emit {
            channel,
            kind,
            body: download(size)?,
        },
        Action::Download { .. } | Action::PacketDownload { .. } => {
            return Err(ActionError::Unavailable);
        }
        Action::Emit { ref body, .. } if body.len() > max_reply => {
            return Err(ActionError::Unavailable);
        }
        action => action,
    };
    check()?;
    Ok(reply)
}
