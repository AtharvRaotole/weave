//! Streamable HTTP transport and plan.v1 schema integration tests.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde_json::{json, Value as Json};
use weave_mcp::http::{HttpOptions, DEFAULT_MAX_BODY_BYTES};
use weave_mcp::{
    plan_json_from_tool_text, plan_output_schema, validate_plan_json, ServerConfig, PLAN_SCHEMA_URI,
};

fn start(token: Option<&str>) -> (weave_mcp::http::HttpServer, String) {
    let opts = HttpOptions {
        bind: "127.0.0.1:0".parse().unwrap(),
        bearer_token: token.map(str::to_string),
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        allow_unauthenticated_non_loopback: false,
    };
    let server = weave_mcp::http::serve(ServerConfig::default(), opts).unwrap();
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
        .expect("HTTP headers")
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

fn post_mcp(base: &str, token: Option<&str>, session: Option<&str>, message: &Json) -> HttpResponse {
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
    assert_eq!(names, ["weave_check", "weave_plan", "weave_run", "weave_replay"]);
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
    let opts = HttpOptions {
        bind: "127.0.0.1:0".parse().unwrap(),
        bearer_token: None,
        max_body_bytes: 64,
        allow_unauthenticated_non_loopback: false,
    };
    let server = weave_mcp::http::serve(ServerConfig::default(), opts).unwrap();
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
    let opts = HttpOptions {
        bind: "0.0.0.0:0".parse().unwrap(),
        bearer_token: None,
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        allow_unauthenticated_non_loopback: false,
    };
    let err = weave_mcp::http::serve(ServerConfig::default(), opts).unwrap_err();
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
