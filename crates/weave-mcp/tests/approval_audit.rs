//! Approval receipts (`--approval-secret-env`) and append-only `--audit-log`.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value as Json};
use weave::{parse_policy, plan_hash, ApprovalReceipt, Effect, Engine, ToolSpec, Value};
use weave_mcp::http::{HttpOptions, DEFAULT_MAX_BODY_BYTES};
use weave_mcp::{
    gate_plan_with_approval, handle_with, AuditLog, RequestControl, ServerConfig, PLAN_SCHEMA_URI,
};

const HMAC_SECRET: &str = "PLANTED-HMAC-SECRET-do-not-leak-9f3a";
const BEARER_TOKEN: &str = "PLANTED-BEARER-TOKEN-do-not-leak-7c1b";
const SENSITIVE_ARG: &str = "SENSITIVE-TOOL-ARG-do-not-leak-42";

fn tmp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "weave-mcp-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn mcp_bin(args: &[&str], envs: &[(&str, &str)]) -> (i32, String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_weave-mcp"));
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    // Clear approval env unless explicitly set so fail-closed tests are reliable.
    if !envs.iter().any(|(k, _)| *k == "WEAVE_APPROVAL_SECRET") {
        cmd.env_remove("WEAVE_APPROVAL_SECRET");
    }
    let output = cmd.output().unwrap();
    (
        output.status.code().unwrap_or(1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn close_tools() -> Json {
    json!([{"name":"close","effect":"irreversible","arity":1,"behavior":"const","result":{"t":"str","v":"ok"}}])
}

/// Plan the same way `weave_run` / `weave_gate` do (including echo_last_expression).
fn live_plan_hash(source: &str) -> (weave::Plan, String) {
    let source = weave::echo_last_expression(source);
    let mut engine = Engine::new();
    engine.register("close", ToolSpec::effect(Effect::Irreversible), |args, _| {
        Ok(args.first().cloned().unwrap_or(Value::Null))
    });
    let plan = engine.plan(&source).unwrap();
    let digest = plan_hash(&plan).unwrap();
    (plan, digest)
}

fn signed_receipt(plan_hash_value: &str, approver: &str, expires_at: &str) -> ApprovalReceipt {
    let mut receipt = ApprovalReceipt {
        plan_hash: plan_hash_value.to_string(),
        approved_at: "2024-06-01T00:00:00Z".into(),
        approver: Some(approver.into()),
        policy_id: Some("payments-v1".into()),
        allowed_writes: vec!["close".into()],
        signature: None,
        expires_at: Some(expires_at.into()),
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

fn config_with(policy_json: &str, secret: Option<&str>, audit: Option<&Path>) -> ServerConfig {
    let mut config = ServerConfig::default().with_policy(parse_policy(policy_json).unwrap());
    if let Some(secret) = secret {
        config = config.with_approval_secret(secret.as_bytes().to_vec());
    }
    if let Some(path) = audit {
        config = config.with_audit_log(Arc::new(AuditLog::open(path).unwrap()));
    }
    config
}

#[test]
fn approval_secret_env_fails_closed_when_unset_or_empty() {
    let (code, _, stderr) = mcp_bin(&["--approval-secret-env", "WEAVE_APPROVAL_SECRET"], &[]);
    assert_ne!(code, 0);
    assert!(
        stderr.contains("unset") || stderr.contains("empty"),
        "{stderr}"
    );

    let (code, _, stderr) = mcp_bin(
        &["--approval-secret-env", "WEAVE_APPROVAL_SECRET"],
        &[("WEAVE_APPROVAL_SECRET", "")],
    );
    assert_ne!(code, 0);
    assert!(stderr.contains("empty"), "{stderr}");
}

#[test]
fn audit_log_fails_closed_for_directory_and_misspelled_require_approval() {
    let dir = tmp_dir("audit-fail");
    let (code, _, stderr) = mcp_bin(&["--audit-log", dir.to_str().unwrap()], &[]);
    assert_ne!(code, 0);
    assert!(stderr.contains("directory"), "{stderr}");

    let policy = dir.join("bad.json");
    fs::write(
        &policy,
        r#"{ "require_approval_for_effects": ["ireversible"] }"#,
    )
    .unwrap();
    let (code, _, stderr) = mcp_bin(&["--policy", policy.to_str().unwrap()], &[]);
    assert_ne!(code, 0);
    assert!(stderr.contains("invalid effect"), "{stderr}");
    assert!(!stderr.contains("ireversible"), "zero-echo violated: {stderr}");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn receipt_allows_require_approval_but_never_bypasses_hard_denials() {
    let source = "x = close(\"T-1\")\n";
    let (plan, digest) = live_plan_hash(source);
    let receipt = signed_receipt(&digest, "alice", "2099-01-01T00:00:00Z");

    let config = config_with(
        r#"{ "require_approval_for_effects": ["irreversible"] }"#,
        Some(HMAC_SECRET),
        None,
    );
    // Missing receipt → denied, zero tool work.
    let denied = handle_with(
        &json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "tools": close_tools()
            }}
        }),
        &config,
    )
    .unwrap();
    assert_eq!(denied["result"]["isError"], true);
    let body: Json = serde_json::from_str(denied["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["allowed"], false);

    // Valid receipt → allowed.
    let allowed = handle_with(
        &json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "approval_receipt": receipt_json(&receipt),
                "tools": close_tools()
            }}
        }),
        &config,
    )
    .unwrap();
    assert_eq!(allowed["result"]["isError"], false, "{allowed}");

    // Valid receipt + forbid_writes → still denied.
    let hard = config_with(
        r#"{ "forbid_writes": true, "require_approval_for_effects": ["irreversible"] }"#,
        Some(HMAC_SECRET),
        None,
    );
    let still = handle_with(
        &json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "approval_receipt": receipt_json(&receipt),
                "tools": close_tools()
            }}
        }),
        &hard,
    )
    .unwrap();
    assert_eq!(still["result"]["isError"], true);
    let body: Json = serde_json::from_str(still["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(
        body["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str().unwrap().contains("writes forbidden")),
        "{body}"
    );

    // gate_plan_with_approval: deny_tools / max_calls never bypassed.
    for policy_json in [
        r#"{ "deny_tools": ["close"], "require_approval_for_effects": ["irreversible"] }"#,
        r#"{ "deny_effects": ["irreversible"], "require_approval_for_effects": ["irreversible"] }"#,
        r#"{ "max_calls": 0, "require_approval_for_effects": ["irreversible"] }"#,
    ] {
        let policy = parse_policy(policy_json).unwrap();
        let gated = gate_plan_with_approval(
            &plan,
            Some(&policy),
            None,
            Some(HMAC_SECRET.as_bytes()),
            Some(&receipt),
            None,
        )
        .unwrap();
        assert!(!gated.allowed, "{policy_json}");
    }
}

#[test]
fn require_approval_without_secret_fails_closed() {
    let config = config_with(
        r#"{ "require_approval_for_effects": ["irreversible"] }"#,
        None,
        None,
    );
    let source = "x = close(\"T-1\")\n";
    let (_plan, digest) = live_plan_hash(source);
    let receipt = signed_receipt(&digest, "alice", "2099-01-01T00:00:00Z");
    let denied = handle_with(
        &json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "approval_receipt": receipt_json(&receipt),
                "tools": close_tools()
            }}
        }),
        &config,
    )
    .unwrap();
    assert_eq!(denied["result"]["isError"], true);
    let text = denied["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("no verification secret") || text.contains("approval"), "{text}");
    assert!(!text.contains(HMAC_SECRET), "{text}");
    assert!(!text.contains(receipt.signature.as_ref().unwrap()), "{text}");
}

