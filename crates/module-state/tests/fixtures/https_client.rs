//! Shared by the signed sandbox worker and its unsandboxed positive controls.
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use serde::{Deserialize, Serialize};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::SocketAddr,
    sync::Arc,
};

type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Serialize, Deserialize)]
pub struct Target {
    pub grant: Option<String>,
    pub peer: SocketAddr,
    pub certificate: Option<Vec<u8>>,
}

impl Target {
    pub fn request(&self, stream: impl Read + Write) -> Result<String, Error> {
        let (name, roots) = match &self.certificate {
            Some(cert) => {
                let mut roots = RootCertStore::empty();
                roots.add(cert.clone().into())?;
                ("localhost", roots)
            }
            None => (
                "example.com",
                RootCertStore {
                    roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
                },
            ),
        };
        let config = ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let client = ClientConnection::new(Arc::new(config), name.try_into()?)?;
        let mut tls = StreamOwned::new(client, stream);
        write!(
            tls,
            "HEAD / HTTP/1.1\r\nHost: {name}\r\nConnection: close\r\n\r\n"
        )?;
        tls.flush()?;
        let mut headers = BufReader::new((&mut tls).take(16384));
        let mut line = String::new();
        headers.read_line(&mut line)?;
        if !line.starts_with("HTTP/1.1 200 ") {
            return Err("expected an HTTP 200 response".into());
        }
        loop {
            line.clear();
            if headers.read_line(&mut line)? == 0 {
                return Err("incomplete HTTPS headers".into());
            }
            if line == "\r\n" {
                break;
            }
        }
        Ok(format!(
            "{:?} HTTP 200",
            tls.conn.protocol_version().ok_or("missing TLS version")?
        ))
    }
}
