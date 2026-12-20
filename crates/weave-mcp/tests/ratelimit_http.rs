//! Live HTTP integration tests for opt-in per-peer-IP rate limiting.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value as Json};
use weave_mcp::http::{HttpOptions, DEFAULT_MAX_BODY_BYTES, DEFAULT_SHUTDOWN_GRACE_SECS};
use weave_mcp::{Metrics, ServerConfig};

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn json(&self) -> Json {
        serde_json::from_slice(&self.body).unwrap_or_else(|err| {
            panic!("JSON body: {err}\n{}", String::from_utf8_lossy(&self.body))
        })
    }

    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap_or("")
    }
}

fn raw_request(host: &str, request: &str, body: &[u8]) -> HttpResponse {
    let mut stream = TcpStream::connect(host).unwrap();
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
    let headers = head
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    HttpResponse {
        status,
        headers,
        body: raw[split..].to_vec(),
    }
}

fn opts(rps: u32, burst: u32, metrics: bool) -> HttpOptions {
    HttpOptions {
        bind: "127.0.0.1:0".parse().unwrap(),
        bearer_token: None,
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        allow_unauthenticated_non_loopback: false,
        allowed_origins: Vec::new(),
        request_timeout: weave_mcp::http::REQUEST_DEADLINE,
        header_timeout: weave_mcp::http::DEFAULT_HEADER_TIMEOUT,
        metrics_enabled: metrics,
        shutdown_grace_secs: DEFAULT_SHUTDOWN_GRACE_SECS,
        rate_limit_rps: Some(rps),
        rate_limit_burst: Some(burst),
        max_connections_per_ip: None,
    }
}

fn ping_body() -> String {
    json!({"jsonrpc":"2.0","id":1,"method":"ping"}).to_string()
}

fn post_mcp(base: &str, extra_headers: &[(&str, &str)]) -> HttpResponse {
    let host = base.strip_prefix("http://").unwrap();
    let body = ping_body();
    let mut req = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        req.push_str(&format!("{name}: {value}\r\n"));
    }
    req.push_str("\r\n");
    raw_request(host, &req, body.as_bytes())
}

fn get(base: &str, path: &str) -> HttpResponse {
    let host = base.strip_prefix("http://").unwrap();
    raw_request(
        host,
        &format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
        &[],
    )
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
fn burst_then_429_then_refill() {
    let burst = 3u32;
    let server = weave_mcp::http::serve(ServerConfig::default(), opts(1, burst, false)).unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));

    for i in 0..burst {
        let resp = post_mcp(&base, &[]);
        assert_eq!(resp.status, 200, "request {i}: {}", resp.text());
    }
    let limited = post_mcp(&base, &[]);
    assert_eq!(limited.status, 429, "{}", limited.text());
    assert_eq!(limited.json()["error"], "rate limit exceeded");
    let retry = limited
        .header("Retry-After")
        .expect("Retry-After")
        .parse::<u64>()
        .unwrap();
    assert!(retry >= 1, "Retry-After={retry}");
    assert_eq!(limited.header("Cache-Control"), Some("no-store"));
    assert_eq!(
        limited.header("Content-Type"),
        Some("application/json")
    );

    // Wait for at least one token at 1 rps.
    std::thread::sleep(Duration::from_millis(1100));
    let after = post_mcp(&base, &[]);
    assert_eq!(after.status, 200, "{}", after.text());

    server.shutdown_and_join().unwrap();
}

#[test]
fn healthz_and_readyz_exempt_while_mcp_limited() {
    let server = weave_mcp::http::serve(ServerConfig::default(), opts(1, 1, false)).unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));

    assert_eq!(post_mcp(&base, &[]).status, 200);
    let limited = post_mcp(&base, &[]);
    assert_eq!(limited.status, 429, "{}", limited.text());

    let healthz = get(&base, "/healthz");
    assert_eq!(healthz.status, 200, "{}", healthz.text());
    assert_eq!(healthz.json()["status"], "ok");

    let readyz = get(&base, "/readyz");
    assert_eq!(readyz.status, 200, "{}", readyz.text());
    assert_eq!(readyz.json()["status"], "ready");

    // Still limited on /mcp.
    assert_eq!(post_mcp(&base, &[]).status, 429);

    server.shutdown_and_join().unwrap();
}