#[test]
fn audit_log_stdio_records_decisions_without_secrets() {
    let dir = tmp_dir("audit-stdio");
    let audit_path = dir.join("audit.jsonl");
    let policy_path = dir.join("policy.json");
    fs::write(
        &policy_path,
        r#"{ "require_approval_for_effects": ["irreversible"] }"#,
    )
    .unwrap();

    let source = "x = close(\"T-1\")\n";
    let (_plan, digest) = live_plan_hash(source);
    let receipt = signed_receipt(&digest, "alice", "2099-01-01T00:00:00Z");
    let signature = receipt.signature.clone().unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_weave-mcp"))
        .args([
            "--policy",
            policy_path.to_str().unwrap(),
            "--approval-secret-env",
            "WEAVE_APPROVAL_SECRET",
            "--audit-log",
            audit_path.to_str().unwrap(),
        ])
        .env("WEAVE_APPROVAL_SECRET", HMAC_SECRET)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    let requests = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "tools": close_tools()
            }}
        }),
        json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "approval_receipt": receipt_json(&receipt),
                "tools": close_tools()
            }}
        }),
        json!({
            "jsonrpc":"2.0","id":4,"method":"tools/call",
            "params":{"name":"weave_gate","arguments":{
                "script": source,
                "approval_receipt": receipt_json(&receipt),
                "tools": close_tools()
            }}
        }),
    ];
    let mut replies = Vec::new();
    for request in &requests {
        writeln!(stdin, "{request}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        replies.push(line);
    }
    drop(stdin);
    let mut stderr = String::new();
    child.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
    child.wait().unwrap();

    let audit = fs::read_to_string(&audit_path).unwrap();
    let lines: Vec<Json> = audit
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(lines.len() >= 3, "{audit}");
    assert!(lines.iter().any(|l| l["event"] == "weave_run" && l["decision"] == "denied"));
    assert!(lines.iter().any(|l| {
        l["event"] == "weave_run" && l["decision"] == "allowed" && l["approved_by"] == "alice"
    }));
    assert!(lines.iter().any(|l| l["event"] == "weave_gate" && l["decision"] == "allowed"));
    for line in &lines {
        assert_eq!(line["transport"], "stdio");
        assert!(line.get("ts").and_then(|v| v.as_str()).is_some());
    }

    let blob = format!("{audit}\n{replies:?}\n{stderr}");
    for secret in [HMAC_SECRET, &signature, BEARER_TOKEN, SENSITIVE_ARG] {
        assert!(!blob.contains(secret), "leaked {secret}\n{blob}");
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn audit_log_http_concurrent_and_privacy() {
    let dir = tmp_dir("audit-http");
    let audit_path = dir.join("audit.jsonl");
    let config = config_with(
        r#"{ "require_approval_for_effects": ["irreversible"] }"#,
        Some(HMAC_SECRET),
        Some(&audit_path),
    );
    let server = weave_mcp::http::serve(
        config,
        HttpOptions {
            bind: "127.0.0.1:0".parse().unwrap(),
            bearer_token: Some(BEARER_TOKEN.into()),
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
        },
    )
    .unwrap();
    let host = server.addr().to_string();
    std::thread::sleep(Duration::from_millis(20));

    let source = "x = close(\"T-1\")\n";
    let (_plan, digest) = live_plan_hash(source);
    let receipt = signed_receipt(&digest, "bob", "2099-01-01T00:00:00Z");
    let signature = receipt.signature.clone().unwrap();

    let post = |body: Json| {
        let raw = body.to_string();
        let mut stream = TcpStream::connect(&host).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let req = format!(
            "POST /mcp HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {BEARER_TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            raw.len()
        );
        stream.write_all(req.as_bytes()).unwrap();
        stream.write_all(raw.as_bytes()).unwrap();
        let mut out = Vec::new();
        stream.read_to_end(&mut out).unwrap();
        String::from_utf8_lossy(&out).into_owned()
    };

    let init = post(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}));
    assert!(init.contains("200"), "{init}");

    let handles: Vec<_> = (0..4)
        .map(|i| {
            let host = host.clone();
            let receipt = receipt_json(&receipt);
            let tools = close_tools();
            std::thread::spawn(move || {
                let raw = json!({
                    "jsonrpc":"2.0","id":i+10,"method":"tools/call",
                    "params":{"name":"weave_run","arguments":{
                        "source":"x = close(\"T-1\")\n",
                        "approval_receipt": receipt,
                        "tools": tools
                    }}
                })
                .to_string();
                let mut stream = TcpStream::connect(&host).unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let req = format!(
                    "POST /mcp HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {BEARER_TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    raw.len()
                );
                stream.write_all(req.as_bytes()).unwrap();
                stream.write_all(raw.as_bytes()).unwrap();
                let mut out = Vec::new();
                stream.read_to_end(&mut out).unwrap();
                String::from_utf8_lossy(&out).into_owned()
            })
        })
        .collect();
    for handle in handles {
        let resp = handle.join().unwrap();
        assert!(resp.contains("200"), "{resp}");
        assert!(!resp.contains(HMAC_SECRET));
        assert!(!resp.contains(&signature));
    }

    // Give writers a moment to flush.
    std::thread::sleep(Duration::from_millis(50));
    drop(server);

    let audit = fs::read_to_string(&audit_path).unwrap();
    let lines: Vec<Json> = audit
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str(l).expect(l))
        .collect();
    assert!(lines.len() >= 4, "{audit}");
    for line in &lines {
        assert_eq!(line["transport"], "http");
        assert_eq!(line["event"], "weave_run");
        assert_eq!(line["decision"], "allowed");
        assert_eq!(line["approved_by"], "bob");
        assert_eq!(line["plan_hash"].as_str().unwrap().len(), 64);
    }
    for secret in [HMAC_SECRET, &signature, BEARER_TOKEN, SENSITIVE_ARG] {
        assert!(!audit.contains(secret), "leaked {secret}\n{audit}");
    }
    let _ = fs::remove_dir_all(dir);
    let _ = PLAN_SCHEMA_URI;
    let _ = RequestControl::default();
}

