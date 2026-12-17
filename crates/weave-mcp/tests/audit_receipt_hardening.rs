//! Fail-closed audit durability, receipt TTL, and single-use ledger.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value as Json};
use weave::{parse_policy, plan_hash, ApprovalReceipt, Effect, Engine, ToolSpec, Value};
use weave_mcp::{handle_with, AuditLog, ReceiptLedger, ServerConfig};

const HMAC_SECRET: &str = "audit-receipt-hardening-secret-v1";

fn tmp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "weave-harden-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn mcp_bin(args: &[&str], envs: &[(&str, &str)]) -> (i32, String) {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_weave-mcp"));
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    if !envs.iter().any(|(k, _)| *k == "WEAVE_APPROVAL_SECRET") {
        cmd.env_remove("WEAVE_APPROVAL_SECRET");
    }
    let output = cmd.output().unwrap();
    (
        output.status.code().unwrap_or(1),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn close_tools() -> Json {
    json!([{
        "name": "close",
        "effect": "irreversible",
        "arity": 1,
        "behavior": "const",
        "result": {"t": "str", "v": "ok"},
        "delay_ms": 30_000
    }])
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
        policy_id: Some("payments-v1".into()),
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

fn text_of(result: &Json) -> &str {
    result["content"][0]["text"].as_str().unwrap_or("")
}

#[test]
fn audit_fail_closed_requires_audit_log_at_startup() {
    let (code, stderr) = mcp_bin(&["--audit-fail-closed"], &[]);
    assert_ne!(code, 0);
    assert!(stderr.contains("--audit-fail-closed requires --audit-log"), "{stderr}");
}

#[test]
fn receipt_max_ttl_and_ledger_require_approval_secret() {
    let dir = tmp_dir("startup");
    let ledger = dir.join("ledger.jsonl");
    let (code, stderr) = mcp_bin(&["--receipt-max-ttl-secs", "60"], &[]);
    assert_ne!(code, 0);
    assert!(stderr.contains("--receipt-max-ttl-secs requires --approval-secret-env"), "{stderr}");

    let (code, stderr) = mcp_bin(&["--receipt-max-ttl-secs", "0"], &[]);
    assert_ne!(code, 0);
    assert!(stderr.contains(">= 1") || stderr.contains("bad"), "{stderr}");

    let (code, stderr) = mcp_bin(&["--receipt-ledger", ledger.to_str().unwrap()], &[]);
    assert_ne!(code, 0);
    assert!(stderr.contains("--receipt-ledger requires --approval-secret-env"), "{stderr}");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn audit_fail_closed_blocks_weave_run_and_direct_call_with_zero_invocations() {
    // Devices like /dev/full are rejected at open (regular-file hardening).
    // Simulate a durable write failure via chain-mode inode swap instead:
    // open the log, replace the path with a different inode, then the next
    // append fails closed before any tool runs.
    let dir = tmp_dir("fail-closed-write");
    let path = dir.join("audit.jsonl");
    let log = AuditLog::open_with_chain(&path, true).unwrap();
    let replacement = dir.join("replacement.jsonl");
    fs::write(&replacement, "").unwrap();
    fs::rename(&replacement, &path).unwrap();

    let config = ServerConfig::default()
        .with_policy(parse_policy(r#"{}"#).unwrap())
        .with_audit_log(Arc::new(log))
        .with_audit_fail_closed(true);

    let started = Instant::now();
    let run = handle_with(
        &json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": "close(\"T-1\")\n",
                "tools": close_tools()
            }}
        }),
        &config,
    )
    .unwrap();
    assert_eq!(run["result"]["isError"], true, "{run}");
    let msg = text_of(&run["result"]);
    assert!(msg.contains("audit"), "{msg}");
    assert!(!msg.contains(HMAC_SECRET), "{msg}");
    assert!(started.elapsed() < Duration::from_secs(5), "tool should not have run");

    // Direct tools/call with a slow scripted tool must also abort before invocation.
    let path2 = dir.join("audit2.jsonl");
    let log2 = AuditLog::open_with_chain(&path2, true).unwrap();
    let replacement2 = dir.join("replacement2.jsonl");
    fs::write(&replacement2, "").unwrap();
    fs::rename(&replacement2, &path2).unwrap();

    let config = ServerConfig {
        tools: vec![weave_mcp::ScriptedTool {
            name: "probe".into(),
            description: String::new(),
            effect: Effect::Irreversible,
            arity: Some(0),
            behavior: "const".into(),
            result: Some(Value::str("ok")),
            delay_ms: 30_000,
            reads: None,
            writes: None,
            params: None,
        }],
        ..ServerConfig::default()
    }
    .with_audit_log(Arc::new(log2))
    .with_audit_fail_closed(true);

    let started = Instant::now();
    let direct = handle_with(
        &json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"probe","arguments":{}}
        }),
        &config,
    )
    .unwrap();
    assert_eq!(direct["result"]["isError"], true, "{direct}");
    assert!(
        text_of(&direct["result"]).contains("audit"),
        "{}",
        text_of(&direct["result"])
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn receipt_ledger_gate_then_run_once_replay_denied() {
    let dir = tmp_dir("ledger");
    let ledger_path = dir.join("ledger.jsonl");
    let ledger = Arc::new(ReceiptLedger::open(&ledger_path).unwrap());
    let source = "x = close(\"T-1\")\n";
    let digest = live_plan_hash(source);
    let receipt = signed_receipt(&digest);
    let sig = receipt.signature.clone().unwrap();
    let gate_tools = json!([{
        "name":"close","effect":"irreversible","arity":1,
        "behavior":"const","result":{"t":"str","v":"ok"}
    }]);

    let config = ServerConfig::default()
        .with_policy(
            parse_policy(r#"{ "require_approval_for_effects": ["irreversible"] }"#).unwrap(),
        )
        .with_approval_secret(HMAC_SECRET.as_bytes().to_vec())
        .with_receipt_ledger(ledger);

    // weave_gate is a dry-run: must NOT consume the receipt.
    let gate = handle_with(
        &json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"weave_gate","arguments":{
                "script": source,
                "approval_receipt": receipt_json(&receipt),
                "tools": gate_tools
            }}
        }),
        &config,
    )
    .unwrap();
    assert_eq!(gate["result"]["isError"], false, "{gate}");
    assert_eq!(gate["result"]["structuredContent"]["allowed"], true);
    let after_gate = fs::read_to_string(&ledger_path).unwrap_or_default();
    assert!(
        after_gate.trim().is_empty(),
        "gate must not consume the receipt: {after_gate}"
    );

    // First weave_run consumes and succeeds (fast tool without delay).
    let run_tools = json!([{
        "name": "close",
        "effect": "irreversible",
        "arity": 1,
        "behavior": "const",
        "result": {"t": "str", "v": "ok"}
    }]);
    let first = handle_with(
        &json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "approval_receipt": receipt_json(&receipt),
                "tools": run_tools
            }}
        }),
        &config,
    )
    .unwrap();
    assert_eq!(first["result"]["isError"], false, "{first}");
    let ledger_text = fs::read_to_string(&ledger_path).unwrap();
    assert!(ledger_text.contains("receipt_digest"));
    assert!(!ledger_text.contains(&sig), "must never store raw signature");

    // Post-consume weave_gate must deny honestly without consuming again.
    let gate_after = handle_with(
        &json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"weave_gate","arguments":{
                "script": source,
                "approval_receipt": receipt_json(&receipt),
                "tools": gate_tools
            }}
        }),
        &config,
    )
    .unwrap();
    assert_eq!(gate_after["result"]["isError"], false, "{gate_after}");
    assert_eq!(gate_after["result"]["structuredContent"]["allowed"], false);
    let gate_violations = gate_after["result"]["structuredContent"]["violations"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        gate_violations.iter().any(|v| {
            v.as_str()
                .unwrap_or("")
                .contains("already been used")
        }),
        "{gate_after}"
    );
    assert_eq!(
        fs::read_to_string(&ledger_path)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count(),
        1,
        "gate must not append another ledger line"
    );

    // Replay with same receipt: denied, and a slow tool must not run.
    let started = Instant::now();
    let replay = handle_with(
        &json!({
            "jsonrpc":"2.0","id":4,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "approval_receipt": receipt_json(&receipt),
                "tools": close_tools()
            }}
        }),
        &config,
    )
    .unwrap();
    assert_eq!(replay["result"]["isError"], true, "{replay}");
    let msg = text_of(&replay["result"]);
    assert!(msg.contains("already been used") || msg.contains("already"), "{msg}");
    assert!(!msg.contains(&sig), "{msg}");
    assert!(started.elapsed() < Duration::from_secs(5), "0 upstream invocations");

    // Restart-safe: reopening the ledger still blocks the same digest.
    let reloaded = ServerConfig::default()
        .with_policy(
            parse_policy(r#"{ "require_approval_for_effects": ["irreversible"] }"#).unwrap(),
        )
        .with_approval_secret(HMAC_SECRET.as_bytes().to_vec())
        .with_receipt_ledger(Arc::new(ReceiptLedger::open(&ledger_path).unwrap()));
    let again = handle_with(
        &json!({
            "jsonrpc":"2.0","id":5,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "approval_receipt": receipt_json(&receipt),
                "tools": close_tools()
            }}
        }),
        &reloaded,
    )
    .unwrap();
    assert_eq!(again["result"]["isError"], true, "{again}");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn receipt_ledger_corrupt_line_fails_closed_at_startup() {
    let dir = tmp_dir("ledger-corrupt");
    let ledger = dir.join("ledger.jsonl");
    fs::write(&ledger, "{\"receipt_digest\":\"trunc").unwrap();
    let (code, stderr) = mcp_bin(
        &[
            "--approval-secret-env",
            "WEAVE_APPROVAL_SECRET",
            "--receipt-ledger",
            ledger.to_str().unwrap(),
        ],
        &[("WEAVE_APPROVAL_SECRET", HMAC_SECRET)],
    );
    assert_ne!(code, 0, "{stderr}");
    assert!(
        stderr.contains("truncated")
            || stderr.contains("invalid")
            || stderr.contains("receipt-ledger")
            || stderr.contains("receipt_digest"),
        "{stderr}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn receipt_ledger_cross_handle_consume_admits_one() {
    let dir = tmp_dir("ledger-xproc");
    let path = dir.join("ledger.jsonl");
    let a = Arc::new(ReceiptLedger::open(&path).unwrap());
    let b = Arc::new(ReceiptLedger::open(&path).unwrap());
    let sig = "aa".repeat(32);
    let mut handles = Vec::new();
    for ledger in [a.clone(), b.clone()] {
        for _ in 0..4 {
            let ledger = ledger.clone();
            let sig = sig.clone();
            handles.push(std::thread::spawn(move || ledger.consume(&sig)));
        }
    }
    let ok = handles
        .into_iter()
        .map(|h| h.join().unwrap())
        .filter(|r| r.is_ok())
        .count();
    assert_eq!(ok, 1);
    assert_eq!(
        fs::read_to_string(&path)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count(),
        1
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn receipt_max_ttl_rejects_missing_expires_at() {
    let source = "x = close(\"T-1\")\n";
    let digest = live_plan_hash(source);
    let mut receipt = ApprovalReceipt {
        plan_hash: digest,
        approved_at: "2024-06-01T00:00:00Z".into(),
        approver: Some("alice".into()),
        policy_id: None,
        allowed_writes: vec![],
        signature: None,
        expires_at: None,
    };
    receipt.sign(HMAC_SECRET.as_bytes()).unwrap();

    let config = ServerConfig::default()
        .with_policy(
            parse_policy(r#"{ "require_approval_for_effects": ["irreversible"] }"#).unwrap(),
        )
        .with_approval_secret(HMAC_SECRET.as_bytes().to_vec())
        .with_receipt_max_ttl_secs(3600);

    let denied = handle_with(
        &json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "approval_receipt": receipt_json(&receipt),
                "tools": [{"name":"close","effect":"irreversible","arity":1,"behavior":"const","result":{"t":"str","v":"ok"}}]
            }}
        }),
        &config,
    )
    .unwrap();
    assert_eq!(denied["result"]["isError"], true);
    let body: Json =
        serde_json::from_str(text_of(&denied["result"])).unwrap_or(json!({}));
    let violations = body["violations"].as_array().cloned().unwrap_or_default();
    assert!(
        violations.iter().any(|v| {
            let s = v.as_str().unwrap_or("");
            s.contains("expires_at") || s.contains("max TTL")
        }),
        "{body}"
    );
}

