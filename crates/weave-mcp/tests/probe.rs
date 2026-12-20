//! Built-in `weave-mcp --probe` against a live `--http` server.

use std::io::Write;
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::time::Duration;

use weave_mcp::http::{HttpOptions, DEFAULT_MAX_BODY_BYTES, DEFAULT_SHUTDOWN_GRACE_SECS};
use weave_mcp::ServerConfig;

const BEARER: &str = "probe-integration-bearer-token-v1";
const TOKEN_ENV: &str = "WEAVE_MCP_PROBE_TEST_TOKEN";

fn http_opts(token: Option<&str>) -> HttpOptions {
    HttpOptions {
        bind: "127.0.0.1:0".parse().unwrap(),
        bearer_token: token.map(str::to_string),
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        allow_unauthenticated_non_loopback: false,
        allowed_origins: Vec::new(),
        request_timeout: weave_mcp::http::REQUEST_DEADLINE,
        header_timeout: weave_mcp::http::DEFAULT_HEADER_TIMEOUT,
        metrics_enabled: false,
        shutdown_grace_secs: DEFAULT_SHUTDOWN_GRACE_SECS,
    rate_limit_rps: None,
    rate_limit_burst: None,
    max_connections_per_ip: None,
    }
}

fn run_bin(args: &[&str], env: &[(&str, Option<&str>)]) -> (i32, String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_weave-mcp"));
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        match v {
            Some(val) => {
                cmd.env(k, val);
            }
            None => {
                cmd.env_remove(k);
            }
        }
    }
    let output = cmd.output().expect("run weave-mcp");
    let code = output.status.code().unwrap_or(1);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    (code, stdout, stderr)
}

#[test]
fn probe_healthz_and_readyz_with_auth() {
    let server = weave_mcp::http::serve(ServerConfig::default(), http_opts(Some(BEARER))).unwrap();
    let base = format!("http://{}", server.addr());
    std::thread::sleep(Duration::from_millis(30));

    weave_mcp::run_probe(&format!("{base}/healthz"), Some(BEARER)).unwrap();
    weave_mcp::run_probe(&format!("{base}/readyz"), Some(BEARER)).unwrap();

    // Binary path with --auth-token-env (token must not appear on argv / logs).
    let healthz = format!("{base}/healthz");
    let (code, stdout, stderr) = run_bin(
        &["--probe", &healthz, "--auth-token-env", TOKEN_ENV],
        &[(TOKEN_ENV, Some(BEARER))],
    );
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    assert!(!stdout.contains(BEARER) && !stderr.contains(BEARER), "token leaked");

    let readyz = format!("{base}/readyz");
    let (code, stdout, stderr) = run_bin(
        &["--probe", &readyz, "--auth-token-env", TOKEN_ENV],
        &[(TOKEN_ENV, Some(BEARER))],
    );
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    assert!(!stdout.contains(BEARER) && !stderr.contains(BEARER), "token leaked");

    server.shutdown_and_join().unwrap();
}

#[test]
fn probe_missing_or_wrong_token_exits_one() {
    let server = weave_mcp::http::serve(ServerConfig::default(), http_opts(Some(BEARER))).unwrap();
    let healthz = format!("http://{}/healthz", server.addr());
    std::thread::sleep(Duration::from_millis(30));

    let (code, stdout, stderr) = run_bin(
        &["--probe", &healthz, "--auth-token-env", "WEAVE_MCP_PROBE_MISSING"],
        &[("WEAVE_MCP_PROBE_MISSING", None)],
    );
    assert_eq!(code, 1, "stdout={stdout} stderr={stderr}");
    assert!(stderr.contains("--auth-token-env"), "{stderr}");
    assert!(!stdout.contains(BEARER) && !stderr.contains(BEARER));

    let (code, stdout, stderr) = run_bin(
        &["--probe", &healthz, "--auth-token-env", TOKEN_ENV],
        &[(TOKEN_ENV, Some("wrong-token-value"))],
    );
    assert_eq!(code, 1, "stdout={stdout} stderr={stderr}");
    assert!(
        stderr.contains("probe HTTP status") || stderr.contains("401"),
        "{stderr}"
    );
    assert!(!stdout.contains("wrong-token-value") && !stderr.contains("wrong-token-value"));
    assert!(!stdout.contains(BEARER) && !stderr.contains(BEARER));

    server.shutdown_and_join().unwrap();
}

#[test]
fn probe_readyz_during_drain_and_404_path() {
    let server = weave_mcp::http::serve(ServerConfig::default(), http_opts(Some(BEARER))).unwrap();
    let addr = server.addr();
    let base = format!("http://{addr}");
    std::thread::sleep(Duration::from_millis(30));

    let missing = format!("{base}/no-such-path");
    let err = weave_mcp::run_probe(&missing, Some(BEARER)).unwrap_err();
    assert!(
        err.contains("404") || err.contains("status"),
        "expected 404 probe failure, got {err}"
    );

    // Hold an in-flight connection so drain stays open while /readyz flips.
    let host = addr.to_string();
    let blocker = std::thread::spawn(move || {
        let mut stream = TcpStream::connect(&host).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        // Incomplete request keeps the connection in-flight.
        let _ = stream.write_all(b"GET /readyz HTTP/1.1\r\nHost: x\r\n");
        std::thread::sleep(Duration::from_millis(400));
    });
    std::thread::sleep(Duration::from_millis(50));
    server.shutdown();
    std::thread::sleep(Duration::from_millis(30));
    let readyz = format!("{base}/readyz");
    let err = weave_mcp::run_probe(&readyz, Some(BEARER)).unwrap_err();
    assert!(
        err.contains("503") || err.contains("status"),
        "expected draining readyz failure, got {err}"
    );
    let _ = blocker.join();
    let _ = server.join();
}