#[test]
fn malformed_approval_receipt_never_leaks_signature_into_response_or_audit() {
    let planted_sig = "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef9999";
    let planted_writes = "PLANTED-ALLOWED-WRITES-SECRET-do-not-leak";
    let dir = tmp_dir("audit-malformed");
    let audit_path = dir.join("audit.jsonl");
    let config = config_with(
        r#"{ "require_approval_for_effects": ["irreversible"] }"#,
        Some(HMAC_SECRET),
        Some(&audit_path),
    );
    let source = "x = close(\"T-1\")\n";

    // 1) Double-encoded receipt string containing a planted signature.
    let as_string = json!(format!(
        r#"{{"plan_hash":"{}","approved_at":"2024-01-15T12:00:00Z","signature":"{planted_sig}"}}"#,
        "a".repeat(64)
    ));
    let resp = handle_with(
        &json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "approval_receipt": as_string,
                "tools": close_tools()
            }}
        }),
        &config,
    )
    .unwrap();
    assert_eq!(resp["result"]["isError"], true);
    let blob = resp.to_string();
    assert!(!blob.contains(planted_sig), "leaked signature in RPC: {blob}");
    assert!(!blob.contains("deadbeef"), "leaked signature fragment in RPC: {blob}");

    // 2) Wrong-typed fields inside an object (integer signature, string allowed_writes).
    let wrong_typed = json!({
        "plan_hash": "a".repeat(64),
        "approved_at": "2024-01-15T12:00:00Z",
        "signature": 42,
        "allowed_writes": planted_writes
    });
    let resp = handle_with(
        &json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "approval_receipt": wrong_typed,
                "tools": close_tools()
            }}
        }),
        &config,
    )
    .unwrap();
    assert_eq!(resp["result"]["isError"], true);
    let blob = resp.to_string();
    assert!(!blob.contains(planted_writes), "leaked planted writes in RPC: {blob}");
    assert!(!blob.contains(planted_sig), "leaked signature in RPC: {blob}");

    let audit = fs::read_to_string(&audit_path).unwrap();
    assert!(
        audit.lines().filter(|l| !l.is_empty()).count() >= 2,
        "expected audit lines for both malformed attempts: {audit}"
    );
    for planted in [planted_sig, planted_writes, "deadbeef", HMAC_SECRET] {
        assert!(!audit.contains(planted), "leaked {planted} in audit:\n{audit}");
    }
    let _ = fs::remove_dir_all(dir);
}
