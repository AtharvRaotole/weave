//! Streamable HTTP transport and plan.v1 schema integration tests.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};
use weave_mcp::http::{HttpOptions, DEFAULT_MAX_BODY_BYTES, MAX_LINE_BYTES};
use weave_mcp::{
    plan_json_from_tool_text, plan_output_schema, validate_plan_json, ServerConfig, PLAN_SCHEMA_URI,
};

fn opts(token: Option<&str>) -> HttpOptions {
    HttpOptions {
        bind: "127.0.0.1:0".parse().unwrap(),
        bearer_token: token.map(str::to_string),
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        allow_unauthenticated_non_loopback: false,
        allowed_origins: Vec::new(),
        request_timeout: weave_mcp::http::REQUEST_DEADLINE,
        header_timeout: weave_mcp::http::DEFAULT_HEADER_TIMEOUT,
        metrics_enabled: false,
        shutdown_grace_secs: weave_mcp::http::DEFAULT_SHUTDOWN_GRACE_SECS,
    rate_limit_rps: None,
    rate_limit_burst: None,
    max_connections_per_ip: None,
    }
}

fn start(token: Option<&str>) -> (weave_mcp::http::HttpServer, String) {
    let server = weave_mcp::http::serve(ServerConfig::default(), opts(token)).unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));
    (server, base)
}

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

fn get(base: &str, path: &str) -> HttpResponse {
    let host = base.strip_prefix("http://").unwrap();
    raw_request(
        host,
        &format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
        &[],
    )
}

fn post_mcp(
    base: &str,
    token: Option<&str>,
    session: Option<&str>,
    message: &Json,
) -> HttpResponse {
    post_mcp_with_origin(base, token, session, message, None)
}

