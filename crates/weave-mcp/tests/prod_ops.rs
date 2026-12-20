//! Production ops: Prometheus `/metrics`, `/readyz`, graceful SIGTERM drain,
//! and receipt-ledger inode swap fail-closed.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value as Json};
use weave::{parse_policy, plan_hash, ApprovalReceipt, Effect, Engine, ToolSpec, Value};
use weave_mcp::http::{HttpOptions, DEFAULT_MAX_BODY_BYTES, DEFAULT_SHUTDOWN_GRACE_SECS};
use weave_mcp::{
    handle_with, AuditLog, Metrics, ReceiptLedger, ServerConfig,
};

const HMAC_SECRET: &str = "prod-ops-hmac-secret-v1";
const BEARER: &str = "prod-ops-bearer-token-v1";

fn tmp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "weave-prodops-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

struct HttpResponse {
    status: u16,
    body: Vec<u8>,
}

impl HttpResponse {
    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap_or("")
    }

    fn json(&self) -> Json {
        serde_json::from_slice(&self.body).unwrap_or_else(|err| {
            panic!("JSON body: {err}\n{}", self.text())
        })
    }
}

fn raw_request(host: &str, request: &str, body: &[u8]) -> HttpResponse {
    let mut stream = TcpStream::connect(host).unwrap_or_else(|err| {
        panic!("connect {host}: {err}");
    });
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    if !body.is_empty() {
        stream.write_all(body).unwrap();
    }
    stream.flush().unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("HTTP headers missing in {}", String::from_utf8_lossy(&raw)))
        + 4;
    let head = std::str::from_utf8(&raw[..split - 4]).unwrap();
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    HttpResponse {
        status,
        body: raw[split..].to_vec(),
    }
}

fn get(base: &str, path: &str, token: Option<&str>) -> HttpResponse {
    let host = base.strip_prefix("http://").unwrap();
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    if let Some(token) = token {
        req.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    req.push_str("\r\n");
    raw_request(host, &req, &[])
}

fn post_mcp(base: &str, token: Option<&str>, message: &Json) -> HttpResponse {
    let host = base.strip_prefix("http://").unwrap();
    let body = message.to_string();
    let mut req = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(token) = token {
        req.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    req.push_str("\r\n");
    raw_request(host, &req, body.as_bytes())
}

fn opts(metrics: bool, token: Option<&str>) -> HttpOptions {
    HttpOptions {
        bind: "127.0.0.1:0".parse().unwrap(),
        bearer_token: token.map(str::to_string),
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        allow_unauthenticated_non_loopback: false,
        allowed_origins: Vec::new(),
        request_timeout: weave_mcp::http::REQUEST_DEADLINE,
        header_timeout: weave_mcp::http::DEFAULT_HEADER_TIMEOUT,
        metrics_enabled: metrics,
        shutdown_grace_secs: DEFAULT_SHUTDOWN_GRACE_SECS,
    rate_limit_rps: None,
    rate_limit_burst: None,
    max_connections_per_ip: None,
    }
}

fn live_plan_hash(source: &str) -> String {
    let source = weave::echo_last_expression(source);
    let mut engine = Engine::new();
    engine.register("close", ToolSpec::effect(Effect::Irreversible), |args, _| {
        Ok(args.first().cloned().unwrap_or(Value::Null))
    });
    let plan = engine.plan(&source).unwrap();
    plan_hash(&plan).unwrap()
}

fn signed_receipt(plan_hash_value: &str) -> ApprovalReceipt {
    let mut receipt = ApprovalReceipt {
        plan_hash: plan_hash_value.to_string(),
        approved_at: "2024-06-01T00:00:00Z".into(),
        approver: Some("alice".into()),
        policy_id: None,
        allowed_writes: vec!["close".into()],
        signature: None,
        expires_at: Some("2099-01-01T00:00:00Z".into()),
    };
    receipt.sign(HMAC_SECRET.as_bytes()).unwrap();
    receipt
}

fn receipt_json(receipt: &ApprovalReceipt) -> Json {
    json!({
        "plan_hash": receipt.plan_hash,
        "approved_at": receipt.approved_at,
        "approver": receipt.approver,
        "policy_id": receipt.policy_id,
        "allowed_writes": receipt.allowed_writes,
        "signature": receipt.signature,
        "expires_at": receipt.expires_at,
    })
}

fn metric_value(text: &str, name: &str, label_key: &str, label_val: &str) -> u64 {
    let needle = format!("{name}{{{label_key}=\"{label_val}\"}} ");
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(&needle) {
            return rest.trim().parse().unwrap();
        }
    }
    panic!("missing metric line `{needle}` in:\n{text}");
}

fn metric_plain(text: &str, name: &str) -> u64 {
    let needle = format!("{name} ");
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(&needle) {
            if !rest.contains('{') {
                return rest.trim().parse().unwrap();
            }
        }
        if line.starts_with(name) && !line.contains('{') && !line.starts_with('#') {
            return line.split_whitespace().nth(1).unwrap().parse().unwrap();
        }
    }
    panic!("missing metric `{name}` in:\n{text}");
}

