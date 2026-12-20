//! Live `SIGHUP` policy hot-reload for `weave-mcp --http --policy`.

#![cfg(unix)]

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value as Json};

fn tmp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "weave-policy-reload-{label}-{}-{}",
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

fn try_raw_request(host: &str, request: &str, body: &[u8]) -> Result<HttpResponse, String> {
    let mut stream = TcpStream::connect(host).map_err(|err| format!("connect {host}: {err}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    stream
        .write_all(request.as_bytes())
        .map_err(|e| e.to_string())?;
    if !body.is_empty() {
        stream.write_all(body).map_err(|e| e.to_string())?;
    }
    stream.flush().map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| format!("HTTP headers missing in {}", String::from_utf8_lossy(&raw)))?
        + 4;
    let head = std::str::from_utf8(&raw[..split - 4]).map_err(|e| e.to_string())?;
    let status: u16 = head
        .lines()
        .next()
        .ok_or("empty status line")?
        .split_whitespace()
        .nth(1)
        .ok_or("missing status code")?
        .parse()
        .map_err(|e| format!("bad status: {e}"))?;
    Ok(HttpResponse {
        status,
        body: raw[split..].to_vec(),
    })
}

fn raw_request(host: &str, request: &str, body: &[u8]) -> HttpResponse {
    try_raw_request(host, request, body).unwrap_or_else(|err| panic!("{err}"))
}

fn get(base: &str, path: &str) -> HttpResponse {
    let host = base.strip_prefix("http://").unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    raw_request(host, &req, &[])
}

fn try_get(base: &str, path: &str) -> Result<HttpResponse, String> {
    let host = base.strip_prefix("http://").unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    try_raw_request(host, &req, &[])
}

fn post_mcp(base: &str, message: &Json) -> HttpResponse {
    let host = base.strip_prefix("http://").unwrap();
    let body = message.to_string();
    let req = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    raw_request(host, &req, body.as_bytes())
}

fn metric_value(text: &str, name: &str, label_key: &str, label_val: &str) -> u64 {
    let needle = format!("{name}{{{label_key}=\"{label_val}\"}} ");
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(&needle) {
            return rest.trim().parse().unwrap();
        }
    }
    0
}

fn atomic_write(path: &Path, body: &str) {
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, body).unwrap();
    fs::rename(&tmp, path).unwrap();
}

unsafe fn libc_kill(pid: i32, sig: i32) {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    unsafe {
        let _ = kill(pid, sig);
    }
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn wait_ready(base: &str, child: &mut Child) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            let mut err = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = stderr.read_to_string(&mut err);
            }
            panic!("weave-mcp exited early: {status:?}\nstderr:\n{err}");
        }
        if let Ok(resp) = try_get(base, "/healthz") {
            if resp.status == 200 {
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut err = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut err);
    }
    panic!("server did not become ready at {base}\nstderr:\n{err}");
}

/// Library-side chain verify (same primitives as `weave audit --verify-chain`).
fn verify_chain_file(path: &Path) -> Result<u64, String> {
    use std::io::BufRead;
    use weave::{next_audit_seq, verify_audit_chain_value, AUDIT_CHAIN_GENESIS_HASH};
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut expected_seq = 1u64;
    let mut expected_prev = AUDIT_CHAIN_GENESIS_HASH.to_string();
    let mut line_no = 0u64;
    let mut entries = 0u64;
    for line in std::io::BufReader::new(file).lines() {
        line_no += 1;
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            return Err(format!("blank line in chained audit log at {line_no}"));
        }
        let value: Json = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        let hash = verify_audit_chain_value(line_no, &value, expected_seq, &expected_prev)
            .map_err(|e| e.to_string())?;
        expected_prev = hash;
        expected_seq = next_audit_seq(expected_seq, line_no).map_err(|e| e.to_string())?;
        entries += 1;
    }
    Ok(entries)
}