fn post_mcp_with_origin(
    base: &str,
    token: Option<&str>,
    session: Option<&str>,
    message: &Json,
    origin: Option<&str>,
) -> HttpResponse {
    let host = base.strip_prefix("http://").unwrap();
    let body = message.to_string();
    let mut req = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(token) = token {
        req.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if let Some(session) = session {
        req.push_str(&format!("Mcp-Session-Id: {session}\r\n"));
    }
    if let Some(origin) = origin {
        req.push_str(&format!("Origin: {origin}\r\n"));
    }
    req.push_str("\r\n");
    raw_request(host, &req, body.as_bytes())
}

fn post_bytes(base: &str, token: Option<&str>, body: &[u8], content_type: &str) -> HttpResponse {
    let host = base.strip_prefix("http://").unwrap();
    let mut req = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(token) = token {
        req.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    req.push_str("\r\n");
    raw_request(host, &req, body)
}

#[test]
fn healthz_returns_ok_json() {
    let (server, base) = start(None);
    let resp = get(&base, "/healthz");
    assert_eq!(resp.status, 200);
    let body = resp.json();
    assert_eq!(body["status"], "ok");
    assert_eq!(body["transport"], "streamable-http");
    server.shutdown_and_join().unwrap();
}

#[test]
fn initialize_tools_and_engine_over_http() {
    let (server, base) = start(None);

    let init = post_mcp(
        &base,
        None,
        None,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "0"}
            }
        }),
    );
    assert_eq!(init.status, 200, "{}", init.text());
    let session = init.header("Mcp-Session-Id").unwrap().to_string();
    assert!(!session.is_empty());
    assert_eq!(init.json()["result"]["serverInfo"]["name"], "weave");
    assert!(init.json()["result"]["capabilities"]["resources"].is_object());

    let listed = post_mcp(
        &base,
        None,
        Some(&session),
        &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    );
    assert_eq!(listed.status, 200);
    let listed_body = listed.json();
    let names: Vec<&str> = listed_body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["weave_check", "weave_plan", "weave_gate", "weave_run", "weave_replay"]
    );
    let plan_tool = listed_body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "weave_plan")
        .unwrap()
        .clone();
    assert_eq!(plan_tool["outputSchema"], plan_output_schema());

    let tools = json!([{"name": "fetch", "effect": "read", "arity": 1, "behavior": "echo"}]);
    let check = post_mcp(
        &base,
        None,
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"weave_check","arguments":{"source":"print(fetch(\"x\"))\n","tools":tools}}
        }),
    );
    assert_eq!(check.json()["result"]["content"][0]["text"], "ok");

    let plan = post_mcp(
        &base,
        None,
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":4,"method":"tools/call",
            "params":{"name":"weave_plan","arguments":{
                "source":"for t in [\"T-1\", \"T-2\"]:\n    close(t)\n",
                "tools":[{"name":"close","effect":"reversible","arity":1,"behavior":"const",
                          "result":{"t":"str","v":"closed"},"writes":["ticket:{0}"]}]
            }}
        }),
    );
    let plan_body = plan.json();
    let plan_text = plan_body["result"]["content"][0]["text"].as_str().unwrap();
    let plan_json = plan_json_from_tool_text(plan_text).unwrap();
    validate_plan_json(&plan_json).unwrap();
    assert_eq!(plan_json["may_write"], true);
    assert_eq!(plan_body["result"]["structuredContent"], plan_json);

    let run = post_mcp(
        &base,
        None,
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":5,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{"debug":true,
                "source":"a = fetch(\"x\")\nb = fetch(\"y\")\nprint(a)\nprint(b)\n",
                "tools":tools}}
        }),
    );
    let run_json = run.json();
    let run_body: Json =
        serde_json::from_str(run_json["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(run_body["stdout"], "x\ny\n");

    let replay = post_mcp(
        &base,
        None,
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":6,"method":"tools/call",
            "params":{"name":"weave_replay","arguments":{
                "source":"a = fetch(\"x\")\nb = fetch(\"y\")\nprint(a)\nprint(b)\n",
                "trace": run_body["trace"],
                "tools": tools
            }}
        }),
    );
    let replay_json = replay.json();
    let replay_body: Json =
        serde_json::from_str(replay_json["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(replay_body, json!({"stdout": "x\ny\n", "status": "ok"}));

    let resources = post_mcp(
        &base,
        None,
        Some(&session),
        &json!({"jsonrpc":"2.0","id":7,"method":"resources/list"}),
    );
    assert_eq!(resources.json()["result"]["resources"][0]["uri"], PLAN_SCHEMA_URI);

    let host = base.strip_prefix("http://").unwrap();
    let closed = raw_request(
        host,
        &format!(
            "DELETE /mcp HTTP/1.1\r\nHost: {host}\r\nMcp-Session-Id: {session}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
        &[],
    );
    assert_eq!(closed.status, 200);

    server.shutdown_and_join().unwrap();
}

#[test]
fn bearer_token_auth_enforced() {
    let (server, base) = start(Some("correct-token"));

    let missing = post_bytes(&base, None, br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#, "application/json");
    assert_eq!(missing.status, 401);
    assert_eq!(missing.header("WWW-Authenticate"), Some("Bearer"));

    let wrong = post_bytes(
        &base,
        Some("wrong-token"),
        br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        "application/json",
    );
    assert_eq!(wrong.status, 401);
    assert!(!wrong.text().contains("correct-token"));

    let ok = post_bytes(
        &base,
        Some("correct-token"),
        br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        "application/json",
    );
    assert_eq!(ok.status, 200, "{}", ok.text());
    assert_eq!(ok.json()["result"], json!({}));

    server.shutdown_and_join().unwrap();
}

#[test]
fn oversized_body_and_malformed_json() {
    let mut options = opts(None);
    options.max_body_bytes = 64;
    let server = weave_mcp::http::serve(ServerConfig::default(), options).unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));

    let big = vec![b'a'; 128];
    let oversized = post_bytes(&base, None, &big, "application/json");
    assert_eq!(oversized.status, 413);

    let malformed = post_bytes(&base, None, b"{not-json", "application/json");
    assert_eq!(malformed.status, 200);
    assert_eq!(malformed.json()["error"]["code"], -32700);

    server.shutdown_and_join().unwrap();
}

#[test]
fn non_loopback_bind_without_token_is_rejected() {
    let mut options = opts(None);
    options.bind = "0.0.0.0:0".parse().unwrap();
    let err = weave_mcp::http::serve(ServerConfig::default(), options).unwrap_err();
    assert!(err.contains("bearer token"), "{err}");
}

#[test]
fn live_weave_plan_output_conforms_to_plan_v1_schema() {
    let (server, base) = start(None);
    let plan = post_mcp(
        &base,
        None,
        None,
        &json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"weave_plan","arguments":{
                "source":"for t in list_page(\"open\"):\n    close_ticket(t)\n",
                "tools":[
                    {"name":"list_page","effect":"read","arity":1,"behavior":"echo"},
                    {"name":"close_ticket","effect":"reversible","arity":1,"behavior":"echo","writes":["ticket:{0}"]}
                ]
            }}
        }),
    );
    assert_eq!(plan.status, 200, "{}", plan.text());
    let plan_body = plan.json();
    let text = plan_body["result"]["content"][0]["text"].as_str().unwrap();
    let value = plan_json_from_tool_text(text).unwrap();
    validate_plan_json(&value).expect("plan JSON must match plan.v1.json");
    assert_eq!(value["max_effect"], "reversible");
    assert_eq!(value["calls"][1]["writes"]["kind"], "templates");
    assert!(value["max_calls"].is_null());
    assert_eq!(plan_body["result"]["structuredContent"], value);
    server.shutdown_and_join().unwrap();
}

