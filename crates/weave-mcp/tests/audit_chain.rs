//! End-to-end tests for `weave-mcp --audit-chain` + `weave audit --verify-chain`.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Serialize HTTP-bound tests in this file so a draining library server cannot
/// race a freshly spawned `weave-mcp --http` child under high CI parallelism.
static HTTP_TEST_LOCK: Mutex<()> = Mutex::new(());

use serde_json::{json, Value as Json};
use weave::{parse_policy, plan_hash, ApprovalReceipt, Effect, Engine, ToolSpec, Value};
use weave_mcp::http::{HttpOptions, DEFAULT_MAX_BODY_BYTES};
use weave_mcp::{AuditLog, ServerConfig};

const HMAC_SECRET: &str = "PLANTED-HMAC-SECRET-chain-do-not-leak-9f3a";
const BEARER_TOKEN: &str = "PLANTED-BEARER-TOKEN-chain-do-not-leak-7c1b";
const PLANTED: &str = "PLANTED-AUDIT-CHAIN-SECRET-9999";

fn tmp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "weave-mcp-chain-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn close_tools() -> Json {
    json!([{"name":"close","effect":"irreversible","arity":1,"behavior":"const","result":{"t":"str","v":"ok"}}])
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

/// Resolve the workspace `weave` CLI next to `weave-mcp` (same target dir).
/// Avoids a Cargo.toml edge dependency while still exercising the real binary
/// under `cargo test --workspace`.
fn weave_bin() -> PathBuf {
    let mcp = PathBuf::from(env!("CARGO_BIN_EXE_weave-mcp"));
    mcp.with_file_name("weave")
}