fn gate_tools() -> Json {
    json!([
        {
            "name": "foo",
            "effect": "read",
            "arity": 0,
            "behavior": "const",
            "result": {"t": "str", "v": "ok"}
        },
        {
            "name": "bar",
            "effect": "read",
            "arity": 0,
            "behavior": "const",
            "result": {"t": "str", "v": "ok"}
        }
    ])
}

fn gate(base: &str, script: &str) -> Json {
    let resp = post_mcp(
        base,
        &json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"weave_gate","arguments":{
                "script": script,
                "tools": gate_tools()
            }}
        }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    let body = resp.json();
    body["result"]["structuredContent"].clone()
}

#[test]
fn sighup_reloads_policy_fail_closed_with_metrics_and_audit_chain() {
    let dir = tmp_dir("live");
    let policy_path = dir.join("policy.json");
    let audit_path = dir.join("audit.jsonl");

    // Policy A: allow foo, deny bar.
    atomic_write(
        &policy_path,
        r#"{ "allow_tools": ["foo"], "deny_tools": ["bar"] }"#,
    );

    let port = free_port();
    let bind = format!("127.0.0.1:{port}");
    let mut child = Command::new(env!("CARGO_BIN_EXE_weave-mcp"))
        .args([
            "--http",
            &bind,
            "--policy",
            policy_path.to_str().unwrap(),
            "--metrics",
            "--audit-log",
            audit_path.to_str().unwrap(),
            "--audit-chain",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let base = format!("http://{bind}");
    wait_ready(&base, &mut child);
    assert_eq!(get(&base, "/healthz").status, 200);

    let a_foo = gate(&base, "foo()\n");
    assert_eq!(a_foo["allowed"], true, "{a_foo}");
    let a_bar = gate(&base, "bar()\n");
    assert_eq!(a_bar["allowed"], false, "{a_bar}");

    // Atomically replace with policy B: deny foo, allow bar.
    atomic_write(
        &policy_path,
        r#"{ "allow_tools": ["bar"], "deny_tools": ["foo"] }"#,
    );
    unsafe {
        libc_kill(child.id() as i32, 1); // SIGHUP
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut switched = false;
    while Instant::now() < deadline {
        assert_eq!(get(&base, "/healthz").status, 200);
        let foo = gate(&base, "foo()\n");
        let bar = gate(&base, "bar()\n");
        if foo["allowed"] == false && bar["allowed"] == true {
            switched = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(switched, "policy B not enforced within 2s after SIGHUP");

    let metrics = get(&base, "/metrics");
    assert_eq!(metrics.status, 200, "{}", metrics.text());
    assert_eq!(
        metric_value(
            metrics.text(),
            "weave_mcp_policy_reloads_total",
            "result",
            "ok"
        ),
        1,
        "{}",
        metrics.text()
    );

    // Invalid policy + SIGHUP: fail closed, keep B.
    atomic_write(&policy_path, "{ not-json !!!");
    unsafe {
        libc_kill(child.id() as i32, 1);
    }
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(get(&base, "/healthz").status, 200);
    let foo = gate(&base, "foo()\n");
    let bar = gate(&base, "bar()\n");
    assert_eq!(foo["allowed"], false, "fail-closed must keep policy B: {foo}");
    assert_eq!(bar["allowed"], true, "fail-closed must keep policy B: {bar}");

    let metrics = get(&base, "/metrics");
    assert_eq!(
        metric_value(
            metrics.text(),
            "weave_mcp_policy_reloads_total",
            "result",
            "error"
        ),
        1,
        "{}",
        metrics.text()
    );
    assert_eq!(
        metric_value(
            metrics.text(),
            "weave_mcp_policy_reloads_total",
            "result",
            "ok"
        ),
        1,
        "{}",
        metrics.text()
    );

    unsafe {
        libc_kill(child.id() as i32, 15);
    }
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0), "{status:?}");

    let audit = fs::read_to_string(&audit_path).unwrap();
    let lines: Vec<Json> = audit
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let reloads: Vec<&Json> = lines
        .iter()
        .filter(|l| l["event"] == "policy_reload")
        .collect();
    assert!(
        reloads.iter().any(|e| e["outcome"] == "ok"),
        "{audit}"
    );
    assert!(
        reloads.iter().any(|e| e["outcome"] == "error"),
        "{audit}"
    );

    let entries = verify_chain_file(&audit_path).expect("audit chain must verify");
    assert!(entries >= 2, "expected reload audit lines, got {entries}");

    // Real CLI verifier must accept policy_reload fields (allowlist interop).
    let bin = weave_bin();
    assert!(
        bin.is_file(),
        "expected weave CLI at {} (run cargo test --workspace)",
        bin.display()
    );
    let out = Command::new(&bin)
        .args([
            "audit",
            audit_path.to_str().unwrap(),
            "--verify-chain",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "weave audit --verify-chain failed:\nstderr={}\nstdout={}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let parsed: Json = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(parsed["chain_verified"], true, "{parsed}");
    assert!(
        parsed["total_events"].as_u64().unwrap_or(0) >= 2,
        "{parsed}"
    );

    let _ = fs::remove_dir_all(dir);
}

fn weave_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_weave-mcp")).with_file_name("weave")
}

#[cfg(target_os = "linux")]
fn process_catches_sighup(pid: i32) -> bool {
    let status_path = format!("/proc/{pid}/status");
    let Ok(contents) = fs::read_to_string(&status_path) else {
        return false;
    };
    let Some(line) = contents.lines().find(|l| l.starts_with("SigCgt:")) else {
        return false;
    };
    let Some(hex) = line.split_whitespace().nth(1) else {
        return false;
    };
    u64::from_str_radix(hex, 16).is_ok_and(|mask| (mask & 1) != 0)
}

#[cfg(target_os = "macos")]
fn process_catches_sighup(pid: i32) -> bool {
    let Ok(out) = Command::new("ps")
        .args(["-o", "sigcatch=", "-p", &pid.to_string()])
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let hex = String::from_utf8_lossy(&out.stdout);
    u64::from_str_radix(hex.trim(), 16).is_ok_and(|mask| (mask & 1) != 0)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn process_catches_sighup(_pid: i32) -> bool {
    std::thread::sleep(Duration::from_millis(25));
    true
}

fn wait_sighup_handler_installed(pid: i32, bind: &str, child: &mut Child) {
    // Wait until execve + dynamic linker + main() reach install_hup_signal() so
    // we test weave-mcp's startup SIGHUP handling rather than killing the dynamic
    // linker with the kernel's pre-main SIG_DFL disposition. Also verify that
    // the handler is installed before the HTTP listener binds.
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            panic!("weave-mcp exited before installing SIGHUP handler: {status:?}");
        }
        if process_catches_sighup(pid) {
            return;
        }
        assert!(
            TcpStream::connect(bind).is_err(),
            "HTTP listener became reachable before weave-mcp installed SIGHUP handler"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("timed out waiting for weave-mcp to install SIGHUP handler (SIGHUP bit 0)");
}

#[test]
fn sighup_during_startup_does_not_terminate() {
    // Race SIGHUP against real startup config I/O (verifying a chained audit
    // log before HTTP bind): once main() has installed its SIGHUP handler, the
    // process must survive SIGHUPs arriving before the HTTP listener binds, and
    // once ready must still serve + honor a later policy reload.
    let dir = tmp_dir("startup-hup");
    let policy_path = dir.join("policy.json");
    atomic_write(
        &policy_path,
        r#"{ "allow_tools": ["foo"], "deny_tools": ["bar"] }"#,
    );

    // Seed a chained audit log so config_from_args() performs non-trivial
    // startup I/O between install_hup_signal() and weave_mcp::http::serve().
    let audit_path = dir.join("audit.jsonl");
    {
        let log = weave_mcp::AuditLog::open_with_chain(&audit_path, true).unwrap();
        let ev = weave_mcp::AuditEvent {
            transport: weave_mcp::Transport::Http,
            session_id: Some("seed".into()),
            event: "weave_run",
            tool: None,
            plan_hash: None,
            decision: weave_mcp::AuditDecision::Allowed,
            approved_by: None,
            violations: Vec::new(),
            duration_ms: 0,
            reload_outcome: None,
            previous_policy_digest: None,
            policy_digest: None,
        };
        for _ in 0..2000 {
            log.write(&ev).unwrap();
        }
    }

    let port = free_port();
    let bind = format!("127.0.0.1:{port}");
    let mut child = Command::new(env!("CARGO_BIN_EXE_weave-mcp"))
        .args([
            "--http",
            &bind,
            "--policy",
            policy_path.to_str().unwrap(),
            "--audit-log",
            audit_path.to_str().unwrap(),
            "--audit-chain",
            "--metrics",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let pid = child.id() as i32;
    wait_sighup_handler_installed(pid, &bind, &mut child);

    // Hammer SIGHUP while weave-mcp is still in startup I/O (before the HTTP
    // listener binds) and for a brief period across bind.
    let mut hups_before_bind = 0u32;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            let mut err = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = stderr.read_to_string(&mut err);
            }
            assert_ne!(
                status.signal(),
                Some(1),
                "weave-mcp terminated by SIGHUP during startup: {status:?}\nstderr:\n{err}"
            );
            assert_ne!(
                status.code(),
                Some(129),
                "weave-mcp terminated by SIGHUP during startup: {status:?}\nstderr:\n{err}"
            );
            panic!("weave-mcp exited early during startup SIGHUP storm: {status:?}\nstderr:\n{err}");
        }
        let bound = TcpStream::connect(&bind).is_ok();
        unsafe {
            libc_kill(pid, 1); // SIGHUP
        }
        if !bound {
            hups_before_bind += 1;
        } else {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        hups_before_bind >= 1,
        "expected SIGHUP handler to be installed and receive >=1 SIGHUP before HTTP bind"
    );

    let base = format!("http://{bind}");
    wait_ready(&base, &mut child);
    assert_eq!(get(&base, "/healthz").status, 200);

    let a_foo = gate(&base, "foo()\n");
    assert_eq!(a_foo["allowed"], true, "{a_foo}");
    let a_bar = gate(&base, "bar()\n");
    assert_eq!(a_bar["allowed"], false, "{a_bar}");

    // Policy reload must still work after the startup SIGHUP storm.
    atomic_write(
        &policy_path,
        r#"{ "allow_tools": ["bar"], "deny_tools": ["foo"] }"#,
    );
    unsafe {
        libc_kill(pid, 1);
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut switched = false;
    while Instant::now() < deadline {
        let foo = gate(&base, "foo()\n");
        let bar = gate(&base, "bar()\n");
        if foo["allowed"] == false && bar["allowed"] == true {
            switched = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(switched, "policy reload after startup SIGHUP storm failed");

    unsafe {
        libc_kill(pid, 15);
    }
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0), "{status:?}");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn sighup_without_policy_is_noop() {
    let port = free_port();
    let bind = format!("127.0.0.1:{port}");
    let mut child = Command::new(env!("CARGO_BIN_EXE_weave-mcp"))
        .args(["--http", &bind, "--metrics"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let base = format!("http://{bind}");
    wait_ready(&base, &mut child);

    unsafe {
        libc_kill(child.id() as i32, 1);
    }
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(get(&base, "/healthz").status, 200);
    let resp = post_mcp(
        &base,
        &json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"weave_check","arguments":{"source":"x = 1\n"}}
        }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    assert_eq!(resp.json()["result"]["isError"], false);

    let metrics = get(&base, "/metrics");
    assert_eq!(
        metric_value(
            metrics.text(),
            "weave_mcp_policy_reloads_total",
            "result",
            "ok"
        ),
        0
    );
    assert_eq!(
        metric_value(
            metrics.text(),
            "weave_mcp_policy_reloads_total",
            "result",
            "error"
        ),
        0
    );

    unsafe {
        libc_kill(child.id() as i32, 15);
    }
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0), "{status:?}");
}