#[test]
fn wrong_content_type_is_rejected() {
    let (server, base) = start(None);
    let resp = post_bytes(
        &base,
        None,
        br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        "text/plain",
    );
    assert_eq!(resp.status, 415);
    server.shutdown_and_join().unwrap();
}

#[test]
fn origin_header_is_validated() {
    let (server, base) = start(None);
    let ping = json!({"jsonrpc":"2.0","id":1,"method":"ping"});

    let evil = post_mcp_with_origin(&base, None, None, &ping, Some("http://evil.example"));
    assert_eq!(evil.status, 403, "{}", evil.text());

    let loopback = post_mcp_with_origin(&base, None, None, &ping, Some("http://127.0.0.1:9999"));
    assert_eq!(loopback.status, 200, "{}", loopback.text());

    let localhost = post_mcp_with_origin(&base, None, None, &ping, Some("http://localhost"));
    assert_eq!(localhost.status, 200, "{}", localhost.text());

    let none = post_mcp_with_origin(&base, None, None, &ping, None);
    assert_eq!(none.status, 200, "{}", none.text());

    server.shutdown_and_join().unwrap();
}

#[test]
fn configured_allowed_origin_is_accepted() {
    let mut options = opts(None);
    options.allowed_origins = vec!["https://app.example".into()];
    let server = weave_mcp::http::serve(ServerConfig::default(), options).unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));
    let ping = json!({"jsonrpc":"2.0","id":1,"method":"ping"});
    let ok = post_mcp_with_origin(&base, None, None, &ping, Some("https://app.example"));
    assert_eq!(ok.status, 200, "{}", ok.text());
    let bad = post_mcp_with_origin(&base, None, None, &ping, Some("https://other.example"));
    assert_eq!(bad.status, 403);
    server.shutdown_and_join().unwrap();
}

#[test]
fn oversized_request_and_header_lines_are_rejected() {
    let (server, base) = start(None);
    let host = base.strip_prefix("http://").unwrap();

    let huge_target = format!("/{}", "a".repeat(MAX_LINE_BYTES + 64));
    let uri = raw_request(
        host,
        &format!("GET {huge_target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
        &[],
    );
    assert_eq!(uri.status, 414, "{}", uri.text());

    let huge_header = format!("X-Pad: {}\r\n", "b".repeat(MAX_LINE_BYTES + 64));
    let headers = raw_request(
        host,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: {host}\r\n{huge_header}Content-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        ),
        &[],
    );
    assert_eq!(headers.status, 431, "{}", headers.text());

    server.shutdown_and_join().unwrap();
}