fn weave_audit(args: &[&str]) -> (i32, String, String) {
    let bin = weave_bin();
    assert!(
        bin.is_file(),
        "expected weave CLI at {} (run cargo test --workspace)",
        bin.display()
    );
    let mut cmd = Command::new(&bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = cmd.output().unwrap();
    (
        output.status.code().unwrap_or(1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// Library-side chain verify (same primitives as `weave audit --verify-chain`).
fn verify_chain_file(path: &std::path::Path) -> Result<String, String> {
    use std::io::BufRead;
    use weave::{next_audit_seq, verify_audit_chain_value, AUDIT_CHAIN_GENESIS_HASH};
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut expected_seq = 1u64;
    let mut expected_prev = AUDIT_CHAIN_GENESIS_HASH.to_string();
    let mut line_no = 0u64;
    for line in BufReader::new(file).lines() {
        line_no += 1;
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let value: Json = serde_json::from_str(&line).map_err(|_| {
            format!("malformed JSON at line {line_no}")
        })?;
        let hash = verify_audit_chain_value(line_no, &value, expected_seq, &expected_prev)
            .map_err(|e| e.to_string())?;
        expected_prev = hash;
        expected_seq = next_audit_seq(expected_seq, line_no).map_err(|e| e.to_string())?;
    }
    Ok(expected_prev)
}

fn mcp_bin(args: &[&str], envs: &[(&str, &str)]) -> (i32, String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_weave-mcp"));
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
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

#[test]
fn audit_chain_requires_audit_log_flag() {
    let (code, _, stderr) = mcp_bin(&["--audit-chain"], &[]);
    assert_ne!(code, 0);
    assert!(stderr.contains("--audit-chain requires --audit-log"), "{stderr}");
}

#[test]
fn audit_chain_two_loggers_concurrent_strict_seq() {
    // Two independent AuditLog handles (= two processes) on one chained file.
    let dir = tmp_dir("two-loggers");
    let audit_path = dir.join("audit.jsonl");
    let a = Arc::new(AuditLog::open_with_chain(&audit_path, true).unwrap());
    let b = Arc::new(AuditLog::open_with_chain(&audit_path, true).unwrap());
    let mut handles = Vec::new();
    for log in [a, b] {
        for i in 0..10 {
            let log = Arc::clone(&log);
            handles.push(std::thread::spawn(move || {
                log.write(&weave_mcp::AuditEvent {
                    transport: weave_mcp::Transport::Http,
                    session_id: Some(format!("c-{i}")),
                    event: "weave_run",
                    tool: None,
                    plan_hash: None,
                    decision: weave_mcp::AuditDecision::Allowed,
                    approved_by: None,
                    violations: Vec::new(),
                    duration_ms: 1,
                    reload_outcome: None,
                    previous_policy_digest: None,
                    policy_digest: None,
                })
            }));
        }
    }
    for h in handles {
        h.join().unwrap().expect("write");
    }
    let head = verify_chain_file(&audit_path).expect("multi-handle chain");
    assert!(head.starts_with("sha256:"));
    let text = fs::read_to_string(&audit_path).unwrap();
    let seqs: Vec<u64> = text
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| {
            let v: Json = serde_json::from_str(l).unwrap();
            v["seq"].as_u64().unwrap()
        })
        .collect();
    assert_eq!(seqs.len(), 20);
    assert_eq!(seqs, (1..=20).collect::<Vec<_>>());
    if weave_bin().is_file() {
        let (code, stdout, stderr) = weave_audit(&[
            "audit",
            audit_path.to_str().unwrap(),
            "--verify-chain",
            "--format",
            "json",
        ]);
        assert_eq!(code, 0, "{stderr}\n{stdout}");
        let parsed: Json = serde_json::from_str(&stdout).unwrap();
        assert_eq!(parsed["chain_verified"], true);
        assert_eq!(parsed["chain_entries"], 20);
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn audit_chain_stdio_restart_boundary_verifies() {
    let dir = tmp_dir("restart");
    let audit_path = dir.join("audit.jsonl");
    let policy_path = dir.join("policy.json");
    fs::write(
        &policy_path,
        r#"{ "require_approval_for_effects": ["irreversible"] }"#,
    )
    .unwrap();

    let source = "x = close(\"T-1\")\n";
    let digest = live_plan_hash(source);
    let receipt = signed_receipt(&digest);

    let run_batch = |extra: &[&str]| {
        let mut args = vec![
            "--policy",
            policy_path.to_str().unwrap(),
            "--approval-secret-env",
            "WEAVE_APPROVAL_SECRET",
            "--audit-log",
            audit_path.to_str().unwrap(),
            "--audit-chain",
        ];
        args.extend_from_slice(extra);
        let mut child = Command::new(env!("CARGO_BIN_EXE_weave-mcp"))
            .args(&args)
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
        for request in &requests {
            writeln!(stdin, "{request}").unwrap();
            stdin.flush().unwrap();
            let mut line = String::new();
            stdout.read_line(&mut line).unwrap();
        }
        drop(stdin);
        let status = child.wait().unwrap();
        assert!(status.success(), "weave-mcp failed");
    };

    run_batch(&[]);
    // Restart on the same audit log and append more chained events.
    run_batch(&[]);

    let audit = fs::read_to_string(&audit_path).unwrap();
    let lines: Vec<Json> = audit
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(lines.len() >= 6, "{audit}");
    for (i, line) in lines.iter().enumerate() {
        assert_eq!(line["seq"], i as u64 + 1, "{line}");
        assert!(line.get("prev_hash").is_some(), "{line}");
        assert!(line.get("entry_hash").is_some(), "{line}");
    }
    // Continuity across restart: seq is strictly 1..N with no reset.
    assert_eq!(lines.last().unwrap()["seq"], lines.len() as u64);

    let head = verify_chain_file(&audit_path).expect("library verify");
    assert!(head.starts_with("sha256:"));

    // Also exercise the real CLI when present (workspace builds).
    if weave_bin().is_file() {
        let (code, stdout, stderr) = weave_audit(&[
            "audit",
            audit_path.to_str().unwrap(),
            "--verify-chain",
            "--format",
            "json",
        ]);
        assert_eq!(code, 0, "{stderr}\n{stdout}");
        let parsed: Json = serde_json::from_str(&stdout).unwrap();
        assert_eq!(parsed["chain_verified"], true);
        assert_eq!(parsed["chain_entries"], lines.len());
        assert_eq!(parsed["chain_head"], head);

        let (code, stdout, stderr) = weave_audit(&[
            "audit",
            audit_path.to_str().unwrap(),
            "--verify-chain",
            "--filter-decision",
            "denied",
            "--format",
            "json",
        ]);
        assert_eq!(code, 0, "{stderr}");
        let parsed: Json = serde_json::from_str(&stdout).unwrap();
        assert_eq!(parsed["chain_verified"], true);
        assert_eq!(parsed["total_events"], lines.len());
        assert!(parsed["filtered_events"].as_u64().unwrap() >= 1);
    }

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn audit_chain_startup_fails_closed_on_tampered_log() {
    let dir = tmp_dir("startup-tamper");
    let audit_path = dir.join("audit.jsonl");
    {
        let log = AuditLog::open_with_chain(&audit_path, true).unwrap();
        log.write(&weave_mcp::AuditEvent {
            transport: weave_mcp::Transport::Stdio,
            session_id: None,
            event: "weave_run",
            tool: None,
            plan_hash: None,
            decision: weave_mcp::AuditDecision::Denied,
            approved_by: Some(PLANTED.into()),
            violations: vec!["forbid_writes".into()],
            duration_ms: 1,
            reload_outcome: None,
            previous_policy_digest: None,
            policy_digest: None,
        })
        .unwrap();
    }
    let mut text = fs::read_to_string(&audit_path).unwrap();
    text = text.replace("\"denied\"", "\"allowed\"");
    fs::write(&audit_path, &text).unwrap();

    let (code, _, stderr) = mcp_bin(
        &[
            "--audit-log",
            audit_path.to_str().unwrap(),
            "--audit-chain",
        ],
        &[],
    );
    assert_ne!(code, 0);
    assert!(
        stderr.contains("entry_hash")
            || stderr.contains("mismatch")
            || stderr.contains("line 1"),
        "{stderr}"
    );
    assert!(!stderr.contains(PLANTED), "must not echo planted: {stderr}");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn audit_chain_http_concurrent_sequential_seq() {
    let _guard = HTTP_TEST_LOCK.lock().unwrap();
    let dir = tmp_dir("http-conc");
    let audit_path = dir.join("audit.jsonl");
    let config = ServerConfig::default()
        .with_policy(parse_policy(r#"{ "require_approval_for_effects": ["irreversible"] }"#).unwrap())
        .with_approval_secret(HMAC_SECRET.as_bytes().to_vec())
        .with_audit_log(Arc::new(
            AuditLog::open_with_chain(&audit_path, true).unwrap(),
        ));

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
    let digest = live_plan_hash(source);
    let receipt = signed_receipt(&digest);

    let post = |body: Json| {
        let raw = body.to_string();
        let mut stream = TcpStream::connect(&host).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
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

    let handles: Vec<_> = (0..8)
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
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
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
    }

    std::thread::sleep(Duration::from_millis(50));
    drop(server);

    let audit = fs::read_to_string(&audit_path).unwrap();
    let lines: Vec<Json> = audit
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(lines.len() >= 8, "{audit}");
    let mut seqs: Vec<u64> = lines
        .iter()
        .map(|l| l["seq"].as_u64().expect("seq"))
        .collect();
    seqs.sort_unstable();
    assert_eq!(seqs, (1..=lines.len() as u64).collect::<Vec<_>>());

    verify_chain_file(&audit_path).expect("concurrent log must verify");
    if weave_bin().is_file() {
        let (code, stdout, stderr) = weave_audit(&[
            "audit",
            audit_path.to_str().unwrap(),
            "--verify-chain",
        ]);
        assert_eq!(code, 0, "{stderr}\n{stdout}");
        assert!(stdout.contains("chain: verified"), "{stdout}");
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn audit_chain_cli_tamper_matrix_zero_echo() {
    let dir = tmp_dir("cli-tamper");
    let audit_path = dir.join("audit.jsonl");
    {
        let log = AuditLog::open_with_chain(&audit_path, true).unwrap();
        for decision in [
            weave_mcp::AuditDecision::Allowed,
            weave_mcp::AuditDecision::Denied,
            weave_mcp::AuditDecision::Error,
        ] {
            log.write(&weave_mcp::AuditEvent {
                transport: weave_mcp::Transport::Http,
                session_id: Some("s1".into()),
                event: "weave_run",
                tool: None,
                plan_hash: Some("ph".into()),
                decision,
                approved_by: Some(PLANTED.into()),
                violations: if decision == weave_mcp::AuditDecision::Denied {
                    vec!["forbid_writes".into()]
                } else {
                    Vec::new()
                },
                duration_ms: 3,
                reload_outcome: None,
                previous_policy_digest: None,
                policy_digest: None,
            })
            .unwrap();
        }
    }

    let original = fs::read_to_string(&audit_path).unwrap();
    verify_chain_file(&audit_path).expect("clean log");

    // Tamper approved_by on line 1.
    let mut lines: Vec<&str> = original.lines().collect();
    let tampered = lines[0].replace(PLANTED, "eve");
    let mut rebuilt = String::new();
    rebuilt.push_str(&tampered);
    rebuilt.push('\n');
    for line in &lines[1..] {
        rebuilt.push_str(line);
        rebuilt.push('\n');
    }
    fs::write(&audit_path, &rebuilt).unwrap();
    let err = verify_chain_file(&audit_path).unwrap_err();
    assert!(err.contains("line 1"), "{err}");
    assert!(!err.contains(PLANTED), "{err}");
    assert!(!err.contains("eve"), "{err}");

    // Delete line 1.
    fs::write(&audit_path, &original).unwrap();
    lines = original.lines().collect();
    let without_first = lines[1..].join("\n") + "\n";
    fs::write(&audit_path, without_first).unwrap();
    let err = verify_chain_file(&audit_path).unwrap_err();
    assert!(err.contains("line 1"), "{err}");

    // Swap two lines.
    fs::write(&audit_path, &original).unwrap();
    lines = original.lines().collect();
    let swapped = format!("{}\n{}\n{}\n", lines[1], lines[0], lines[2]);
    fs::write(&audit_path, swapped).unwrap();
    let err = verify_chain_file(&audit_path).unwrap_err();
    assert!(err.contains("line 1"), "{err}");

    // Append unchained line.
    fs::write(&audit_path, &original).unwrap();
    let mut appended = original.clone();
    appended.push_str(&format!(
        "{{\"ts\":\"2024-01-15T12:00:00Z\",\"transport\":\"stdio\",\"event\":\"weave_run\",\"decision\":\"allowed\",\"duration_ms\":1,\"approved_by\":\"{PLANTED}\"}}\n"
    ));
    fs::write(&audit_path, appended).unwrap();
    let err = verify_chain_file(&audit_path).unwrap_err();
    assert!(err.contains("line 4"), "{err}");
    assert!(!err.contains(PLANTED), "{err}");

    // CLI path when available.
    if weave_bin().is_file() {
        fs::write(&audit_path, &original).unwrap();
        let mut bad = original.clone();
        bad = bad.replacen(&format!("\"{PLANTED}\""), "\"eve\"", 1);
        fs::write(&audit_path, bad).unwrap();
        let (code, stdout, stderr) = weave_audit(&[
            "audit",
            audit_path.to_str().unwrap(),
            "--verify-chain",
        ]);
        assert_eq!(code, 1);
        let blob = format!("{stdout}{stderr}");
        assert!(blob.contains("line 1"), "{blob}");
        assert!(!blob.contains(PLANTED), "{blob}");
    }

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn audit_chain_binary_help_mentions_flag() {
    let (code, stdout, stderr) = mcp_bin(&["--help"], &[]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("--audit-chain"), "{stdout}");
}

/// Ensure a live `--http --audit-chain` binary restart works (not only library open).
#[cfg(unix)]
#[test]
fn audit_chain_http_binary_restart_verifies() {
    let _guard = HTTP_TEST_LOCK.lock().unwrap();
    let dir = tmp_dir("http-restart");
    let audit_path = dir.join("audit.jsonl");
    let policy_path = dir.join("policy.json");
    let tools_path = dir.join("tools.json");
    fs::write(
        &policy_path,
        r#"{ "require_approval_for_effects": ["irreversible"] }"#,
    )
    .unwrap();
    fs::write(
        &tools_path,
        r#"{"tools":[{"name":"close","effect":"irreversible","arity":1,"behavior":"const","result":{"t":"str","v":"ok"}}]}"#,
    )
    .unwrap();

    let source = "x = close(\"T-1\")\n";
    let digest = live_plan_hash(source);
    let receipt = signed_receipt(&digest);

    let spawn = || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_weave-mcp"))
            .args([
                "--config",
                tools_path.to_str().unwrap(),
                "--policy",
                policy_path.to_str().unwrap(),
                "--approval-secret-env",
                "WEAVE_APPROVAL_SECRET",
                "--audit-log",
                audit_path.to_str().unwrap(),
                "--audit-chain",
                "--http",
                "127.0.0.1:0",
                "--bearer-token",
                BEARER_TOKEN,
                "--shutdown-grace-secs",
                "2",
            ])
            .env("WEAVE_APPROVAL_SECRET", HMAC_SECRET)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stderr = child.stderr.take().expect("stderr");
        let addr = {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut buf = Vec::new();
            let mut chunk = [0u8; 256];
            loop {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    panic!(
                        "timed out waiting for bind: {}",
                        String::from_utf8_lossy(&buf)
                    );
                }
                match stderr.read(&mut chunk) {
                    Ok(0) => panic!("exited early: {}", String::from_utf8_lossy(&buf)),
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
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
        };
        // Wait until readiness succeeds so we never race the accept loop /
        // signal-handler install window (avoids spurious 503 draining).
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if Instant::now() >= deadline {
                let _ = child.kill();
                panic!("timed out waiting for /readyz on {addr}");
            }
            if let Ok(mut stream) =
                TcpStream::connect_timeout(&addr.parse().unwrap(), Duration::from_millis(50))
            {
                let req = format!(
                    "GET /readyz HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {BEARER_TOKEN}\r\nConnection: close\r\n\r\n"
                );
                if stream.write_all(req.as_bytes()).is_ok() {
                    let mut out = Vec::new();
                    let _ = stream.read_to_end(&mut out);
                    let text = String::from_utf8_lossy(&out);
                    if text.contains("HTTP/1.1 200") {
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // Keep stderr drain thread so a full pipe cannot stall the child.
        std::thread::spawn(move || {
            let mut sink = Vec::new();
            let _ = stderr.read_to_end(&mut sink);
        });
        (child, addr)
    };

    let post = |host: &str, body: Json| {
        let raw = body.to_string();
        let mut stream = TcpStream::connect(host).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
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

    for _ in 0..2 {
        let (mut child, host) = spawn();
        let init = post(
            &host,
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        );
        assert!(init.contains("200"), "{init}");
        let denied = post(
            &host,
            json!({
                "jsonrpc":"2.0","id":2,"method":"tools/call",
                "params":{"name":"weave_run","arguments":{"source": source, "tools": close_tools()}}
            }),
        );
        assert!(denied.contains("200"), "{denied}");
        let allowed = post(
            &host,
            json!({
                "jsonrpc":"2.0","id":3,"method":"tools/call",
                "params":{"name":"weave_run","arguments":{
                    "source": source,
                    "approval_receipt": receipt_json(&receipt),
                    "tools": close_tools()
                }}
            }),
        );
        assert!(allowed.contains("200"), "{allowed}");
        // SIGKILL — skip drain path entirely so the next spawn never races a
        // half-shutdown peer on a reused port.
        let _ = child.kill();
        let _ = child.wait();
        std::thread::sleep(Duration::from_millis(50));
    }

    let head = verify_chain_file(&audit_path).expect("restart chain");
    assert!(head.starts_with("sha256:"));
    if weave_bin().is_file() {
        let (code, stdout, stderr) = weave_audit(&[
            "audit",
            audit_path.to_str().unwrap(),
            "--verify-chain",
            "--format",
            "json",
        ]);
        assert_eq!(code, 0, "{stderr}\n{stdout}");
        let parsed: Json = serde_json::from_str(&stdout).unwrap();
        assert_eq!(parsed["chain_verified"], true);
        assert!(parsed["chain_entries"].as_u64().unwrap() >= 4);
    }
    let _ = fs::remove_dir_all(dir);
}

/// Regression: >12k checkpoint pins exceed the former 1 MiB whole-file cap.
/// `weave-mcp` must restart cleanly and Rust / Python / TypeScript must all
/// verify the log + head + checkpoint.
#[test]
fn large_checkpoint_restart_and_cross_language_verify() {
    use weave_mcp::{AuditDecision, AuditEvent, Transport};

    let dir = tmp_dir("large-ckpt");
    let audit_path = dir.join("audit.jsonl");
    let head_path = dir.join("head.anchor.json");
    let checkpoint_path = dir.join("ckpt.anchor.jsonl");
    const N: u64 = 12_500;

    {
        let log = AuditLog::open_with_anchors(
            &audit_path,
            true,
            Some(&head_path),
            Some(&checkpoint_path),
            1,
        )
        .expect("open with anchors");
        for i in 0..N {
            log.write(&AuditEvent {
                transport: Transport::Http,
                session_id: Some(format!("s-{i}")),
                event: "weave_run",
                tool: None,
                plan_hash: None,
                decision: AuditDecision::Allowed,
                approved_by: None,
                violations: Vec::new(),
                duration_ms: 1,
                reload_outcome: None,
                previous_policy_digest: None,
                policy_digest: None,
            })
            .unwrap();
        }
    }

    let ckpt_len = fs::metadata(&checkpoint_path).unwrap().len();
    assert!(
        ckpt_len > 1024 * 1024,
        "checkpoint should exceed former 1 MiB cap, got {ckpt_len}"
    );

    AuditLog::open_with_anchors(
        &audit_path,
        true,
        Some(&head_path),
        Some(&checkpoint_path),
        1,
    )
    .expect("restart with large checkpoint");

    assert!(weave_bin().is_file(), "weave CLI missing");
    let (code, stdout, stderr) = weave_audit(&[
        "audit",
        audit_path.to_str().unwrap(),
        "--verify-chain",
        "--head-anchor",
        head_path.to_str().unwrap(),
        "--checkpoint",
        checkpoint_path.to_str().unwrap(),
        "--format",
        "json",
    ]);
    assert_eq!(code, 0, "weave audit failed: {stderr}\n{stdout}");
    let parsed: Json = serde_json::from_str(&stdout).unwrap();
    assert_eq!(parsed["chain_verified"], true);
    assert_eq!(parsed["anchor_verified"], true);
    assert_eq!(parsed["expected_head_verified"], true);
    assert_eq!(parsed["chain_last_seq"], N);

    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let python = std::env::var("PYTHON").unwrap_or_else(|_| "python3".into());
    // Load governance without weave/__init__.py so rust CI does not need a
    // built `weave._native` extension.
    let py_code = format!(
        r#"
from pathlib import Path
import importlib.util
import sys
import types

py_root = Path(r"{py_root}")
sys.path.insert(0, str(py_root))
pkg = types.ModuleType("weave")
pkg.__path__ = [str(py_root / "weave")]
sys.modules["weave"] = pkg

def _load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod

_load("weave.errors", py_root / "weave" / "errors.py")
mod = _load("weave.governance", py_root / "weave" / "governance.py")
r = mod.verify_audit_log(
    Path(r"{audit}"),
    head_anchor_path=Path(r"{head}"),
    checkpoint_path=Path(r"{ckpt}"),
)
assert r.valid, r.failure_reason
assert r.chain_last_seq == {n}
assert r.anchor_verified is True
assert r.expected_head_verified is True
"#,
        py_root = repo.join("python").display(),
        audit = audit_path.display(),
        head = head_path.display(),
        ckpt = checkpoint_path.display(),
        n = N,
    );
    let py = Command::new(&python)
        .args(["-c", &py_code])
        .output()
        .expect("python verify");
    assert!(
        py.status.success(),
        "python verify failed: {}\n{}",
        String::from_utf8_lossy(&py.stdout),
        String::from_utf8_lossy(&py.stderr)
    );

    let ts_dist = repo.join("sdk/typescript/dist/index.js");
    let require_ts = std::env::var_os("WEAVE_REQUIRE_TS_VERIFY").is_some();
    if !ts_dist.is_file() {
        assert!(
            !require_ts,
            "WEAVE_REQUIRE_TS_VERIFY is set but {} is missing; build sdk/typescript first",
            ts_dist.display()
        );
    } else {
        let script = format!(
            r#"
import {{ pathToFileURL }} from "node:url";
const sdk = await import(pathToFileURL({dist:?}).href);
const r = sdk.verifyAuditLog({audit:?}, {{
  headAnchorPath: {head:?},
  checkpointPath: {ckpt:?},
}});
if (!r.valid) {{
  console.error(r.failureReason);
  process.exit(1);
}}
if (r.chainLastSeq !== {n}) process.exit(2);
if (r.anchorVerified !== true || r.expectedHeadVerified !== true) process.exit(3);
"#,
            dist = ts_dist.display().to_string(),
            audit = audit_path.display().to_string(),
            head = head_path.display().to_string(),
            ckpt = checkpoint_path.display().to_string(),
            n = N,
        );
        let ts = Command::new("node")
            .args(["--input-type=module", "-e", &script])
            .output()
            .expect("node verify");
        assert!(
            ts.status.success(),
            "typescript verify failed: {}\n{}",
            String::from_utf8_lossy(&ts.stdout),
            String::from_utf8_lossy(&ts.stderr)
        );
    }

    let _ = fs::remove_dir_all(dir);
}
