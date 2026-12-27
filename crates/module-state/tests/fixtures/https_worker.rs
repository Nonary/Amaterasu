//! An opt-in signed test worker, separate from the normal qualification image.
#[cfg(any(target_os = "linux", windows))]
mod https_client;

#[cfg(any(target_os = "linux", windows))]
fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use std::{net::TcpStream, time::Duration};
    use vibeshine_sdk::{
        Worker,
        network::{
            Purpose,
            streaming::{OpenError, StreamingSender, Transport},
        },
        privileges::{EffectiveGrants, Level, NetworkTransport, Operation},
        state::JsonState,
    };

    let grants = EffectiveGrants::from_env()?.ok_or("missing approval")?;
    assert_eq!(grants.level(), Level::User);
    Worker::run_with_context(
        |host, _, decision| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            let targets: Vec<https_client::Target> =
                host.get_json("targets")?.ok_or("missing targets")?;
            let purpose = Purpose::new("Check HTTPS destination permissions")?;
            let mut results = vec![];
            for target in targets {
                let peer = target.peer;
                if !peer.ip().is_loopback() {
                    assert_eq!(peer.port(), 443);
                }
                let direct = match TcpStream::connect_timeout(&peer, Duration::from_secs(2)) {
                    Ok(_) => "connected".to_owned(),
                    #[cfg(windows)]
                    Err(error) if error.raw_os_error() == Some(10013) => "WSAEACCES".to_owned(),
                    #[cfg(windows)]
                    Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                        "timeout".to_owned()
                    }
                    #[cfg(target_os = "linux")]
                    Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
                        "ECONNREFUSED".to_owned()
                    }
                    #[cfg(target_os = "linux")]
                    Err(error) if error.kind() == std::io::ErrorKind::NetworkUnreachable => {
                        "ENETUNREACH".to_owned()
                    }
                    Err(error) => format!("{:?} {:?}", error.kind(), error.raw_os_error()),
                };
                let allowed = match &target.grant {
                    Some(name) => {
                        let op = NetworkTransport::Tcp.operation(name)?;
                        grants.allows(&op.interface, op.major, &op.operation)
                    }
                    None => false,
                };
                let status = match StreamingSender::connect(Transport::Tcp, peer, &purpose) {
                    Ok(sender) if allowed => target.request(sender)?,
                    Err(OpenError::Unavailable(_))
                        if grants.operations() == Operation::private_storage() =>
                    {
                        "withheld".into()
                    }
                    Err(OpenError::Denied { reason, audit_id })
                        if !allowed && reason == "AUTHORIZATION_DENIED" && audit_id != 0 =>
                    {
                        "denied".into()
                    }
                    _ => return Err("unexpected HTTPS broker result".into()),
                };
                results.push((peer, direct, status));
            }
            host.put_json("results", &results)?;
            decision.fulfill(Ok(()))
        },
    )
}

#[cfg(not(any(target_os = "linux", windows)))]
fn main() {}