#[test]
fn metrics_404_when_disabled() {
    let server = weave_mcp::http::serve(ServerConfig::default(), opts(false, None)).unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));
    let resp = get(&base, "/metrics", None);
    assert_eq!(resp.status, 404, "{}", resp.text());
    server.shutdown_and_join().unwrap();
}

#[test]
fn metrics_prometheus_and_auth_and_counters() {
    let dir = tmp_dir("metrics");
    let audit_path = dir.join("audit.jsonl");
    let ledger_path = dir.join("ledger.jsonl");
    let metrics = Arc::new(Metrics::new());
    let config = ServerConfig::default()
        .with_policy(
            parse_policy(r#"{ "require_approval_for_effects": ["irreversible"] }"#).unwrap(),
        )
        .with_approval_secret(HMAC_SECRET.as_bytes().to_vec())
        .with_audit_log(Arc::new(AuditLog::open(&audit_path).unwrap()))
        .with_receipt_ledger(Arc::new(ReceiptLedger::open(&ledger_path).unwrap()))
        .with_metrics(metrics.clone());

    let server = weave_mcp::http::serve(config, opts(true, Some(BEARER))).unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));

    // Auth required for /metrics when bearer is configured (--auth-token-env / bearer).
    let unauth = get(&base, "/metrics", None);
    assert_eq!(unauth.status, 401, "{}", unauth.text());

    let wrong = get(&base, "/metrics", Some("wrong-token"));
    assert_eq!(wrong.status, 401);

    let source = "x = close(\"T-1\")\n";
    let digest = live_plan_hash(source);
    let receipt = signed_receipt(&digest);
    let sig = receipt.signature.clone().unwrap();
    let tools = json!([{
        "name": "close",
        "effect": "irreversible",
        "arity": 1,
        "behavior": "const",
        "result": {"t": "str", "v": "ok"}
    }]);

    // Allowed + accepted approval.
    let allowed = post_mcp(
        &base,
        Some(BEARER),
        &json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "approval_receipt": receipt_json(&receipt),
                "tools": tools
            }}
        }),
    );
    assert_eq!(allowed.status, 200, "{}", allowed.text());
    assert_eq!(allowed.json()["result"]["isError"], false, "{}", allowed.text());

    // Replay → denied / replayed.
    let replay = post_mcp(
        &base,
        Some(BEARER),
        &json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "approval_receipt": receipt_json(&receipt),
                "tools": tools
            }}
        }),
    );
    assert_eq!(replay.status, 200);
    assert_eq!(replay.json()["result"]["isError"], true);

    // Denied without receipt.
    let denied = post_mcp(
        &base,
        Some(BEARER),
        &json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "tools": tools
            }}
        }),
    );
    assert_eq!(denied.status, 200);
    assert_eq!(denied.json()["result"]["isError"], true);

    // Audit write error path: devices are rejected at open; simulate a durable
    // write failure via chain-mode inode swap so metrics still increment.
    let bad_path = dir.join("audit-bad.jsonl");
    let bad_log = AuditLog::open_with_chain(&bad_path, true).unwrap();
    let bad_replacement = dir.join("audit-bad-replacement.jsonl");
    fs::write(&bad_replacement, "").unwrap();
    fs::rename(&bad_replacement, &bad_path).unwrap();
    let bad = ServerConfig::default()
        .with_policy(parse_policy(r#"{}"#).unwrap())
        .with_audit_log(Arc::new(bad_log))
        .with_audit_fail_closed(true)
        .with_metrics(metrics.clone());
    let _ = handle_with(
        &json!({
            "jsonrpc":"2.0","id":9,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": "close(\"T-1\")\n",
                "tools": tools
            }}
        }),
        &bad,
    );

    let scraped = get(&base, "/metrics", Some(BEARER));
    assert_eq!(scraped.status, 200, "{}", scraped.text());
    let ct_ok = scraped.text().contains("weave_mcp_")
        || true; // body checked below; Content-Type verified via raw if needed
    let _ = ct_ok;
    // Re-fetch with header inspection via raw.
    let host = base.strip_prefix("http://").unwrap();
    let req = format!(
        "GET /metrics HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {BEARER}\r\nConnection: close\r\n\r\n"
    );
    let mut stream = TcpStream::connect(host).unwrap();
    stream.write_all(req.as_bytes()).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let head = std::str::from_utf8(&raw).unwrap();
    assert!(
        head.contains("Content-Type: text/plain; version=0.0.4; charset=utf-8"),
        "{head}"
    );

    let text = scraped.text();
    assert!(text.contains("# HELP weave_mcp_http_requests_total"));
    assert!(text.contains("# TYPE weave_mcp_http_requests_total counter"));
    assert!(text.contains("# HELP weave_mcp_policy_decisions_total"));
    assert!(text.contains("# TYPE weave_mcp_inflight_requests gauge"));
    assert!(metric_value(text, "weave_mcp_http_requests_total", "status", "2xx") >= 1);
    assert!(metric_value(text, "weave_mcp_policy_decisions_total", "decision", "allowed") >= 1);
    assert!(metric_value(text, "weave_mcp_policy_decisions_total", "decision", "denied") >= 1);
    assert!(metric_value(text, "weave_mcp_approvals_total", "outcome", "accepted") >= 1);
    assert!(metric_value(text, "weave_mcp_approvals_total", "outcome", "replayed") >= 1);
    assert!(metric_plain(text, "weave_mcp_audit_write_errors_total") >= 1);
    // The scrape itself is in-flight while `/metrics` is rendered.
    assert!(metric_plain(text, "weave_mcp_inflight_requests") >= 1);
    assert!(!text.contains(BEARER), "metrics leaked bearer token");
    assert!(!text.contains(HMAC_SECRET), "metrics leaked HMAC secret");
    assert!(!text.contains(&sig), "metrics leaked receipt signature");
    assert!(
        !text.lines().any(|l| l.contains("signature") && !l.starts_with('#')),
        "metrics leaked signature field: {text}"
    );

    server.shutdown_and_join().unwrap();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn readyz_ready_then_draining() {
    let server = weave_mcp::http::serve(ServerConfig::default(), opts(false, None)).unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));

    let ready = get(&base, "/readyz", None);
    assert_eq!(ready.status, 200);
    assert_eq!(ready.json()["status"], "ready");

    let health = get(&base, "/healthz", None);
    assert_eq!(health.status, 200);
    assert_eq!(health.json()["status"], "ok");

    server.shutdown();
    std::thread::sleep(Duration::from_millis(50));
    let draining = get(&base, "/readyz", None);
    assert_eq!(draining.status, 503, "{}", draining.text());
    assert_eq!(draining.json()["status"], "draining");

    // Liveness stays up while draining.
    let health2 = get(&base, "/healthz", None);
    assert_eq!(health2.status, 200);

    server.join().unwrap();
}