#[test]
fn policy_id_and_allowed_writes_bind_receipts() {
    let source = "x = close(\"T-1\")\n";
    let digest = live_plan_hash(source);
    let mut receipt = signed_receipt(&digest);
    // Wrong policy_id
    receipt.policy_id = Some("other".into());
    receipt.sign(HMAC_SECRET.as_bytes()).unwrap();

    let config = ServerConfig::default()
        .with_policy(parse_policy(
            r#"{ "policy_id": "payments-v1", "require_approval_for_effects": ["irreversible"] }"#,
        ).unwrap())
        .with_approval_secret(HMAC_SECRET.as_bytes().to_vec());

    let denied = handle_with(
        &json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "approval_receipt": receipt_json(&receipt),
                "tools": [{"name":"close","effect":"irreversible","arity":1,"behavior":"const","result":{"t":"str","v":"ok"}}]
            }}
        }),
        &config,
    )
    .unwrap();
    assert_eq!(denied["result"]["isError"], true);
    let text = text_of(&denied["result"]);
    assert!(text.contains("policy_id"), "{text}");
    assert!(!text.contains(receipt.signature.as_deref().unwrap()), "{text}");

    // allowed_writes missing the write tool
    let mut receipt = signed_receipt(&digest);
    receipt.allowed_writes = vec!["send_email".into()];
    receipt.sign(HMAC_SECRET.as_bytes()).unwrap();
    let config = ServerConfig::default()
        .with_policy(
            parse_policy(r#"{ "require_approval_for_effects": ["irreversible"] }"#).unwrap(),
        )
        .with_approval_secret(HMAC_SECRET.as_bytes().to_vec());
    let denied = handle_with(
        &json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"weave_run","arguments":{
                "source": source,
                "approval_receipt": receipt_json(&receipt),
                "tools": [{"name":"close","effect":"irreversible","arity":1,"behavior":"const","result":{"t":"str","v":"ok"}}]
            }}
        }),
        &config,
    )
    .unwrap();
    assert_eq!(denied["result"]["isError"], true);
    assert!(text_of(&denied["result"]).contains("allowed_writes"));
}