#[test]
fn probe_rejects_invalid_url_and_crlf() {
    let (code, _, stderr) = run_bin(&["--probe", "https://127.0.0.1:1/healthz"], &[]);
    assert_eq!(code, 1);
    assert!(stderr.contains("http://") || stderr.contains("scheme"), "{stderr}");

    let (code, _, stderr) = run_bin(
        &["--probe", "http://127.0.0.1:8080/healthz\r\nX: injected"],
        &[],
    );
    assert_eq!(code, 1);
    assert!(
        stderr.contains("forbidden") || stderr.contains("control") || stderr.contains("probe"),
        "{stderr}"
    );

    let (code, _, stderr) = run_bin(&["--probe", "http://127.0.0.1/healthz"], &[]);
    assert_eq!(code, 1);
    assert!(stderr.contains("port") || stderr.contains("probe"), "{stderr}");

    let (code, _, stderr) = run_bin(
        &[
            "--probe",
            "http://127.0.0.1:1/healthz",
            "--http",
            "127.0.0.1:0",
        ],
        &[],
    );
    assert_eq!(code, 1);
    assert!(stderr.contains("--http") && stderr.contains("--probe"), "{stderr}");
}

#[test]
fn shutdown_grace_secs_bounds_and_requires_http() {
    let cases: &[&[&str]] = &[
        &["--shutdown-grace-secs", "86401"],
        &["--shutdown-grace-secs", "18446744073709551615"],
        &["--shutdown-grace-secs", "5"],
    ];
    for args in cases {
        let (code, _, stderr) = run_bin(args, &[]);
        assert_ne!(code, 0, "expected exit 1 for {args:?}");
        assert!(
            stderr.contains("shutdown-grace-secs"),
            "args={args:?} stderr={stderr}"
        );
    }
    let (code, _, stderr) = run_bin(&["--shutdown-grace-secs", "5"], &[]);
    assert_ne!(code, 0);
    assert!(
        stderr.contains("--shutdown-grace-secs requires --http"),
        "{stderr}"
    );
}

#[test]
fn probe_does_not_write_token_anywhere() {
    let server = weave_mcp::http::serve(ServerConfig::default(), http_opts(Some(BEARER))).unwrap();
    let healthz = format!("http://{}/healthz", server.addr());
    std::thread::sleep(Duration::from_millis(30));
    let secret = "super-secret-probe-token-never-print";
    let (code, stdout, stderr) = run_bin(
        &["--probe", &healthz, "--auth-token-env", TOKEN_ENV],
        &[(TOKEN_ENV, Some(secret))],
    );
    assert_eq!(code, 1);
    assert!(!stdout.contains(secret), "stdout leaked token: {stdout}");
    assert!(!stderr.contains(secret), "stderr leaked token: {stderr}");
    server.shutdown_and_join().unwrap();
}

#[test]
fn probe_rejects_crlf_in_bearer_token_env() {
    let server = weave_mcp::http::serve(ServerConfig::default(), http_opts(Some(BEARER))).unwrap();
    let healthz = format!("http://{}/healthz", server.addr());
    std::thread::sleep(Duration::from_millis(30));
    let evil = "good-token\r\nX-Injected: evil";
    let (code, stdout, stderr) = run_bin(
        &["--probe", &healthz, "--auth-token-env", TOKEN_ENV],
        &[(TOKEN_ENV, Some(evil))],
    );
    assert_eq!(code, 1, "stdout={stdout} stderr={stderr}");
    assert!(
        stderr.contains("control") || stderr.contains("forbidden") || stderr.contains("token"),
        "{stderr}"
    );
    assert!(!stdout.contains("good-token") && !stderr.contains("good-token"));
    assert!(!stdout.contains("Injected") && !stderr.contains("Injected"));
    assert!(!stdout.contains(evil) && !stderr.contains(evil));
    server.shutdown_and_join().unwrap();
}

#[test]
fn probe_rejects_space_in_url_path() {
    let (code, _, stderr) = run_bin(
        &["--probe", "http://127.0.0.1:8080/healthz HTTP/1.1"],
        &[],
    );
    assert_eq!(code, 1);
    assert!(
        stderr.contains("forbidden") || stderr.contains("probe"),
        "{stderr}"
    );
}

#[test]
fn probe_slow_drip_honors_overall_deadline() {
    use std::io::Read;
    use std::net::TcpListener;
    use std::time::Instant;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 1024];
        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
        let _ = stream.read(&mut buf);
        for &b in b"HTTP/1.1 200 OK\r\n" {
            if stream.write_all(&[b]).is_err() {
                return;
            }
            let _ = stream.flush();
            std::thread::sleep(Duration::from_secs(2));
        }
    });

    let url = format!("http://{addr}/healthz");
    let started = Instant::now();
    let (code, stdout, stderr) = run_bin(&["--probe", &url], &[]);
    let elapsed = started.elapsed();
    assert_eq!(code, 1, "stdout={stdout} stderr={stderr}");
    assert!(
        stderr.contains("timed out") || stderr.contains("timeout") || stderr.contains("probe"),
        "{stderr}"
    );
    assert!(
        elapsed < Duration::from_secs(8),
        "slow-drip stalled too long: {elapsed:?}"
    );
    let _ = handle.join();
}