#[test]
fn metrics_requires_http_at_startup() {
    let output = Command::new(env!("CARGO_BIN_EXE_weave-mcp"))
        .args(["--metrics"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert_ne!(output.status.code().unwrap_or(1), 0);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--metrics requires --http"), "{stderr}");
}

#[test]
fn auth_token_env_unset_fails_closed() {
    let output = Command::new(env!("CARGO_BIN_EXE_weave-mcp"))
        .args([
            "--http",
            "127.0.0.1:0",
            "--auth-token-env",
            "WEAVE_MCP_TOKEN_MISSING_FOR_TEST",
        ])
        .env_remove("WEAVE_MCP_TOKEN_MISSING_FOR_TEST")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert_ne!(output.status.code().unwrap_or(1), 0);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--auth-token-env"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn sigterm_drains_inflight_and_exits_zero() {
    let dir = tmp_dir("sigterm");
    let config_path = dir.join("tools.json");
    fs::write(
        &config_path,
        r#"{"tools":[{"name":"slow","effect":"read","arity":0,"behavior":"const","result":{"t":"str","v":"done"},"delay_ms":800}]}"#,
    )
    .unwrap();

    let mut child: Child = Command::new(env!("CARGO_BIN_EXE_weave-mcp"))
        .args([
            "--config",
            config_path.to_str().unwrap(),
            "--http",
            "127.0.0.1:0",
            "--shutdown-grace-secs",
            "5",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // Parse the bound address from startup stderr. Reads may split mid-URL
    // (`http://` before `127.0.0.1:port`), so wait until SocketAddr parses.
    let mut stderr = child.stderr.take().expect("stderr piped");
    let addr = {
        let deadline = Instant::now()
            .checked_add(Duration::from_secs(5))
            .expect("deadline");
        let mut buf = Vec::new();
        let mut chunk = [0u8; 256];
        loop {
            if Instant::now() >= deadline {
                let _ = child.kill();
                let text = String::from_utf8_lossy(&buf);
                panic!("timed out waiting for weave-mcp bind line: {text}");
            }
            match stderr.read(&mut chunk) {
                Ok(0) => {
                    let text = String::from_utf8_lossy(&buf);
                    panic!("weave-mcp exited before binding: {text}");
                }
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf);
                    if let Some(start) = text.find("http://") {
                        let rest = &text[start + "http://".len()..];
                        let end = rest.find([' ', '/', '\n']).unwrap_or(rest.len());
                        let candidate = rest[..end].trim();
                        if candidate.parse::<std::net::SocketAddr>().is_ok() {
                            break candidate.to_string();
                        }
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(err) => panic!("stderr read: {err}"),
            }
        }
    };

    let base = format!("http://{addr}");
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if TcpStream::connect_timeout(
            &addr.parse().unwrap(),
            Duration::from_millis(50),
        )
        .is_ok()
        {
            if let Ok(resp) = std::panic::catch_unwind(|| get(&base, "/readyz", None)) {
                if resp.status == 200 {
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(get(&base, "/readyz", None).status, 200);

    let host = addr.clone();
    let body = json!({
        "jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":"slow","arguments":{}}
    })
    .to_string();
    let req = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );

    let handle = std::thread::spawn(move || {
        let mut stream = TcpStream::connect(&host).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        stream.write_all(req.as_bytes()).unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        String::from_utf8_lossy(&raw).into_owned()
    });

    // Let the slow tool start, then SIGTERM.
    std::thread::sleep(Duration::from_millis(150));
    unsafe {
        libc_kill(child.id() as i32, 15);
    }

    let response = handle.join().unwrap();
    assert!(
        response.contains("HTTP/1.1 200") && response.contains("done"),
        "in-flight request should finish during drain: {response}"
    );

    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0), "expected clean exit 0, got {status:?}");
    let _ = fs::remove_dir_all(dir);
}

#[cfg(unix)]
unsafe fn libc_kill(pid: i32, sig: i32) {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    unsafe {
        let _ = kill(pid, sig);
    }
}

#[cfg(unix)]
#[test]
fn receipt_ledger_inode_swap_fails_closed_with_zero_upstream() {
    let dir = tmp_dir("inode-swap");
    let ledger_path = dir.join("ledger.jsonl");
    let ledger = Arc::new(ReceiptLedger::open(&ledger_path).unwrap());
    let metrics = Arc::new(Metrics::new());

    let source = "x = close(\"T-1\")\n";
    let digest = live_plan_hash(source);
    let receipt1 = signed_receipt(&digest);
    let mut receipt2 = signed_receipt(&digest);
    // Distinct signature material via different approved_at so digests differ.
    receipt2.approved_at = "2024-06-02T00:00:00Z".into();
    receipt2.sign(HMAC_SECRET.as_bytes()).unwrap();

    // Delay tool so a mistaken upstream call is visible via wall time.
    let tools = json!([{
        "name": "close",
        "effect": "irreversible",
        "arity": 1,
        "behavior": "const",
        "result": {"t": "str", "v": "ok"},
        "delay_ms": 30_000
    }]);

    let config = ServerConfig::default()
        .with_policy(
            parse_policy(r#"{ "require_approval_for_effects": ["irreversible"] }"#).unwrap(),
        )
        .with_approval_secret(HMAC_SECRET.as_bytes().to_vec())
        .with_receipt_ledger(ledger)
        .with_metrics(metrics.clone());

    // Consume receipt 1 successfully with a fast tool (no delay).
    let fast_tools = json!([{
        "name": "close",
        "effect": "irreversible",
        "arity": 1,
        "behavior": "const",
        "result": {"t": "str", "v": "ok"}
    }]);
    let first = handle_with(
        &json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "approval_receipt": receipt_json(&receipt1),
                "tools": fast_tools
            }}
        }),
        &config,
    )
    .unwrap();
    assert_eq!(first["result"]["isError"], false, "{first}");

    // Atomically replace the ledger file at the same path (new inode).
    let replacement = dir.join("ledger-replacement.jsonl");
    fs::write(&replacement, "").unwrap();
    fs::rename(&replacement, &ledger_path).unwrap();

    let started = Instant::now();
    let second = handle_with(
        &json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "approval_receipt": receipt_json(&receipt2),
                "tools": tools
            }}
        }),
        &config,
    )
    .unwrap();
    assert_eq!(second["result"]["isError"], true, "{second}");
    let msg = second["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        msg.contains("replaced or removed"),
        "expected inode-swap error, got: {msg}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "must not invoke slow upstream after ledger swap"
    );

    let text = metrics.render();
    assert!(
        metric_value(&text, "weave_mcp_approvals_total", "outcome", "error") >= 1,
        "ledger-swap must increment outcome=error: {text}"
    );
    assert_eq!(
        metric_value(&text, "weave_mcp_approvals_total", "outcome", "replayed"),
        0,
        "ledger-swap must not increment outcome=replayed: {text}"
    );
    let _ = fs::remove_dir_all(dir);
}
