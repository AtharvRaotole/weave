//! Server `--policy` startup, `weave_gate`, and fail-closed `weave_run` enforcement.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value as Json};
use weave::{parse_policy, Effect, Engine, ToolSpec, Value};
use weave_mcp::http::{HttpOptions, DEFAULT_MAX_BODY_BYTES, REQUEST_DEADLINE};
use weave_mcp::{gate_plan, handle_with, handle_with_control, RequestControl, ServerConfig};

fn temp_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "weave-mcp-policy-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn mcp_bin(args: &[&str]) -> (i32, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_weave-mcp"))
        .args(args)
        .output()
        .expect("run weave-mcp");
    (
        output.status.code().unwrap_or(1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn config_with_policy(policy_json: &str) -> ServerConfig {
    ServerConfig::default().with_policy(parse_policy(policy_json).unwrap())
}

fn call(config: &ServerConfig, name: &str, arguments: Json) -> Json {
    let message = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments}
    });
    handle_with(&message, config).unwrap()["result"].clone()
}

fn text_of(result: &Json) -> &str {
    result["content"][0]["text"].as_str().unwrap()
}

#[test]
fn policy_flag_fails_closed_at_startup() {
    let dir = temp_dir();
    let missing = dir.join("missing.json");
    let (code, _, stderr) = mcp_bin(&["--policy", missing.to_str().unwrap()]);
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("policy file is unreadable"), "{stderr}");

    let malformed = dir.join("bad.json");
    fs::write(&malformed, "{ not json").unwrap();
    let (code, _, stderr) = mcp_bin(&["--policy", malformed.to_str().unwrap()]);
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("invalid policy JSON"), "{stderr}");

    let unknown = dir.join("unknown.json");
    fs::write(&unknown, r#"{ "forbid_write": true }"#).unwrap();
    let (code, _, stderr) = mcp_bin(&["--policy", unknown.to_str().unwrap()]);
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("unknown field"), "{stderr}");
    assert!(!stderr.contains("forbid_write"), "zero-echo violated: {stderr}");

    let typo_effect = dir.join("typo_effect.json");
    fs::write(&typo_effect, r#"{ "deny_effects": ["ireversible"] }"#).unwrap();
    let (code, _, stderr) = mcp_bin(&["--policy", typo_effect.to_str().unwrap()]);
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("invalid effect"), "{stderr}");
    assert!(!stderr.contains("ireversible"), "zero-echo violated: {stderr}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn weave_gate_allows_denies_and_rejects_invalid_inline_policy() {
    let config = ServerConfig::default();
    let tools = json!([{"name": "weather", "effect": "read", "arity": 1, "behavior": "echo"}]);

    let allowed = call(
        &config,
        "weave_gate",
        json!({
            "script": "print(weather(\"Paris\"))\n",
            "tools": tools,
            "policy": { "deny_effects": ["irreversible"], "max_calls": 5 }
        }),
    );
    assert_eq!(allowed["isError"], false, "{}", text_of(&allowed));
    let body = &allowed["structuredContent"];
    assert_eq!(body["allowed"], true);
    assert_eq!(body["violations"], json!([]));
    assert_eq!(body["plan_hash"].as_str().unwrap().len(), 64);
    assert_eq!(body, &serde_json::from_str::<Json>(text_of(&allowed)).unwrap());

    let denied = call(
        &config,
        "weave_gate",
        json!({
            "script": "close(\"T-1\")\n",
            "tools": [{"name": "close", "effect": "irreversible", "arity": 1, "behavior": "echo"}],
            "policy": { "forbid_writes": true }
        }),
    );
    assert_eq!(denied["isError"], false, "{}", text_of(&denied));
    assert_eq!(denied["structuredContent"]["allowed"], false);
    assert!(denied["structuredContent"]["violations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str().unwrap().contains("may_write")));

    let unbounded = call(
        &config,
        "weave_gate",
        json!({
            "script": "xs = [\"a\"]\nfor x in xs:\n    get(x)\n    xs.append(x)\n",
            "tools": [{"name": "get", "effect": "read", "arity": 1, "behavior": "echo"}],
            "policy": { "max_calls": 100 }
        }),
    );
    assert_eq!(unbounded["structuredContent"]["allowed"], false);
    assert!(unbounded["structuredContent"]["violations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str().unwrap().contains("unbounded")));

    let invalid = call(
        &config,
        "weave_gate",
        json!({
            "script": "print(1)\n",
            "policy": { "forbid_write": true }
        }),
    );
    assert_eq!(invalid["isError"], true);
    assert!(
        text_of(&invalid).contains("invalid policy JSON")
            || text_of(&invalid).contains("unknown field"),
        "{}",
        text_of(&invalid)
    );
}

#[test]
fn weave_gate_server_policy_and_inline_cannot_weaken() {
    let config = config_with_policy(r#"{ "forbid_writes": true }"#);
    let tools = json!([{"name": "close", "effect": "irreversible", "arity": 1, "behavior": "echo"}]);

    let server_only = call(
        &config,
        "weave_gate",
        json!({ "script": "close(\"T-1\")\n", "tools": tools }),
    );
    assert_eq!(server_only["structuredContent"]["allowed"], false);

    // Empty inline policy must not bypass server forbid_writes.
    let both = call(
        &config,
        "weave_gate",
        json!({
            "script": "close(\"T-1\")\n",
            "tools": tools,
            "policy": {}
        }),
    );
    assert_eq!(both["structuredContent"]["allowed"], false);
    assert!(both["structuredContent"]["violations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str().unwrap().contains("may_write")));

    // Inline can only add restrictions.
    let stricter = call(
        &config,
        "weave_gate",
        json!({
            "script": "print(weather(\"x\"))\n",
            "tools": [{"name": "weather", "effect": "read", "arity": 1, "behavior": "echo"}],
            "policy": { "allow_tools": [] }
        }),
    );
    assert_eq!(stricter["structuredContent"]["allowed"], false);
    assert!(stricter["structuredContent"]["violations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str().unwrap().contains("allow-list")));
}

#[test]
fn weave_run_policy_blocks_with_zero_tool_invocations() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let mut engine = Engine::new();
    engine.register("probe", ToolSpec::effect(Effect::Irreversible), move |_, _| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(Value::str("ran"))
    });
    // Shared evaluator path used by weave_run before any tool registration side effects.
    let plan = engine.plan("probe()\n").unwrap();
    let policy = parse_policy(r#"{ "forbid_writes": true }"#).unwrap();
    let gated = gate_plan(&plan, Some(&policy), None).unwrap();
    assert!(!gated.allowed);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // End-to-end through MCP: slow irreversible tool must not run when denied.
    let config = config_with_policy(r#"{ "forbid_writes": true }"#);
    let denied = call(
        &config,
        "weave_run",
        json!({
            "source": "close(\"T-1\")\n",
            "tools": [{
                "name": "close",
                "effect": "irreversible",
                "arity": 1,
                "behavior": "const",
                "result": {"t": "str", "v": "closed"},
                "delay_ms": 30_000
            }]
        }),
    );
    assert_eq!(denied["isError"], true, "{}", text_of(&denied));
    let body: Json = serde_json::from_str(text_of(&denied)).unwrap();
    assert_eq!(body["allowed"], false);
    assert_eq!(denied["structuredContent"]["allowed"], false);
    assert!(body["violations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str().unwrap().contains("may_write")));

    // Allowed scripts still run.
    let allow = config_with_policy(r#"{ "deny_effects": ["irreversible"], "max_calls": 8 }"#);
    let ok = call(
        &allow,
        "weave_run",
        json!({
            "source": "print(weather(\"Paris\"))\n",
            "tools": [{"name": "weather", "effect": "read", "arity": 1, "behavior": "echo"}]
        }),
    );
    assert_eq!(ok["isError"], false, "{}", text_of(&ok));
    let run: Json = serde_json::from_str(text_of(&ok)).unwrap();
    assert_eq!(run["stdout"], "Paris\n");

    // Unbounded loop denied by max_calls.
    let bounded = config_with_policy(r#"{ "max_calls": 100 }"#);
    let loop_denied = call(
        &bounded,
        "weave_run",
        json!({
            "source": "xs = [\"a\"]\nfor x in xs:\n    get(x)\n    xs.append(x)\n",
            "tools": [{
                "name": "get",
                "effect": "read",
                "arity": 1,
                "behavior": "const",
                "result": {"t": "str", "v": "x"},
                "delay_ms": 30_000
            }]
        }),
    );
    assert_eq!(loop_denied["isError"], true);
    assert_eq!(loop_denied["structuredContent"]["allowed"], false);
    assert!(loop_denied["structuredContent"]["violations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str().unwrap().contains("unbounded")));
}

#[test]
fn weave_run_deny_effects_never_invokes_scripted_tool() {
    let config = config_with_policy(r#"{ "deny_effects": ["irreversible"] }"#);
    let started = std::time::Instant::now();
    let denied = handle_with_control(
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "weave_run",
                "arguments": {
                    "source": "close(\"T-1\")\n",
                    "tools": [{
                        "name": "close",
                        "effect": "irreversible",
                        "arity": 1,
                        "behavior": "const",
                        "result": {"t": "str", "v": "closed"},
                        "delay_ms": 20_000
                    }]
                }
            }
        }),
        &config,
        &RequestControl::default(),
    )
    .unwrap();
    assert!(started.elapsed() < Duration::from_secs(2), "tool delay would have elapsed");
    assert_eq!(denied["result"]["isError"], true);
    assert_eq!(denied["result"]["structuredContent"]["allowed"], false);
}

fn stdio_session(policy: &str, requests: &[Json]) -> Vec<Json> {
    let dir = temp_dir();
    let policy_path = dir.join("policy.json");
    fs::write(&policy_path, policy).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_weave-mcp"))
        .args(["--policy", policy_path.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut replies = Vec::new();
    for request in requests {
        writeln!(stdin, "{request}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        replies.push(serde_json::from_str(&line).unwrap());
    }
    drop(stdin);
    let mut stderr = String::new();
    let _ = child.stderr.take().unwrap().read_to_string(&mut stderr);
    let status = child.wait().unwrap();
    assert!(status.success(), "weave-mcp exited {:?}: {stderr}", status.code());
    let _ = fs::remove_dir_all(dir);
    replies
}

#[test]
fn policy_enforced_over_stdio_binary() {
    let replies = stdio_session(
        r#"{ "forbid_writes": true }"#,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            json!({
                "jsonrpc":"2.0","id":3,"method":"tools/call",
                "params":{"name":"weave_gate","arguments":{
                    "script":"close(\"T-1\")\n",
                    "tools":[{"name":"close","effect":"irreversible","arity":1,"behavior":"echo"}]
                }}
            }),
            json!({
                "jsonrpc":"2.0","id":4,"method":"tools/call",
                "params":{"name":"weave_run","arguments":{
                    "source":"close(\"T-1\")\n",
                    "tools":[{"name":"close","effect":"irreversible","arity":1,"behavior":"const",
                              "result":{"t":"str","v":"x"},"delay_ms":20000}]
                }}
            }),
        ],
    );
    let names: Vec<&str> = replies[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"weave_gate"), "{names:?}");
    assert_eq!(replies[2]["result"]["structuredContent"]["allowed"], false);
    assert_eq!(replies[3]["result"]["isError"], true);
    assert_eq!(replies[3]["result"]["structuredContent"]["allowed"], false);
}

fn http_post(base: &str, body: &Json) -> Json {
    let host = base.strip_prefix("http://").unwrap();
    let payload = body.to_string();
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    let mut stream = TcpStream::connect(host).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    stream.write_all(payload.as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    serde_json::from_slice(&raw[split..]).unwrap()
}

#[test]
fn policy_enforced_over_http() {
    let config = config_with_policy(r#"{ "deny_effects": ["irreversible"] }"#);
    let server = weave_mcp::http::serve(
        config,
        HttpOptions {
            bind: "127.0.0.1:0".parse().unwrap(),
            bearer_token: None,
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            allow_unauthenticated_non_loopback: false,
            allowed_origins: Vec::new(),
            request_timeout: REQUEST_DEADLINE,
            header_timeout: weave_mcp::http::DEFAULT_HEADER_TIMEOUT,
            metrics_enabled: false,
            shutdown_grace_secs: weave_mcp::http::DEFAULT_SHUTDOWN_GRACE_SECS,
        rate_limit_rps: None,
        rate_limit_burst: None,
        max_connections_per_ip: None,
        },
    )
    .unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));

    let gate = http_post(
        &base,
        &json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"weave_gate","arguments":{
                "script":"close(\"T-1\")\n",
                "tools":[{"name":"close","effect":"irreversible","arity":1,"behavior":"echo"}]
            }}
        }),
    );
    assert_eq!(gate["result"]["structuredContent"]["allowed"], false);

    let run = http_post(
        &base,
        &json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source":"close(\"T-1\")\n",
                "tools":[{"name":"close","effect":"irreversible","arity":1,"behavior":"const",
                          "result":{"t":"str","v":"x"},"delay_ms":20000}]
            }}
        }),
    );
    assert_eq!(run["result"]["isError"], true);
    assert_eq!(run["result"]["structuredContent"]["allowed"], false);

    let allow = http_post(
        &base,
        &json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source":"print(weather(\"ok\"))\n",
                "tools":[{"name":"weather","effect":"read","arity":1,"behavior":"echo"}]
            }}
        }),
    );
    assert_eq!(allow["result"]["isError"], false, "{allow}");
    let body: Json = serde_json::from_str(allow["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["stdout"], "ok\n");

    let _ = server.shutdown_and_join();
}

fn upstream_config(policy_json: &str) -> ServerConfig {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_mcp_server.py");
    let python = std::env::var("PYTHON").unwrap_or_else(|_| "python3".into());
    ServerConfig::from_json(
        &json!({"upstreams": [{
            "name": "notes",
            "command": python,
            "args": [script],
            "prefix": "n_"
        }]}).to_string(),
    )
    .unwrap()
    .with_policy(parse_policy(policy_json).unwrap())
}

fn upstream_count(config: &ServerConfig, tool: &str) -> i64 {
    let result = call(config, "n_call_count", json!({"name": tool}));
    // Upstream success envelopes often omit `isError` (null), which is fine.
    assert_ne!(result["isError"], true, "{}", text_of(&result));
    text_of(&result).trim().parse().unwrap()
}

fn assert_direct_denied(result: &Json, needle: &str) {
    assert_eq!(result["isError"], true, "{}", text_of(result));
    assert_eq!(result["structuredContent"]["allowed"], false, "{result}");
    assert!(
        result["structuredContent"]["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str().unwrap().contains(needle)),
        "{result}"
    );
}

#[test]
fn direct_upstream_tools_call_honors_server_policy_with_zero_invocations() {
    // deny_effects: irreversible charge must not reach upstream.
    let deny_effects = upstream_config(r#"{ "deny_effects": ["irreversible"] }"#);
    let denied = call(&deny_effects, "n_charge", json!({"amount": 10}));
    assert_direct_denied(&denied, "denied effect");
    assert_eq!(upstream_count(&deny_effects, "charge"), 0);

    // deny_tools by exposed name.
    let deny_tools = upstream_config(r#"{ "deny_tools": ["n_charge"] }"#);
    let denied = call(&deny_tools, "n_charge", json!({"amount": 10}));
    assert_direct_denied(&denied, "is denied");
    assert_eq!(upstream_count(&deny_tools, "charge"), 0);

    // forbid_writes blocks irreversible close.
    let forbid = upstream_config(r#"{ "forbid_writes": true }"#);
    let denied = call(&forbid, "n_close", json!({"id": "T-1"}));
    assert_direct_denied(&denied, "may_write");
    assert_eq!(upstream_count(&forbid, "close"), 0);

    // allow_tools: empty allow-list denies every tool (including counters).
    let allow_none = upstream_config(r#"{ "allow_tools": [] }"#);
    let denied = call(&allow_none, "n_read_note", json!({"key": "a"}));
    assert_direct_denied(&denied, "allow-list");
    let denied_counter = call(&allow_none, "n_call_count", json!({"name": "read_note"}));
    assert_direct_denied(&denied_counter, "allow-list");

    // allow_tools with an allow-list: denied tools never reach upstream.
    let allow_list = upstream_config(r#"{ "allow_tools": ["n_read_note", "n_call_count"] }"#);
    let denied = call(&allow_list, "n_charge", json!({"amount": 10}));
    assert_direct_denied(&denied, "allow-list");
    assert_eq!(upstream_count(&allow_list, "charge"), 0);

    // Allowed direct read still succeeds when policy permits it.
    let allow_reads = upstream_config(
        r#"{ "deny_effects": ["irreversible"], "allow_tools": ["n_read_note", "n_call_count"] }"#,
    );
    let ok = call(&allow_reads, "n_read_note", json!({"key": "a"}));
    assert_ne!(ok["isError"], true, "{}", text_of(&ok));
    assert_eq!(text_of(&ok), "alpha");
    assert!(upstream_count(&allow_reads, "read_note") >= 1);
}

#[test]
fn direct_scripted_tools_call_honors_server_policy() {
    let config = ServerConfig::from_json(
        r#"{"tools":[{"name":"charge","effect":"irreversible","arity":1,"behavior":"const","result":{"t":"str","v":"charged"},"delay_ms":20000}]}"#,
    )
    .unwrap()
    .with_policy(parse_policy(r#"{ "deny_tools": ["charge"] }"#).unwrap());
    let started = std::time::Instant::now();
    let denied = call(&config, "charge", json!({"args": [1]}));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_direct_denied(&denied, "is denied");
}

#[test]
fn direct_upstream_policy_enforced_over_stdio_and_http() {
    let dir = temp_dir();
    let policy_path = dir.join("policy.json");
    fs::write(&policy_path, r#"{ "deny_effects": ["irreversible"] }"#).unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_mcp_server.py");
    let python = std::env::var("PYTHON").unwrap_or_else(|_| "python3".into());
    let config_path = dir.join("config.json");
    fs::write(
        &config_path,
        json!({"upstreams":[{"name":"notes","command":python,"args":[script],"prefix":"n_"}]}).to_string(),
    )
    .unwrap();

    // stdio binary: denied direct charge, then count stays 0.
    let replies = {
        let mut child = Command::new(env!("CARGO_BIN_EXE_weave-mcp"))
            .args([
                "--config",
                config_path.to_str().unwrap(),
                "--policy",
                policy_path.to_str().unwrap(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let requests = [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"n_charge","arguments":{"amount":5}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"n_call_count","arguments":{"name":"charge"}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"n_read_note","arguments":{"key":"a"}}}),
        ];
        let mut replies: Vec<Json> = Vec::new();
        for request in requests {
            writeln!(stdin, "{request}").unwrap();
            stdin.flush().unwrap();
            let mut line = String::new();
            stdout.read_line(&mut line).unwrap();
            replies.push(serde_json::from_str(&line).unwrap());
        }
        drop(stdin);
        let mut stderr = String::new();
        let _ = child.stderr.take().unwrap().read_to_string(&mut stderr);
        assert!(child.wait().unwrap().success(), "{stderr}");
        replies
    };
    assert_eq!(replies[1]["result"]["isError"], true);
    assert_eq!(replies[1]["result"]["structuredContent"]["allowed"], false);
    assert_eq!(replies[2]["result"]["content"][0]["text"], "0");
    assert_ne!(replies[3]["result"]["isError"], true);
    assert_eq!(replies[3]["result"]["content"][0]["text"], "alpha");

    // HTTP: same deny + zero upstream invocations.
    let config = upstream_config(r#"{ "forbid_writes": true }"#);
    let server = weave_mcp::http::serve(
        config,
        HttpOptions {
            bind: "127.0.0.1:0".parse().unwrap(),
            bearer_token: None,
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            allow_unauthenticated_non_loopback: false,
            allowed_origins: Vec::new(),
            request_timeout: REQUEST_DEADLINE,
            header_timeout: weave_mcp::http::DEFAULT_HEADER_TIMEOUT,
            metrics_enabled: false,
            shutdown_grace_secs: weave_mcp::http::DEFAULT_SHUTDOWN_GRACE_SECS,
        rate_limit_rps: None,
        rate_limit_burst: None,
        max_connections_per_ip: None,
        },
    )
    .unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(20));
    let denied = http_post(
        &base,
        &json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"n_close","arguments":{"id":"T-9"}}
        }),
    );
    assert_eq!(denied["result"]["isError"], true);
    assert_eq!(denied["result"]["structuredContent"]["allowed"], false);
    let count = http_post(
        &base,
        &json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"n_call_count","arguments":{"name":"close"}}
        }),
    );
    assert_eq!(count["result"]["content"][0]["text"], "0");
    let read = http_post(
        &base,
        &json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"n_read_note","arguments":{"key":"a"}}
        }),
    );
    assert_ne!(read["result"]["isError"], true);
    assert_eq!(read["result"]["content"][0]["text"], "alpha");
    let _ = server.shutdown_and_join();
    let _ = fs::remove_dir_all(dir);
}
