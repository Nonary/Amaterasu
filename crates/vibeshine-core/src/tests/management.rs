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

#[test]
fn console_shares_live_log_policy_receipts_and_export_with_the_host() {
    struct Directory(PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let db = Database::new();
    let path = db.0.with_extension("log-console");
    std::fs::create_dir(&path).unwrap();
    let dir = Directory(path);
    let assets = dir.0.join("web");
    std::fs::create_dir(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "test").unwrap();
    let logs = Arc::new(logging::LogStore::new(dir.0.join("store")).unwrap());
    let logger = logs.logger("fixture.capture").unwrap();
    logger.info("Before policy change").unwrap();
    logs.flush().unwrap();

    let pairing = Arc::new(Pairing::open_with_protected(&db.0, &db.1, |_| {}).unwrap());
    let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    let mut grants = PluginNetworkGrants::default();
    grants.allow_tcp_listen(bind, [bind.ip()]);
    let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap()));
    let network = NetworkHost::new(audit, Arc::new(StderrEmergencyLog))
        .plugin_network("log-console-test", grants);
    let admin = AdminService::start_managed(
        pairing.clone(),
        Arc::new(TestVault::default()),
        &network,
        bind,
        &assets,
        0,
        AdminRuntime {
            logs: Some(logs.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let mut client = Client {
        addr: admin.local_addr(),
        pin: pairing.host.cert.clone(),
        cookie: String::new(),
        csrf: String::new(),
    };
    client.csrf = client.json("GET", "/api/csrf-token", None)["csrf_token"]
        .as_str()
        .unwrap()
        .to_owned();
    client.json(
        "POST",
        "/api/password",
        Some(json!({
            "newUsername":"operator",
            "newPassword":"integration-test-password",
            "confirmNewPassword":"integration-test-password"
        })),
    );
    client.login();
    let changed = client.json("PATCH", "/api/config", Some(json!({"min_log_level":"off"})));
    assert_eq!(changed["appliedNow"], true);
    logger.info("Filtered ordinary event").unwrap();
    logger
        .record(&json!({
            "warning":"Screen offline",
            "operation":"capture",
            "reason":"Device unavailable",
            "action":"UseFallback",
            "outcome":"Switched displays",
            "audit_id":37
        }))
        .unwrap();
    logs.flush().unwrap();

    let tail = client.json(
        "GET",
        "/api/logs?format=json&plugin=fixture.capture&tail=1",
        None,
    );
    assert_eq!(tail["truncated"], true);
    assert_eq!(tail["healthy"], true);
    assert_eq!(tail["dropped"], 0);
    assert_eq!(tail["drop_scope"], "writer");
    assert_eq!(tail["records"].as_array().unwrap().len(), 1);
    assert_eq!(tail["records"][0]["audit_id"], 37);
    assert_eq!(tail["records"][0]["reason"], "Device unavailable");
    assert_eq!(tail["records"][0]["outcome"], "Switched displays");

    let (headers, bytes) = client.call(
        "GET",
        "/api/logs/export?format=json&plugin=fixture.capture",
        None,
    );
    assert!(headers.starts_with("HTTP/1.1 200") && headers.contains("application/x-ndjson"));
    let records: Vec<Value> = serde_json::Deserializer::from_slice(&bytes)
        .into_iter()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0]["message"], "Before policy change");
    assert_eq!(records[1], tail["records"][0]);
}
