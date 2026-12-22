//! Bounded host downloads through an audited network grant for the resolved origin.
//! Callers supply a trusted DNS name and request target. Redirects are rejected.
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned, pki_types::ServerName};
use std::{
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    sync::Arc,
    time::{Duration, Instant},
};
use vibeshine::{NetworkHost, PluginNetworkGrants};
use vibeshine_sdk::network::{Network, NetworkError, Purpose};

const MAX_HEADER: usize = 16 * 1024;

pub(crate) fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_multicast()
                || ip.is_unspecified()
                || ip.is_broadcast()
                || ip.octets()[0] == 0
                || ip.octets()[0] >= 224
                || (ip.octets()[0] == 100 && (64..=127).contains(&ip.octets()[1])))
        }
        IpAddr::V6(ip) => {
            if let Some(v4) = ip.to_ipv4_mapped() {
                return public_ip(IpAddr::V4(v4));
            }
            // Global unicast IPv6 only; excludes local, link-local and special ranges.
            (ip.segments()[0] & 0xe000) == 0x2000
        }
    }
}

pub(crate) struct Request<'a> {
    pub owner: &'static str,
    pub purpose: &'static str,
    pub origin: &'a str,
    pub path: &'a str,
    pub accept: &'static str,
    pub limit: usize,
    pub timeout: Duration,
    pub progress: Option<&'a dyn Fn(usize, usize)>,
}

pub(crate) fn get<T>(
    host: &NetworkHost,
    request: Request<'_>,
    decode: impl Fn(Vec<u8>) -> io::Result<T>,
) -> io::Result<T> {
    let deadline = Instant::now() + request.timeout;
    let origin = request.origin;
    let addresses: Vec<SocketAddr> = (origin, 443)
        .to_socket_addrs()
        .map_err(|_| io::Error::other("HTTPS DNS resolution failed"))?
        .filter(|a| public_ip(a.ip()))
        .take(4)
        .collect();
    let network = granted_network(host, request.owner, &addresses);
    let purpose = Purpose::new(request.purpose).expect("fixed valid purpose");
    let mut last = io::Error::other("HTTPS endpoint unavailable");
    let mut network_failures = Vec::new();
    for address in addresses {
        if Instant::now() >= deadline {
            break;
        }
        let stream = match network.connect_tcp(address, &purpose) {
            Ok(stream) => stream,
            Err(err) => {
                last = network_error(err);
                network_failures.push(last.to_string());
                continue;
            }
        };
        let roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let config = ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|_| io::Error::other("TLS configuration failed"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let name = ServerName::try_from(origin.to_owned())
            .map_err(|_| io::Error::other("TLS name was invalid"))?;
        let connection = ClientConnection::new(Arc::new(config), name)
            .map_err(|_| io::Error::other("TLS configuration failed"))?;
        let mut tls = StreamOwned::new(connection, stream);
        let message = format!(
            "GET {} HTTP/1.1\r\nHost: {origin}\r\nAccept: {}\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
            request.path, request.accept
        );
        if let Err(err) = tls.write_all(message.as_bytes()).and_then(|_| tls.flush()) {
            last = transport_error(err);
            continue;
        }
        match read_body(&mut tls, deadline, request.limit, request.progress).and_then(&decode) {
            Ok(value) => return Ok(value),
            Err(err) => last = err,
        }
    }
    if network_failures.is_empty() {
        Err(last)
    } else {
        Err(io::Error::other(format!(
            "{last}; {}",
            network_failures.join("; ")
        )))
    }
}

pub(crate) fn network_error(error: NetworkError) -> io::Error {
    match error {
        NetworkError::Denied { reason, audit_id } => io::Error::other(format!(
            "HTTPS network grant was denied ({reason}, audit {audit_id})"
        )),
        NetworkError::Io { source, audit_id } => {
            let cause = if matches!(
                source.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ) {
                "timed out"
            } else {
                "failed"
            };
            io::Error::other(format!("HTTPS connection {cause} (audit {audit_id})"))
        }
    }
}

pub(crate) fn transport_error(error: io::Error) -> io::Error {
    if matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    ) {
        io::Error::new(io::ErrorKind::TimedOut, "HTTPS transport timed out")
    } else if error
        .get_ref()
        .is_some_and(|source| source.is::<rustls::Error>())
    {
        io::Error::other("TLS validation or handshake failed")
    } else {
        io::Error::other("HTTPS transport failed")
    }
}

