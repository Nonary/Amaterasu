//! Common TLS client for the loopback management test fixtures.
use super::*;
use serde_json::{Value, json};

pub(super) struct Client {
    pub(super) addr: SocketAddr,
    pub(super) pin: CertificateDer<'static>,
    pub(super) cookie: String,
    pub(super) csrf: String,
}
impl Client {
    pub(super) fn call(&self, method: &str, path: &str, data: Option<Value>) -> (String, Vec<u8>) {
        let body = data.map(|v| v.to_string()).unwrap_or_default();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nCookie: {}\r\nX-CSRF-Token: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            self.addr,
            self.cookie,
            self.csrf,
            body.len(),
            body
        );
        let bytes = request_tls(self.addr, &self.pin, None, request.as_bytes());
        let split = bytes.windows(4).position(|v| v == b"\r\n\r\n").unwrap();
        (
            String::from_utf8(bytes[..split].to_vec()).unwrap(),
            bytes[split + 4..].to_vec(),
        )
    }
    pub(super) fn json(&self, method: &str, path: &str, data: Option<Value>) -> Value {
        let (headers, body) = self.call(method, path, data);
        assert!(
            headers.starts_with("HTTP/1.1 200"),
            "{headers}: {}",
            String::from_utf8_lossy(&body)
        );
        serde_json::from_slice(&body).unwrap()
    }
    pub(super) fn login(&mut self) {
        self.csrf = self.json("GET", "/api/csrf-token", None)["csrf_token"]
            .as_str()
            .unwrap()
            .to_owned();
        let (headers, body) = self.call(
            "POST",
            "/api/auth/login",
            Some(json!({"username":"operator","password":"integration-test-password"})),
        );
        assert!(
            headers.starts_with("HTTP/1.1 200"),
            "{headers}: {}",
            String::from_utf8_lossy(&body)
        );
        self.cookie = headers
            .lines()
            .find_map(|line| {
                line.strip_prefix("Set-Cookie: ")
                    .or_else(|| line.strip_prefix("set-cookie: "))
            })
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        self.csrf = self.json("GET", "/api/csrf-token", None)["csrf_token"]
            .as_str()
            .unwrap()
            .to_owned();
    }
}
