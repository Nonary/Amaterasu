//! One USB/IP export per live PLAY. The operator opts into a specific VID:PID
//! from a trusted paired client. These IDs select a device, they do not prove
//! its identity or restrict the interfaces a composite USB device can present.
use super::*;
use crate::client::{routes::ActionError, stream::Session};
use std::sync::atomic::Ordering;

pub(super) const PATH: &str = "/usbip/v1";

pub(super) fn upgrade(req: &httparse::Request<'_, '_>) -> bool {
    let exactly = |name: &str, value: &[u8]| {
        let mut fields = req
            .headers
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case(name));
        fields
            .next()
            .is_some_and(|h| h.value.eq_ignore_ascii_case(value))
            && fields.next().is_none()
    };
    req.method == Some("GET")
        && req.version == Some(1)
        && exactly("Connection", b"Upgrade")
        && exactly("Upgrade", b"sdk-usbip/1")
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
struct Device(u16, u16);

impl Device {
    fn parse(vendor: &str, product: &str) -> Option<Self> {
        fn id(text: &str) -> Option<u16> {
            if text.len() != 4 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            u16::from_str_radix(text, 16).ok()
        }
        Some(Self(id(vendor)?, id(product)?))
    }

    fn requested(query: &str) -> Option<Self> {
        let (a, b) = query.split_once('&')?;
        let (vid, pid) = if a.starts_with("vid=") {
            (a, b)
        } else {
            (b, a)
        };
        Self::parse(vid.strip_prefix("vid=")?, pid.strip_prefix("pid=")?)
    }

    fn permitted(self, operator: Option<&str>) -> bool {
        operator
            .and_then(|s| s.split_once(':'))
            .and_then(|(v, p)| Self::parse(v, p))
            == Some(self)
    }
}

// Hold the slot through SDK cleanup. A policy edit invalidates this particular
// lease even if the controller grant is restored between two receiver polls.
pub(super) struct Lease {
    session: Arc<Session>,
    epoch: u32,
    #[cfg(target_os = "macos")]
    device: Device,
    #[cfg(target_os = "macos")]
    receiver: streaming_usbip::macos::MacUsbIp,
}

impl Lease {
    fn acquire(
        session: Arc<Session>,
        device: Device,
        operator: Option<&str>,
    ) -> Result<Self, Failure> {
        let epoch = session.channels.epoch();
        if !session.live() || !session.controller_allowed() || !device.permitted(operator) {
            return Err(Failure::Forbidden(
                "USB forwarding is not authorized for this device and session",
            ));
        }
        if session.usbip_active.swap(true, Ordering::AcqRel) {
            return Err(Failure::Conflict);
        }
        Ok(Self {
            session,
            epoch,
            #[cfg(target_os = "macos")]
            device,
            #[cfg(target_os = "macos")]
            receiver: Default::default(),
        })
    }

    fn live(&self) -> bool {
        self.session.live()
            && self.session.controller_allowed()
            && self.session.channels.epoch() == self.epoch
    }

    fn available(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.receiver.available()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.session.usbip_active.store(false, Ordering::Release);
    }
}

impl PairingHandler {
    pub(super) fn authorize_usbip(&self, incoming: Incoming<'_>) -> Result<Lease, Failure> {
        let leaf = incoming.transport.leaf()?;
        if !self.pairing.host.trusted(leaf)? {
            return Err(Failure::Deny(
                ReasonCode::AuthInvalid,
                "Unpaired TLS certificate",
            ));
        }
        let (_, query) = incoming.target.split_once('?').ok_or(Failure::Invalid)?;
        let device = Device::requested(query).ok_or(Failure::Invalid)?;
        let session = self
            .sessions
            .as_ref()
            .and_then(|s| s.connected(leaf))
            .ok_or(Failure::Forbidden(
                "USB forwarding requires a live stream for this certificate",
            ))?;
        let operator = std::env::var("AMATERASU_USBIP_DEVICE").ok();
        let lease = Lease::acquire(session, device, operator.as_deref())?;
        if !lease.available() {
            return Err(Failure::StreamTargetUnavailable(
                "The signed USB/IP receiver is unavailable",
            ));
        }
        Ok(lease)
    }