pub(crate) fn granted_network(
    host: &NetworkHost,
    owner: &str,
    addresses: &[SocketAddr],
) -> vibeshine::PluginNetwork {
    let mut grants = PluginNetworkGrants::default();
    for address in addresses {
        grants.allow_tcp_connect(*address);
    }
    host.plugin_network(owner, grants)
}

pub(crate) fn read_body(
    reader: &mut impl Read,
    deadline: Instant,
    limit: usize,
    progress: Option<&dyn Fn(usize, usize)>,
) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "HTTPS response timed out",
            ));
        }
        let n = reader.read(&mut chunk).map_err(transport_error)?;
        if n == 0 {
            return Err(io::Error::other("HTTPS response ended before its headers"));
        }
        bytes.extend_from_slice(&chunk[..n]);
        if let Some(pos) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if bytes.len() > MAX_HEADER {
            return Err(io::Error::other(
                "HTTPS response headers exceeded the limit",
            ));
        }
    };
    if header_end > MAX_HEADER {
        return Err(io::Error::other(
            "HTTPS response headers exceeded the limit",
        ));
    }
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut headers);
    response
        .parse(&bytes[..header_end])
        .map_err(|_| io::Error::other("HTTPS response headers were invalid"))?;
    if response.code == Some(404) {
        return Err(io::Error::other("Resource was not found (HTTP 404)"));
    }
    if response.code != Some(200) {
        return Err(io::Error::other(
            "HTTPS returned an unsupported HTTP status",
        ));
    }
    let mut length = None;
    for header in response.headers.iter() {
        if header.name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(io::Error::other(
                "HTTPS used an unsupported transfer encoding",
            ));
        }
        if header.name.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return Err(io::Error::other("HTTPS had duplicate content lengths"));
            }
            length = std::str::from_utf8(header.value)
                .ok()
                .and_then(|s| s.parse::<usize>().ok());
        }
    }
    let length = length.filter(|n| *n > 0 && *n <= limit).ok_or_else(|| {
        io::Error::other("HTTPS response length was missing or exceeded the limit")
    })?;
    let mut body = bytes.split_off(header_end);
    if body.len() > length {
        return Err(io::Error::other(
            "HTTPS response exceeded its declared length",
        ));
    }
    // Only report a bounded, accepted response. Limit status updates to about
    // one per percent even when the TLS reader returns many tiny chunks.
    let step = length.div_ceil(100);
    let mut reported = body.len();
    if let Some(report) = progress {
        report(reported, length);
    }
    while body.len() < length {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "HTTPS response timed out",
            ));
        }
        let limit = (length - body.len()).min(chunk.len());
        let n = reader.read(&mut chunk[..limit]).map_err(transport_error)?;
        if n == 0 {
            return Err(io::Error::other("HTTPS response was truncated"));
        }
        body.extend_from_slice(&chunk[..n]);
        if let Some(report) = progress
            && (body.len() == length || body.len() - reported >= step)
        {
            reported = body.len();
            report(reported, length);
        }
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn transfer_progress_counts_only_body_bytes_within_the_limit() {
        let body = vec![42; 25_000];
        let mut response = b"HTTP/1.1 200 OK\r\nContent-Length: 25000\r\n\r\n".to_vec();
        response.extend_from_slice(&body);
        let samples = RefCell::new(Vec::new());
        let report = |received, length| samples.borrow_mut().push((received, length));
        let deadline = Instant::now() + Duration::from_secs(10);
        assert!(read_body(&mut &response[..], deadline, 100, Some(&report)).is_err());
        assert!(samples.borrow().is_empty());
        assert!(read_body(&mut &response[..9000], deadline, body.len(), Some(&report)).is_err());
        assert!(samples.borrow().last().unwrap().0 < body.len());
        samples.borrow_mut().clear();
        assert_eq!(
            read_body(&mut &response[..], deadline, body.len(), Some(&report)).unwrap(),
            body
        );
        let samples = samples.into_inner();
        assert!(samples.len() > 1);
        assert!(samples.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(samples.iter().all(|(_, total)| *total == body.len()));
        assert_eq!(samples.last(), Some(&(body.len(), body.len())));
    }
}