#[test]
fn metrics_counts_exact_429s() {
    let metrics = Arc::new(Metrics::new());
    let config = ServerConfig::default().with_metrics(metrics.clone());
    let server = weave_mcp::http::serve(config, opts(1, 1, true)).unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));

    assert_eq!(post_mcp(&base, &[]).status, 200);
    let mut denied = 0u64;
    for _ in 0..3 {
        let resp = post_mcp(&base, &[]);
        assert_eq!(resp.status, 429, "{}", resp.text());
        denied += 1;
    }

    // Refill one token so GET /metrics (also rate-limited) can succeed.
    std::thread::sleep(Duration::from_millis(1100));
    let scraped = get(&base, "/metrics");
    assert_eq!(scraped.status, 200, "{}", scraped.text());
    assert_eq!(
        metric_plain(scraped.text(), "weave_mcp_http_rate_limited_total"),
        denied
    );

    server.shutdown_and_join().unwrap();
}

#[test]
fn x_forwarded_for_does_not_bypass_peer_ip_limit() {
    let server = weave_mcp::http::serve(ServerConfig::default(), opts(1, 1, false)).unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));

    assert_eq!(post_mcp(&base, &[]).status, 200);
    let spoofed = post_mcp(
        &base,
        &[("X-Forwarded-For", "203.0.113.9, 198.51.100.1")],
    );
    assert_eq!(
        spoofed.status, 429,
        "spoofed XFF must not bypass peer IP limit: {}",
        spoofed.text()
    );
    assert_eq!(spoofed.json()["error"], "rate limit exceeded");
    assert!(
        !spoofed.text().contains("203.0.113"),
        "must not echo client IP"
    );

    server.shutdown_and_join().unwrap();
}

#[test]
fn rate_limited_ip_rejected_before_body_read() {
    use std::time::Instant;

    let server = weave_mcp::http::serve(ServerConfig::default(), opts(1, 1, false)).unwrap();
    let base = format!("http://{}", server.addr());
    let host = base.strip_prefix("http://").unwrap();
    std::thread::sleep(Duration::from_millis(20));

    // Exhaust the burst.
    assert_eq!(post_mcp(&base, &[]).status, 200);
    assert_eq!(post_mcp(&base, &[]).status, 429);

    // Declared 1 MiB body, send only the request line + headers, then wait for
    // the response — must 429 immediately without waiting for the body.
    let mut stream = TcpStream::connect(host).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    let req = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: 1048576\r\n\r\n"
    );
    let started = Instant::now();
    stream.write_all(req.as_bytes()).unwrap();
    stream.flush().unwrap();
    // Deliberately do NOT write the body.
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "rate-limited reply must not wait for body; took {elapsed:?}"
    );
    let head = std::str::from_utf8(&raw).unwrap_or("");
    assert!(
        head.starts_with("HTTP/1.1 429"),
        "expected 429 before body read, got:\n{head}"
    );
    assert!(head.contains("Retry-After:"));
    assert!(head.contains("Cache-Control: no-store"));
    assert!(head.contains(r#"{"error":"rate limit exceeded"}"#));

    server.shutdown_and_join().unwrap();
}

#[test]
fn cli_rejects_burst_without_rps_and_bad_values() {
    let bin = env!("CARGO_BIN_EXE_weave-mcp");
    let run = |args: &[&str]| {
        let out = std::process::Command::new(bin)
            .args(args)
            .output()
            .expect("run weave-mcp");
        (
            out.status.code().unwrap_or(1),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };

    let (code, err) = run(&["--http", "127.0.0.1:0", "--rate-limit-burst", "5"]);
    assert_ne!(code, 0);
    assert!(
        err.contains("--rate-limit-burst requires --rate-limit-rps"),
        "{err}"
    );

    let (code, err) = run(&["--rate-limit-rps", "10"]);
    assert_ne!(code, 0);
    assert!(err.contains("--rate-limit-rps requires --http"), "{err}");

    let (code, err) = run(&["--http", "127.0.0.1:0", "--rate-limit-rps", "0"]);
    assert_ne!(code, 0);
    assert!(err.contains("rate-limit-rps"), "{err}");

    let (code, err) = run(&["--http", "127.0.0.1:0", "--rate-limit-rps", "nope"]);
    assert_ne!(code, 0);
    assert!(err.contains("bad --rate-limit-rps"), "{err}");
    assert!(!err.contains('\u{0001}'));

    let nasty = "1\u{0001}2".to_string();
    let (code, err) = run(&["--http", "127.0.0.1:0", "--rate-limit-rps", &nasty]);
    assert_ne!(code, 0);
    assert!(err.contains("bad --rate-limit-rps"), "{err}");
    assert!(!err.contains('\u{0001}'), "control char must be escaped: {err}");
}
