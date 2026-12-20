//! Live HTTP integration tests for opt-in per-peer-IP concurrent connection caps.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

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

fn opts(max_per_ip: usize, metrics: bool) -> HttpOptions {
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
        rate_limit_rps: None,
        rate_limit_burst: None,
        max_connections_per_ip: Some(max_per_ip),
    }
}

fn get(base: &str, path: &str) -> HttpResponse {
    let host = base.strip_prefix("http://").unwrap();
    raw_request(
        host,
        &format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
        &[],
    )
}

/// Read an accept-loop connection-cap `503`. The server writes the response
/// before reading the request, so a full client write can race the close and
/// surface `ConnectionReset`. Connect, best-effort write, then read whatever
/// landed in the TCP buffer.
fn read_accept_reject(host: &str) -> HttpResponse {
    let mut stream = TcpStream::connect(host).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    stream
        .set_write_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let req = format!("GET /healthz HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    let _ = stream.write_all(req.as_bytes());
    let _ = stream.flush();
    let mut raw = Vec::new();
    loop {
        let mut buf = [0u8; 1024];
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionAborted
                ) =>
            {
                break;
            }
            Err(err) => panic!("read reject response: {err}"),
        }
    }
    assert!(
        !raw.is_empty(),
        "expected 503 response bytes from accept-loop reject"
    );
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

/// Hold a slowloris TCP socket: connected, partial request line, no `\r\n`.
fn open_slowloris(host: &str) -> TcpStream {
    let mut stream = TcpStream::connect(host).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    // Partial request — no CRLF — keeps the worker blocked in the request-line
    // read until REQUEST_DEADLINE, holding the per-IP slot.
    stream.write_all(b"POST /mcp HTTP/1.1").unwrap();
    stream.flush().unwrap();
    stream
}

#[test]
fn valid_request_can_arrive_in_two_writes() {
    let server = weave_mcp::http::serve(ServerConfig::default(), opts(2, false)).unwrap();
    let host = server.addr();
    let mut stream = TcpStream::connect(host).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    stream
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: ")
        .unwrap();
    // The worker must wait for the rest of a valid request within its deadline.
    let mut byte = [0];
    let err = stream.peek(&mut byte).unwrap_err();
    assert!(matches!(
        err.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ));
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(stream, "{host}\r\nConnection: close\r\n\r\n").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
}

#[test]
fn third_connection_from_same_ip_gets_503_quickly() {
    let metrics = Arc::new(Metrics::new());
    let config = ServerConfig::default().with_metrics(metrics.clone());
    let server = weave_mcp::http::serve(config, opts(2, true)).unwrap();
    let base = format!("http://{}", server.addr());
    let host = base.strip_prefix("http://").unwrap();
    std::thread::sleep(Duration::from_millis(20));

    let slow1 = open_slowloris(host);
    let slow2 = open_slowloris(host);
    // Give accept/worker threads a moment to acquire permits.
    std::thread::sleep(Duration::from_millis(100));

    let started = Instant::now();
    let rejected = read_accept_reject(host);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "503 must return quickly; took {elapsed:?}"
    );
    assert_eq!(rejected.status, 503, "{}", rejected.text());
    assert_eq!(rejected.json()["error"], "too many concurrent connections");
    assert_eq!(rejected.header("Retry-After"), Some("1"));
    assert_eq!(rejected.header("Cache-Control"), Some("no-store"));
    assert_eq!(
        rejected.header("Content-Type"),
        Some("application/json")
    );

    drop(slow1);
    // Slot frees on worker/socket drop; allow a brief settle.
    std::thread::sleep(Duration::from_millis(100));
    let ok = get(&base, "/healthz");
    assert_eq!(ok.status, 200, "{}", ok.text());
    assert_eq!(ok.json()["status"], "ok");

    let scraped = get(&base, "/metrics");
    assert_eq!(scraped.status, 200, "{}", scraped.text());
    assert_eq!(
        metric_plain(scraped.text(), "weave_mcp_http_connections_rejected_total"),
        1
    );

    drop(slow2);
    server.shutdown_and_join().unwrap();
}

#[test]
fn closing_one_slowloris_allows_mcp_post() {
    let server = weave_mcp::http::serve(ServerConfig::default(), opts(2, false)).unwrap();
    let base = format!("http://{}", server.addr());
    let host = base.strip_prefix("http://").unwrap();
    std::thread::sleep(Duration::from_millis(20));

    let slow1 = open_slowloris(host);
    let slow2 = open_slowloris(host);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(read_accept_reject(host).status, 503);

    drop(slow1);
    std::thread::sleep(Duration::from_millis(100));

    let body = json!({"jsonrpc":"2.0","id":1,"method":"ping"}).to_string();
    let req = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let resp = raw_request(host, &req, body.as_bytes());
    assert_eq!(resp.status, 200, "{}", resp.text());

    drop(slow2);
    server.shutdown_and_join().unwrap();
}

#[test]
fn cli_rejects_without_http_probe_and_bad_values() {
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

    let (code, err) = run(&["--max-connections-per-ip", "2"]);
    assert_ne!(code, 0);
    assert!(
        err.contains("--max-connections-per-ip requires --http"),
        "{err}"
    );

    let (code, err) = run(&[
        "--probe",
        "http://127.0.0.1:9/healthz",
        "--max-connections-per-ip",
        "2",
    ]);
    assert_ne!(code, 0);
    assert!(
        err.contains("--max-connections-per-ip is incompatible with --probe"),
        "{err}"
    );

    let (code, err) = run(&["--http", "127.0.0.1:0", "--max-connections-per-ip", "0"]);
    assert_ne!(code, 0);
    assert!(err.contains("max-connections-per-ip"), "{err}");

    let (code, err) = run(&[
        "--http",
        "127.0.0.1:0",
        "--max-connections-per-ip",
        "9999",
    ]);
    assert_ne!(code, 0);
    assert!(err.contains("max-connections-per-ip"), "{err}");

    let (code, err) = run(&[
        "--http",
        "127.0.0.1:0",
        "--max-connections-per-ip",
        "nope",
    ]);
    assert_ne!(code, 0);
    assert!(err.contains("bad --max-connections-per-ip"), "{err}");

    let nasty = "1\u{0001}2".to_string();
    let (code, err) = run(&[
        "--http",
        "127.0.0.1:0",
        "--max-connections-per-ip",
        &nasty,
    ]);
    assert_ne!(code, 0);
    assert!(err.contains("bad --max-connections-per-ip"), "{err}");
    assert!(
        !err.contains('\u{0001}'),
        "control char must be escaped: {err}"
    );
}
