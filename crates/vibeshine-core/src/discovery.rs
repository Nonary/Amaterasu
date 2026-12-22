//! DNS-SD advertisement for the managed Moonlight service.
use mdns_sd::{DaemonEvent, IfKind, Receiver, ServiceDaemon, ServiceInfo};
use vibeshine::plugin_cleanup::CLEANUP_GRACE;

use crate::{Error, Pairing};

const SERVICE: &str = "_nvstream._tcp.local.";

pub struct Advertisement {
    publisher: Option<Publisher>,
}

struct Publisher {
    daemon: ServiceDaemon,
    events: Option<Receiver<DaemonEvent>>,
    service: Option<ServiceInfo>,
}

impl Advertisement {
    pub fn start(pairing: &Pairing, http_port: u16) -> Result<Self, Error> {
        let mut advertisement = Self { publisher: None };
        advertisement.refresh(pairing, http_port)?;
        if advertisement.publisher.is_none() {
            let logger = vibeshine_module_state::diagnostic_logger("moonlight-discovery");
            let _ = logger.log_warning(
                "Moonlight LAN discovery disabled",
                "The operator turned off LAN advertisement",
                "The host starts without mDNS. Clients can still connect by address.",
            );
        }
        Ok(advertisement)
    }

    pub fn refresh(&mut self, pairing: &Pairing, http_port: u16) -> Result<(), Error> {
        let advertise = pairing.protocol.settings().map(|s| s.enable_discovery);
        if !matches!(advertise, Ok(true)) {
            if let Some(publisher) = self.publisher.take() {
                let logger = vibeshine_module_state::diagnostic_logger("moonlight-discovery");
                let _ = logger.log_warning(
                    "Moonlight LAN discovery suspended",
                    "LAN advertisement is disabled or its setting is unavailable",
                    "The host withdraws its record. Clients can still connect by address.",
                );
                // Retire the sockets and worker too. A disabled host needs
                // no mDNS interface, even when it starts without a network.
                drop(publisher);
            }
            advertise?;
            return Ok(());
        }
        let name = pairing.config.snapshot()?.value.sunshine_name;
        let name = &name[..name.floor_char_boundary(63)];
        let service = ServiceInfo::new(
            SERVICE,
            name,
            &format!("amaterasu-{}.local.", pairing.host.id),
            "",
            http_port,
            None,
        )?
        .enable_addr_auto();
        if let Some(publisher) = &mut self.publisher {
            return publisher.publish(service);
        }
        let mut publisher = Publisher::start()?;
        publisher.publish(service)?;
        self.publisher = Some(publisher);
        Ok(())
    }
}

impl Publisher {
    fn start() -> Result<Self, Error> {
        let mut publisher = Self {
            daemon: ServiceDaemon::new()?,
            events: None,
            service: None,
        };
        // The managed Moonlight listeners accept IPv4 peers only.
        publisher.daemon.disable_interface(IfKind::IPv6)?;
        publisher.events = Some(publisher.daemon.monitor()?);
        Ok(publisher)
    }

    fn publish(&mut self, service: ServiceInfo) -> Result<(), Error> {
        if self.service.as_ref().is_none_or(|previous| {
            previous.get_fullname() != service.get_fullname()
                || previous.get_port() != service.get_port()
        }) {
            if let Some(previous) = &self.service
                && !previous
                    .get_fullname()
                    .eq_ignore_ascii_case(service.get_fullname())
            {
                self.daemon.unregister(previous.get_fullname())?;
            }
            self.daemon.register(service.clone())?;
            self.service = Some(service);
        }
        if let Some(events) = &self.events
            && let Some(error) = events.try_iter().find_map(|event| match event {
                DaemonEvent::Error(error) => Some(error),
                _ => None,
            })
        {
            return Err(error.into());
        }
        Ok(())
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        let result = (|| -> Result<(), Error> {
            if let Some(service) = &self.service {
                self.daemon
                    .unregister(service.get_fullname())?
                    .recv_timeout(CLEANUP_GRACE)?;
            }
            Ok(())
        })();
        let shutdown = self.daemon.shutdown();
        if result.is_err() || shutdown.is_err() {
            let logger = vibeshine_module_state::diagnostic_logger("moonlight-discovery");
            let _ = logger.log_warning(
                "Moonlight discovery retirement was not confirmed",
                "The mDNS daemon did not acknowledge cleanup",
                "The service stops and clients may retain the last record until it expires",
            );
        }
    }
}

#[test]
fn disabled_discovery_starts_without_an_mdns_publisher() {
    let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
    crate::tests::apollo::configure_plugin(
        &pairing,
        serde_json::json!({"enable_discovery": false, "mode": "disabled"}),
    );
    let mut advertisement = Advertisement::start(&pairing, 47989).unwrap();
    assert!(advertisement.publisher.is_none());
    advertisement.refresh(&pairing, 48000).unwrap();
    assert!(advertisement.publisher.is_none());
}