#[test]
fn unknown_session_returns_404() {
    let (server, base) = start(None);
    let ping = post_mcp(
        &base,
        None,
        Some("missing-session"),
        &json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
    );
    assert_eq!(ping.status, 404, "{}", ping.text());

    let host = base.strip_prefix("http://").unwrap();
    let deleted = raw_request(
        host,
        &format!(
            "DELETE /mcp HTTP/1.1\r\nHost: {host}\r\nMcp-Session-Id: missing-session\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
        &[],
    );
    assert_eq!(deleted.status, 404, "{}", deleted.text());
    server.shutdown_and_join().unwrap();
}

#[test]
fn get_mcp_returns_405() {
    let (server, base) = start(None);
    let resp = get(&base, "/mcp");
    assert_eq!(resp.status, 405, "{}", resp.text());
    assert_eq!(resp.header("Allow"), Some("POST, DELETE"));
    server.shutdown_and_join().unwrap();
}

#[test]
fn chunked_body_roundtrip_and_oversize() {
    let mut options = opts(None);
    options.max_body_bytes = 64;
    let server = weave_mcp::http::serve(ServerConfig::default(), options).unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));
    let host = base.strip_prefix("http://").unwrap();

    let payload = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let chunk1 = &payload[..20];
    let chunk2 = &payload[20..];
    let mut chunked = Vec::new();
    chunked.extend_from_slice(format!("{:x}\r\n", chunk1.len()).as_bytes());
    chunked.extend_from_slice(chunk1);
    chunked.extend_from_slice(b"\r\n");
    chunked.extend_from_slice(format!("{:x}\r\n", chunk2.len()).as_bytes());
    chunked.extend_from_slice(chunk2);
    chunked.extend_from_slice(b"\r\n0\r\n\r\n");
    let ok = raw_request(
        host,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        ),
        &chunked,
    );
    assert_eq!(ok.status, 200, "{}", ok.text());
    assert_eq!(ok.json()["result"], json!({}));

    let oversized_chunk = format!(
        "{:x}\r\n{}\r\n0\r\n\r\n",
        128,
        "x".repeat(128)
    );
    let too_big = raw_request(
        host,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        ),
        oversized_chunk.as_bytes(),
    );
    assert_eq!(too_big.status, 413, "{}", too_big.text());

    server.shutdown_and_join().unwrap();
}

#[test]
fn slowloris_request_line_hits_wall_clock_deadline() {
    let mut options = opts(None);
    options.request_timeout = Duration::from_millis(300);
    options.header_timeout = Duration::from_millis(300);
    let server = weave_mcp::http::serve(ServerConfig::default(), options).unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));
    let host = base.strip_prefix("http://").unwrap();

    let started = Instant::now();
    let mut stream = TcpStream::connect(host).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    stream.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
    // Drip one byte of a request line every 80 ms without sending '\n'.
    // Under the old read_line path this would stretch far past the deadline;
    // with wall-clock checks the server must abort promptly.
    for &byte in b"GET /slowloris HTTP/1.1" {
        if started.elapsed() > Duration::from_secs(2) {
            break;
        }
        if stream.write_all(&[byte]).is_err() {
            break;
        }
        let _ = stream.flush();
        std::thread::sleep(Duration::from_millis(80));
    }
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "slowloris held the connection open for {elapsed:?}"
    );
    let text = String::from_utf8_lossy(&raw);
    assert!(
        text.contains("408") || text.contains("Request Timeout"),
        "expected 408 Request Timeout, got: {text:?}"
    );
    server.shutdown_and_join().unwrap();
}

#[test]
fn header_timeout_is_shorter_than_request_timeout() {
    // header_timeout=200ms, request_timeout=5s: a stalled request line must
    // 408 within ~1s, not wait for the full body budget.
    let mut options = opts(None);
    options.header_timeout = Duration::from_millis(200);
    options.request_timeout = Duration::from_secs(5);
    let server = weave_mcp::http::serve(ServerConfig::default(), options).unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));
    let host = base.strip_prefix("http://").unwrap();

    let started = Instant::now();
    let mut stream = TcpStream::connect(host).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    stream.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
    stream.write_all(b"POST ").unwrap();
    let _ = stream.flush();
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(1),
        "header timeout should fire well under request_timeout; took {elapsed:?}"
    );
    assert!(
        elapsed >= Duration::from_millis(150),
        "should wait roughly for header_timeout, got {elapsed:?}"
    );
    let text = String::from_utf8_lossy(&raw);
    assert!(
        text.contains("408") || text.contains("Request Timeout"),
        "expected 408 Request Timeout, got: {text:?}"
    );
    server.shutdown_and_join().unwrap();
}

#[test]
fn duplicate_content_length_is_rejected() {
    let (server, base) = start(None);
    let host = base.strip_prefix("http://").unwrap();
    let body = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let resp = raw_request(
        host,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len(),
            body.len()
        ),
        body,
    );
    assert_eq!(resp.status, 400, "{}", resp.text());
    assert!(
        resp.text().contains("duplicate Content-Length"),
        "{}",
        resp.text()
    );
    server.shutdown_and_join().unwrap();
}