    pub(super) fn reply_usbip(
        &self,
        wire: Transport,
        result: Result<Lease, Failure>,
        logger: &Logger,
    ) -> Result<Decision, Error> {
        let error = match result {
            Err(Failure::Deny(code, cause)) => ActionError::Denied(401, code, cause),
            Err(Failure::Forbidden(cause)) => {
                ActionError::Denied(403, ReasonCode::AuthorizationDenied, cause)
            }
            Err(Failure::Invalid) => ActionError::BadRequest,
            Err(Failure::Conflict) => {
                ActionError::Problem(vibeshine_sdk::client::ProblemStatus::Conflict, "{}".into())
            }
            Err(Failure::StreamTargetUnavailable(_)) => ActionError::Unconfirmed,
            Err(_) => ActionError::Unavailable,
            Ok(lease) if !lease.live() || self.stopping.load(Ordering::Acquire) => {
                ActionError::SnapshotChanged
            }
            #[cfg(not(target_os = "macos"))]
            Ok(_) => ActionError::Disabled,
            #[cfg(target_os = "macos")]
            Ok(lease) => {
                let Transport::Https(mut tls) = wire else {
                    return Err("USB/IP requires an authenticated TLS connection".into());
                };
                vibeshine::PluginNetwork::upgrade_tcp(tls.sock.as_mut())?;
                tls.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: sdk-usbip/1\r\n\r\n")?;
                tls.flush()?;
                let stopping = self.stopping.clone();
                let Device(vid, pid) = lease.device;
                let receiver = lease.receiver.clone();
                return Ok(
                    match receiver.forward(tls, vid, pid, move || {
                        !stopping.load(Ordering::Acquire) && lease.live()
                    }) {
                        Ok(()) => Decision::fulfilled(),
                        Err(_) => Decision::explained(
                            logger,
                            Warning::new(
                                "USB forwarding ended",
                                "The USB/IP receiver or paired connection stopped",
                                "The game stream remains independent of USB forwarding",
                            )
                            .for_operation("client.usbip", FailureAction::FailOperation),
                        ),
                    },
                );
            }
        };
        self.reply_extension(wire, Err(error), None, logger)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::access::{CONTROLLER, Grants, VIEW};

    #[test]
    fn usbip_requires_exact_vid_pid_and_explicit_consent() {
        let device = Device(0x054c, 0x0ce6);
        for query in ["vid=054c&pid=0ce6", "pid=0CE6&vid=054C"] {
            assert_eq!(Device::requested(query), Some(device));
        }
        for query in [
            "vid=054c",
            "vid=054c&pid=0ce6&vid=054c",
            "vid=054c&pid=0ce6&bus=1",
            "vid=054c&vid=0ce6",
            "vid=+54c&pid=0ce6",
            "vid=54c&pid=0ce6",
            "vid=054c&pid=0ceg",
        ] {
            assert_eq!(Device::requested(query), None, "{query}");
        }
        assert!(device.permitted(Some("054C:0ce6")));
        for selection in [
            None,
            Some(""),
            Some("*"),
            Some("054c:*"),
            Some("054c:0ce6 "),
            Some("054c:0df2"),
        ] {
            assert!(!device.permitted(selection));
        }
    }

    #[test]
    fn usbip_lease_is_exclusive_and_revoked_per_play_generation() {
        let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
        let client = pairing.request_client(None, "/launch", |_| None).unwrap();
        let session = Arc::new(Session::new(client, Default::default()));
        let device = Device(0x054c, 0x0ce6);
        let open = || Lease::acquire(session.clone(), device, Some("054c:0ce6"));
        assert!(matches!(open(), Err(Failure::Forbidden(_))));
        session.connected.store(true, Ordering::Release);
        assert!(matches!(
            Lease::acquire(session.clone(), device, None),
            Err(Failure::Forbidden(_))
        ));
        assert!(matches!(
            Lease::acquire(session.clone(), device, Some("054c:0df2")),
            Err(Failure::Forbidden(_))
        ));
        let lease = open().ok().unwrap();
        assert!(lease.live());
        assert!(matches!(open(), Err(Failure::Conflict)));
        session.update(Grants(VIEW));
        assert!(!lease.live());
        session.update(Grants(VIEW | CONTROLLER));
        assert!(!lease.live());
        drop(lease);
        session.update(Grants(VIEW));
        assert!(matches!(open(), Err(Failure::Forbidden(_))));
        session.update(Grants(VIEW | CONTROLLER));
        let next = open().ok().unwrap();
        session.cancelled.store(true, Ordering::Release);
        assert!(!next.live());
    }
}
