//! Only the VHF port is replaceable. The host verifies each candidate's
//! protocol and keeps driver handles scoped to the owning input worker.
use super::protocol::{self, Driver, Port};
use std::io;
use streaming_device_output::vhf::{Device, Provider};
use vibeshine_sdk::logging::Logger;

struct Endpoint(Device);
impl Port for Endpoint {
    fn exchange(&self, function: u32, request: &[u8], reply: &mut [u8]) -> io::Result<usize> {
        self.0
            .exchange(function, request, reply)
            .map_err(protocol::driver_error)
    }
}

fn query(provider: Provider) -> io::Result<Driver> {
    let mut failure = io::ErrorKind::NotFound.into();
    // A broken provider must not loop forever on an incompatible driver.
    for index in 0..256 {
        match provider.candidate(index) {
            Ok(None) => break,
            Ok(Some(device)) => match Driver::query(Box::new(Endpoint(device))) {
                Ok(driver) => return Ok(driver),
                Err(error) => failure = error,
            },
            Err((code, more)) => {
                failure = protocol::driver_error(code);
                if !more {
                    break;
                }
            }
        }
    }
    Err(failure)
}

pub(super) fn connect(logger: &Logger) -> io::Result<Driver> {
    let provider = Provider::selected().unwrap_or_else(|_| {
        let _ = logger.log_warning(
            "VHF provider update unavailable",
            "The selected host.input.controller release could not be verified or loaded",
            "The controller uses the bundled driver interface",
        );
        Provider::default()
    });
    let updated = provider.is_updated();
    match query(provider) {
        Err(_) if updated => {
            // Discovery and the read-only query cannot create or send input.
            let _ = logger.log_warning(
                "Updated VHF interface unavailable",
                "No driver candidate passed the updated provider's query",
                "The host checks the bundled interface before creating any controller",
            );
            query(Provider::default())
        }
        result => result,
    }
}