#[test]
fn duplicate_transfer_encoding_is_rejected() {
    let (server, base) = start(None);
    let host = base.strip_prefix("http://").unwrap();
    let resp = raw_request(
        host,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n\
             Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        ),
        b"0\r\n\r\n",
    );
    assert_eq!(resp.status, 400, "{}", resp.text());
    assert!(
        resp.text().contains("duplicate Transfer-Encoding"),
        "{}",
        resp.text()
    );
    server.shutdown_and_join().unwrap();
}

#[test]
fn duplicate_origin_is_rejected_fail_closed() {
    let (server, base) = start(None);
    let host = base.strip_prefix("http://").unwrap();
    let body = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    // First Origin is loopback (would be allowed); second is hostile. Must not
    // silently authorize on the first match.
    let resp = raw_request(
        host,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n\
             Origin: http://127.0.0.1\r\nOrigin: http://evil.example\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        ),
        body,
    );
    assert_eq!(resp.status, 400, "{}", resp.text());
    assert!(resp.text().contains("duplicate Origin"), "{}", resp.text());
    server.shutdown_and_join().unwrap();
}

#[test]
fn duplicate_authorization_is_rejected_fail_closed() {
    let (server, base) = start(Some("correct-token"));
    let host = base.strip_prefix("http://").unwrap();
    let body = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let resp = raw_request(
        host,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n\
             Authorization: Bearer correct-token\r\nAuthorization: Bearer wrong-token\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        ),
        body,
    );
    assert_eq!(resp.status, 400, "{}", resp.text());
    assert!(
        resp.text().contains("duplicate Authorization"),
        "{}",
        resp.text()
    );
    server.shutdown_and_join().unwrap();
}

#[test]
fn duplicate_mcp_session_id_is_rejected() {
    let (server, base) = start(None);
    let host = base.strip_prefix("http://").unwrap();
    let body = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let resp = raw_request(
        host,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n\
             Mcp-Session-Id: sess-a\r\nMcp-Session-Id: sess-b\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        ),
        body,
    );
    assert_eq!(resp.status, 400, "{}", resp.text());
    assert!(
        resp.text().contains("duplicate Mcp-Session-Id"),
        "{}",
        resp.text()
    );
    server.shutdown_and_join().unwrap();
}

#[test]
fn header_timeout_cli_requires_http() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_weave-mcp"))
        .args(["--header-timeout-secs", "3"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(
        err.contains("--header-timeout-secs requires --http"),
        "{err}"
    );
}

#[test]
fn body_still_uses_request_timeout_after_fast_headers() {
    // Headers finish quickly; body arrives after header_timeout would have
    // expired. The request must still succeed under request_timeout.
    let mut options = opts(None);
    options.header_timeout = Duration::from_millis(200);
    options.request_timeout = Duration::from_secs(2);
    let server = weave_mcp::http::serve(ServerConfig::default(), options).unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));
    let host = base.strip_prefix("http://").unwrap();

    let body = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let mut stream = TcpStream::connect(host).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    stream.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
    let headers = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(headers.as_bytes()).unwrap();
    let _ = stream.flush();
    std::thread::sleep(Duration::from_millis(400));
    stream.write_all(body).unwrap();
    let _ = stream.flush();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let text = String::from_utf8_lossy(&raw);
    assert!(
        text.contains("200") || text.contains("\"jsonrpc\""),
        "body delayed past header_timeout must still succeed: {text:?}"
    );
    server.shutdown_and_join().unwrap();
}

#[test]
fn payload_too_large_closes_without_draining() {
    let mut options = opts(None);
    options.max_body_bytes = 32;
    let server = weave_mcp::http::serve(ServerConfig::default(), options).unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));
    let host = base.strip_prefix("http://").unwrap();

    let started = Instant::now();
    let mut stream = TcpStream::connect(host).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    stream.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
    // Claim a huge body but send only headers — server must 413 and close
    // without waiting for the declared length.
    let req = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: 1048576\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    assert!(started.elapsed() < Duration::from_secs(1), "413 must not drain");
    let text = String::from_utf8_lossy(&raw);
    assert!(text.contains("413"), "{text}");
    server.shutdown_and_join().unwrap();
}
