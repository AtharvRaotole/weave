//! MCP server for Weave. Default transport is stdio (newline-delimited
//! JSON-RPC, plus Content-Length framing for older clients). Pass `--http`
//! to serve the MCP Streamable HTTP transport instead. Pass `--probe <URL>`
//! for a one-shot authenticated HTTP GET (Kubernetes exec probes).

use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

fn main() {
    if let Err(err) = serve() {
        // Escape C0/C1/DEL/ANSI so hostile policy/config paths cannot inject
        // terminal control sequences via stderr.
        eprintln!("weave-mcp: {}", weave_mcp::escape_cli_error(&err));
        std::process::exit(1);
    }
}

fn serve() -> Result<(), String> {
    // Install SIGHUP before any slow startup I/O (policy / audit / anchors).
    // Unix default action for SIGHUP is terminate; catching it early means a
    // supervisor reload during startup cannot kill the process, and the
    // generation counter still records the signal for a post-startup reload.
    install_hup_signal()?;
    match config_from_args()? {
        Mode::Probe { url, bearer_token } => {
            weave_mcp::run_probe(&url, bearer_token.as_deref())?;
            Ok(())
        }
        Mode::Stdio(config) => {
            start_policy_reload_from_config(&config, weave_mcp::Transport::Stdio);
            serve_stdio(config)
        }
        Mode::Http { config, opts } => {
            start_policy_reload_from_config(&config, weave_mcp::Transport::Http);
            let server = weave_mcp::http::serve(config, opts)?;
            eprintln!(
                "weave-mcp: streamable HTTP on http://{}/mcp (healthz http://{}/healthz, readyz http://{}/readyz)",
                server.addr(),
                server.addr(),
                server.addr()
            );
            install_shutdown_signals(server.shutdown_flag())?;
            // Accept loop drains on SIGTERM/SIGINT then exits 0.
            server.join()
        }
    }
}

fn serve_stdio(config: weave_mcp::ServerConfig) -> Result<(), String> {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    // Keep reading notifications while scripts run. Declared reads share a gate;
    // scripts/writes take it exclusively. Bounded admission never blocks input.
    let gate = std::sync::RwLock::new(());
    let active = std::sync::Mutex::new(std::collections::HashMap::<String, weave_mcp::RequestControl>::new());
    std::thread::scope(|scope| -> Result<(), String> {
        let mut pending: Vec<std::thread::ScopedJoinHandle<'_, Result<(), String>>> = Vec::new();
        let result = (|| -> Result<(), String> {
            loop {
                while let Some(i) = pending.iter().position(|h| h.is_finished()) {
                    pending.swap_remove(i).join().map_err(|_| "MCP request worker panicked")??;
                }
                let Some((message, framing)) = weave_mcp::framing::read_message(&mut input)? else { break };
                let method = message.get("method").and_then(|v| v.as_str()).unwrap_or("");
                if method == "notifications/cancelled" && message.get("id").is_none() {
                    if let Some(id) = message.pointer("/params/requestId") {
                        let key = weave_mcp::request_id_key(id);
                        if let Some(control) = active.lock().unwrap().get(&key) { control.cancel(); }
                    }
                    continue;
                }
                if method != "tools/call" || message.get("id").is_none() {
                    if let Some(response) = weave_mcp::handle_with(&message, &config) {
                        weave_mcp::framing::write_message(&mut io::stdout().lock(), &response, framing)?;
                    }
                    continue;
                }
                let id = weave_mcp::request_id_key(&message["id"]);
                let control = weave_mcp::RequestControl::default();
                let rejected = {
                    let mut requests = active.lock().unwrap();
                    if requests.contains_key(&id) { Some("duplicate active request id") }
                    else if pending.len() >= 16 { Some("maximum 16 in-flight tool requests; retry explicitly") }
                    else { requests.insert(id.clone(), control.clone()); None }
                };
                if let Some(reason) = rejected {
                    let response = serde_json::json!({"jsonrpc":"2.0", "id":message["id"],
                        "error":{"code":-32000,"message":reason}});
                    weave_mcp::framing::write_message(&mut io::stdout().lock(), &response, framing)?;
                    continue;
                }
                let read = message.pointer("/params/name").and_then(|v| v.as_str()).is_some_and(|name| {
                    config.upstreams.iter().any(|u| u.tools.iter().any(|t| t.name == name && t.effect <= weave::Effect::Read)) ||
                    config.tools.iter().any(|t| t.name == name && t.effect <= weave::Effect::Read)
                });
                let config = &config;
                let gate = &gate;
                let active = &active;
                pending.push(scope.spawn(move || {
                    let respond = || -> Result<(), String> {
                        if let Some(response) = weave_mcp::handle_with_control(&message, config, &control) {
                            weave_mcp::framing::write_message(&mut io::stdout().lock(), &response, framing)?;
                        }
                        Ok(())
                    };
                    let result = if read { let _guard = gate.read().unwrap(); respond() }
                                 else { let _guard = gate.write().unwrap(); respond() };
                    active.lock().unwrap().remove(&id);
                    result
                }));
            }
            Ok(())
        })();
        // EOF and malformed input cancel active/queued work before joining.
        for control in active.lock().unwrap().values() { control.cancel(); }
        for handle in pending { handle.join().map_err(|_| "MCP request worker panicked")??; }
        result
    })
}

enum Mode {
    Probe {
        url: String,
        bearer_token: Option<String>,
    },
    Stdio(weave_mcp::ServerConfig),
    Http {
        config: weave_mcp::ServerConfig,
        opts: weave_mcp::http::HttpOptions,
    },
}

fn config_from_args() -> Result<Mode, String> {
    let mut args = std::env::args().skip(1);
    let mut path = None;
    let mut policy_path = None;
    let mut approval_secret_env = None::<String>;
    let mut audit_log_path = None::<String>;
    let mut audit_fail_closed = false;
    let mut audit_chain = false;
    let mut audit_head_anchor = None::<String>;
    let mut audit_checkpoint = None::<String>;
    let mut audit_checkpoint_every: u64 = 1;
    let mut audit_checkpoint_every_set = false;
    let mut receipt_max_ttl_secs = None::<u64>;
    let mut receipt_ledger_path = None::<String>;
    let mut http_bind = None::<String>;
    let mut probe_url = None::<String>;
    let mut bearer_token = std::env::var("WEAVE_MCP_TOKEN").ok().filter(|s| !s.is_empty());
    let mut auth_token_env_set = false;
    let mut bearer_token_flag_set = false;
    let mut max_body_bytes = weave_mcp::http::DEFAULT_MAX_BODY_BYTES;
    let mut allow_unauthenticated_non_loopback = false;
    let mut allowed_origins = Vec::new();
    let mut metrics_enabled = false;
    let mut shutdown_grace_secs = weave_mcp::http::DEFAULT_SHUTDOWN_GRACE_SECS;
    let mut shutdown_grace_set = false;
    let mut rate_limit_rps = None::<u32>;
    let mut rate_limit_burst = None::<u32>;
    let mut rate_limit_rps_set = false;
    let mut rate_limit_burst_set = false;
    let mut max_connections_per_ip = None::<usize>;
    let mut max_connections_per_ip_set = false;
    let mut header_timeout = weave_mcp::http::DEFAULT_HEADER_TIMEOUT;
    let mut header_timeout_set = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => {
                path = Some(args.next().ok_or("--config needs a path")?);
            }
            "--policy" => {
                policy_path = Some(args.next().ok_or("--policy needs a path")?);
            }
            "--approval-secret-env" => {
                approval_secret_env =
                    Some(args.next().ok_or("--approval-secret-env needs a VAR name")?);
            }
            "--audit-log" => {
                audit_log_path = Some(args.next().ok_or("--audit-log needs a PATH")?);
            }
            "--audit-fail-closed" => {
                audit_fail_closed = true;
            }
            "--audit-chain" => {
                audit_chain = true;
            }
            "--audit-head-anchor" => {
                audit_head_anchor =
                    Some(args.next().ok_or("--audit-head-anchor needs a PATH")?);
            }
            "--audit-checkpoint" => {
                audit_checkpoint =
                    Some(args.next().ok_or("--audit-checkpoint needs a PATH")?);
            }
            "--audit-checkpoint-every" => {
                let raw = args
                    .next()
                    .ok_or("--audit-checkpoint-every needs a positive integer")?;
                let safe = weave_mcp::escape_cli_error(&raw);
                let n: u64 = raw
                    .parse()
                    .map_err(|_| format!("bad --audit-checkpoint-every `{safe}`"))?;
                if n < 1 {
                    return Err("--audit-checkpoint-every must be >= 1".into());
                }
                audit_checkpoint_every = n;
                audit_checkpoint_every_set = true;
            }
            "--receipt-max-ttl-secs" => {
                let raw = args
                    .next()
                    .ok_or("--receipt-max-ttl-secs needs a positive integer")?;
                let secs: u64 = raw
                    .parse()
                    .map_err(|_| format!("bad --receipt-max-ttl-secs `{raw}`"))?;
                if secs < 1 {
                    return Err("--receipt-max-ttl-secs must be >= 1".into());
                }
                receipt_max_ttl_secs = Some(secs);
            }
            "--receipt-ledger" => {
                receipt_ledger_path =
                    Some(args.next().ok_or("--receipt-ledger needs a PATH")?);
            }
            "--http" => {
                http_bind = Some(args.next().ok_or("--http needs a bind address like 127.0.0.1:8080")?);
            }
            "--probe" => {
                probe_url = Some(args.next().ok_or("--probe needs an http:// URL")?);
            }
            "--bearer-token" => {
                bearer_token = Some(args.next().ok_or("--bearer-token needs a token")?);
                bearer_token_flag_set = true;
            }
            "--auth-token-env" => {
                let var = args.next().ok_or("--auth-token-env needs a VAR name")?;
                let value = std::env::var(&var).map_err(|_| {
                    format!("--auth-token-env `{var}` is unset")
                })?;
                if value.is_empty() {
                    return Err(format!("--auth-token-env `{var}` is empty"));
                }
                bearer_token = Some(value);
                auth_token_env_set = true;
            }
            "--max-body-bytes" => {
                let raw = args.next().ok_or("--max-body-bytes needs an integer")?;
                max_body_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| format!("bad --max-body-bytes `{raw}`"))?;
            }
            "--allowed-origin" => {
                allowed_origins.push(args.next().ok_or("--allowed-origin needs an Origin URL")?);
            }
            "--allow-unauthenticated-non-loopback" => {
                allow_unauthenticated_non_loopback = true;
            }
            "--metrics" => {
                metrics_enabled = true;
            }
            "--shutdown-grace-secs" => {
                let raw = args
                    .next()
                    .ok_or("--shutdown-grace-secs needs a positive integer")?;
                let secs: u64 = raw.parse().map_err(|_| {
                    format!("bad --shutdown-grace-secs `{raw}`")
                })?;
                let max = weave_mcp::http::MAX_SHUTDOWN_GRACE_SECS;
                if !(1..=max).contains(&secs) {
                    return Err(format!(
                        "--shutdown-grace-secs must be between 1 and {max}"
                    ));
                }
                shutdown_grace_secs = secs;
                shutdown_grace_set = true;
            }
            "--rate-limit-rps" => {
                let raw = args
                    .next()
                    .ok_or("--rate-limit-rps needs a positive integer")?;
                let safe = weave_mcp::escape_cli_error(&raw);
                let n: u32 = raw
                    .parse()
                    .map_err(|_| format!("bad --rate-limit-rps `{safe}`"))?;
                let max = weave_mcp::http::MAX_RATE_LIMIT_RPS;
                if !(1..=max).contains(&n) {
                    return Err(format!("--rate-limit-rps must be between 1 and {max}"));
                }
                rate_limit_rps = Some(n);
                rate_limit_rps_set = true;
            }
            "--rate-limit-burst" => {
                let raw = args
                    .next()
                    .ok_or("--rate-limit-burst needs a positive integer")?;
                let safe = weave_mcp::escape_cli_error(&raw);
                let n: u32 = raw
                    .parse()
                    .map_err(|_| format!("bad --rate-limit-burst `{safe}`"))?;
                let max = weave_mcp::http::MAX_RATE_LIMIT_BURST;
                if !(1..=max).contains(&n) {
                    return Err(format!("--rate-limit-burst must be between 1 and {max}"));
                }
                rate_limit_burst = Some(n);
                rate_limit_burst_set = true;
            }
            "--max-connections-per-ip" => {
                let raw = args
                    .next()
                    .ok_or("--max-connections-per-ip needs a positive integer")?;
                let safe = weave_mcp::escape_cli_error(&raw);
                let n: usize = raw
                    .parse()
                    .map_err(|_| format!("bad --max-connections-per-ip `{safe}`"))?;
                let max = weave_mcp::http::MAX_CONCURRENT_CONNECTIONS;
                if !(1..=max).contains(&n) {
                    return Err(format!(
                        "--max-connections-per-ip must be between 1 and {max}"
                    ));
                }
                max_connections_per_ip = Some(n);
                max_connections_per_ip_set = true;
            }
            "--header-timeout-secs" => {
                let raw = args
                    .next()
                    .ok_or("--header-timeout-secs needs a positive integer")?;
                let safe = weave_mcp::escape_cli_error(&raw);
                let secs: u64 = raw
                    .parse()
                    .map_err(|_| format!("bad --header-timeout-secs `{safe}`"))?;
                if secs < 1 {
                    return Err("--header-timeout-secs must be >= 1".into());
                }
                let max_secs = weave_mcp::http::REQUEST_DEADLINE.as_secs();
                if secs > max_secs {
                    return Err(format!(
                        "--header-timeout-secs must be <= request timeout ({max_secs}s)"
                    ));
                }
                header_timeout = std::time::Duration::from_secs(secs);
                header_timeout_set = true;
            }
            "-V" | "--version" => {
                println!("weave-mcp {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }

    if let Some(url) = probe_url {
        // Probe mode is mutually exclusive with server configuration.
        let incompatible = [
            ("--http", http_bind.is_some()),
            ("--config", path.is_some()),
            ("--policy", policy_path.is_some()),
            ("--audit-log", audit_log_path.is_some()),
            ("--metrics", metrics_enabled),
            ("--receipt-ledger", receipt_ledger_path.is_some()),
            ("--approval-secret-env", approval_secret_env.is_some()),
            ("--audit-fail-closed", audit_fail_closed),
            ("--audit-chain", audit_chain),
            ("--receipt-max-ttl-secs", receipt_max_ttl_secs.is_some()),
            ("--shutdown-grace-secs", shutdown_grace_set),
            ("--rate-limit-rps", rate_limit_rps_set),
            ("--rate-limit-burst", rate_limit_burst_set),
            ("--max-connections-per-ip", max_connections_per_ip_set),
            ("--header-timeout-secs", header_timeout_set),
            ("--max-body-bytes", max_body_bytes != weave_mcp::http::DEFAULT_MAX_BODY_BYTES),
            ("--allowed-origin", !allowed_origins.is_empty()),
            (
                "--allow-unauthenticated-non-loopback",
                allow_unauthenticated_non_loopback,
            ),
            ("--bearer-token", bearer_token_flag_set),
        ];
        for (flag, set) in incompatible {
            if set {
                return Err(format!("{flag} is incompatible with --probe"));
            }
        }
        // Validate URL early (fail closed before any network I/O side effects).
        weave_mcp::parse_probe_url(&url)?;
        // Only send Authorization when --auth-token-env provided the token so
        // secrets stay out of argv (never logged either).
        let token = if auth_token_env_set {
            bearer_token
        } else {
            None
        };
        return Ok(Mode::Probe {
            url,
            bearer_token: token,
        });
    }

    if metrics_enabled && http_bind.is_none() {
        return Err("--metrics requires --http (stdio has no HTTP /metrics endpoint)".into());
    }
    if shutdown_grace_set && http_bind.is_none() {
        return Err("--shutdown-grace-secs requires --http".into());
    }
    if rate_limit_rps_set && http_bind.is_none() {
        return Err("--rate-limit-rps requires --http".into());
    }
    if rate_limit_burst_set && http_bind.is_none() {
        return Err("--rate-limit-burst requires --http".into());
    }
    if rate_limit_burst_set && !rate_limit_rps_set {
        return Err("--rate-limit-burst requires --rate-limit-rps".into());
    }
    if max_connections_per_ip_set && http_bind.is_none() {
        return Err("--max-connections-per-ip requires --http".into());
    }
    if header_timeout_set && http_bind.is_none() {
        return Err("--header-timeout-secs requires --http".into());
    }

    let mut config = match path {
        Some(path) => weave_mcp::ServerConfig::load(std::path::Path::new(&path))?,
        None => weave_mcp::ServerConfig::default(),
    };
    // Fail closed at startup: missing / unreadable / malformed / unknown keys /
    // invalid deny_effects / empty or duplicate tool entries must exit
    // non-zero before serving anything. Uses O_NONBLOCK + fstat + 1 MiB cap
    // with strictly zero-echo error messages (parity with weave-cli).
    if let Some(policy_path) = policy_path {
        let path = std::path::PathBuf::from(&policy_path);
        let (policy, digest) = weave_mcp::load_server_policy_with_digest(&path)?;
        let holder = weave_mcp::PolicyHolder::from_file(path, policy, digest);
        config = config.with_policy_holder(holder);
    }
    // Fail closed: --approval-secret-env VAR with unset/empty VAR exits non-zero.
    let mut has_approval_secret = false;
    if let Some(var) = approval_secret_env {
        let value = std::env::var(&var).map_err(|_| {
            format!("--approval-secret-env `{var}` is unset")
        })?;
        if value.is_empty() {
            return Err(format!("--approval-secret-env `{var}` is empty"));
        }
        config = config.with_approval_secret(value.into_bytes());
        has_approval_secret = true;
    }
    if audit_chain && audit_log_path.is_none() {
        return Err("--audit-chain requires --audit-log".into());
    }
    if (audit_head_anchor.is_some() || audit_checkpoint.is_some()) && !audit_chain {
        return Err("--audit-head-anchor / --audit-checkpoint require --audit-chain".into());
    }
    if audit_checkpoint_every_set && audit_checkpoint.is_none() {
        return Err("--audit-checkpoint-every requires --audit-checkpoint".into());
    }
    if let Some(path) = audit_log_path {
        let log = weave_mcp::AuditLog::open_with_anchors(
            std::path::Path::new(&path),
            audit_chain,
            audit_head_anchor.as_deref().map(std::path::Path::new),
            audit_checkpoint.as_deref().map(std::path::Path::new),
            audit_checkpoint_every,
        )?;
        config = config.with_audit_log(std::sync::Arc::new(log));
    } else if audit_fail_closed {
        return Err("--audit-fail-closed requires --audit-log".into());
    }
    if audit_fail_closed {
        config = config.with_audit_fail_closed(true);
    }
    if let Some(secs) = receipt_max_ttl_secs {
        if !has_approval_secret {
            return Err("--receipt-max-ttl-secs requires --approval-secret-env".into());
        }
        config = config.with_receipt_max_ttl_secs(secs);
    }
    if let Some(path) = receipt_ledger_path {
        if !has_approval_secret {
            return Err("--receipt-ledger requires --approval-secret-env".into());
        }
        let ledger = weave_mcp::ReceiptLedger::open(std::path::Path::new(&path))?;
        config = config.with_receipt_ledger(std::sync::Arc::new(ledger));
    }
    if metrics_enabled {
        config = config.with_metrics(Arc::new(weave_mcp::Metrics::new()));
    }
    match http_bind {
        None => Ok(Mode::Stdio(config)),
        Some(bind) => {
            let bind: SocketAddr = bind
                .parse()
                .map_err(|err| format!("bad --http bind `{bind}`: {err}"))?;
            Ok(Mode::Http {
                config,
                opts: weave_mcp::http::HttpOptions {
                    bind,
                    bearer_token,
                    max_body_bytes,
                    allow_unauthenticated_non_loopback,
                    allowed_origins,
                    request_timeout: weave_mcp::http::REQUEST_DEADLINE,
                    header_timeout,
                    metrics_enabled,
                    shutdown_grace_secs,
                    rate_limit_rps,
                    rate_limit_burst,
                    max_connections_per_ip,
                },
            })
        }
    }
}

/// Process-wide shutdown latch set by SIGTERM/SIGINT (async-signal-safe).
#[cfg(unix)]
static SIGNAL_SHUTDOWN: AtomicBool = AtomicBool::new(false);

/// Process-wide `SIGHUP` generation counter (async-signal-safe increment only).
#[cfg(unix)]
static SIGNAL_RELOAD_GEN: AtomicU64 = AtomicU64::new(0);

/// Install SIGTERM/SIGINT handlers that set [`SIGNAL_SHUTDOWN`] (store only —
/// async-signal-safe). Uses raw POSIX `signal(2)` via `extern "C"` with no new
/// crate dependencies. Also mirrors the latch into `flag` so the accept loop
/// shares one shutdown path with library-driven `HttpServer::shutdown`.
#[cfg(unix)]
fn install_shutdown_signals(flag: Arc<AtomicBool>) -> Result<(), String> {
    // libc constants without depending on the libc crate.
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;

    unsafe extern "C" fn on_signal(_: i32) {
        SIGNAL_SHUTDOWN.store(true, Ordering::SeqCst);
    }

    unsafe extern "C" {
        fn signal(sig: i32, handler: Option<unsafe extern "C" fn(i32)>) -> usize;
    }

    unsafe {
        if signal(SIGINT, Some(on_signal)) == usize::MAX {
            return Err("failed to install SIGINT handler".into());
        }
        if signal(SIGTERM, Some(on_signal)) == usize::MAX {
            return Err("failed to install SIGTERM handler".into());
        }
    }

    // Bridge the signal latch into the server's shutdown Arc without touching
    // non-async-signal-safe APIs inside the handler itself. The accept loop
    // polls every 10ms, so latency stays bounded without a wake connect.
    std::thread::spawn(move || {
        while !SIGNAL_SHUTDOWN.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        flag.store(true, Ordering::SeqCst);
    });
    Ok(())
}

#[cfg(not(unix))]
fn install_shutdown_signals(_flag: Arc<AtomicBool>) -> Result<(), String> {
    // Windows / others: HttpServer::shutdown still works from Drop / tests.
    Ok(())
}

/// Start the fail-closed `--policy` hot-reload poller.
///
/// The `SIGHUP` handler itself is installed at the very start of [`serve`] so
/// a reload during config load cannot terminate the process. When `--policy`
/// is not configured, `SIGHUP` remains a safe no-op. Reload work runs on a
/// normal thread (~50ms poll), never inside the handler.
fn start_policy_reload_from_config(
    config: &weave_mcp::ServerConfig,
    transport: weave_mcp::Transport,
) {
    let holder = config.policy.clone();
    let audit_log = config.audit_log.clone();
    let audit_fail_closed = config.audit_fail_closed;
    let metrics = config.metrics.clone();
    start_policy_reload_poller(holder, audit_log, audit_fail_closed, metrics, transport);
}

#[cfg(unix)]
fn install_hup_signal() -> Result<(), String> {
    const SIGHUP: i32 = 1;

    unsafe extern "C" fn on_hup(_: i32) {
        SIGNAL_RELOAD_GEN.fetch_add(1, Ordering::SeqCst);
    }

    unsafe extern "C" {
        fn signal(sig: i32, handler: Option<unsafe extern "C" fn(i32)>) -> usize;
    }

    unsafe {
        if signal(SIGHUP, Some(on_hup)) == usize::MAX {
            return Err("failed to install SIGHUP handler".into());
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn install_hup_signal() -> Result<(), String> {
    Ok(())
}

fn start_policy_reload_poller(
    holder: Option<Arc<weave_mcp::PolicyHolder>>,
    audit_log: Option<Arc<weave_mcp::AuditLog>>,
    audit_fail_closed: bool,
    metrics: Option<Arc<weave_mcp::Metrics>>,
    transport: weave_mcp::Transport,
) {
    #[cfg(unix)]
    {
        std::thread::spawn(move || {
            // Start at 0 so a SIGHUP that arrived during startup (after the
            // handler was installed, before this poller began) is not swallowed.
            let mut seen = 0u64;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(50));
                let gen = SIGNAL_RELOAD_GEN.load(Ordering::SeqCst);
                if gen == seen {
                    continue;
                }
                seen = gen;
                let Some(holder) = holder.as_ref() else {
                    // No --policy: SIGHUP is intentionally a no-op.
                    continue;
                };
                let _ = weave_mcp::apply_policy_reload(
                    holder,
                    audit_log.as_deref(),
                    audit_fail_closed,
                    metrics.as_deref(),
                    transport,
                );
            }
        });
    }
    #[cfg(not(unix))]
    {
        let _ = (holder, audit_log, audit_fail_closed, metrics, transport);
    }
}

fn print_help() {
    println!(
        "weave-mcp [--config tools.json] [--policy POLICY.json]\n\
         \x20         [--approval-secret-env VAR] [--audit-log PATH] [--audit-fail-closed]\n\
         \x20         [--audit-chain] [--audit-head-anchor PATH] [--audit-checkpoint PATH]\n\
         \x20         [--audit-checkpoint-every N]\n\
         \x20         [--receipt-max-ttl-secs SECS] [--receipt-ledger PATH]\n\
         \x20         [--http BIND] [--bearer-token TOKEN] [--auth-token-env VAR]\n\
         \x20         [--max-body-bytes N] [--allowed-origin ORIGIN]...\n\
         \x20         [--allow-unauthenticated-non-loopback]\n\
         \x20         [--metrics] [--shutdown-grace-secs SECS]\n\
         \x20         [--rate-limit-rps N] [--rate-limit-burst M]\n\
         \x20         [--max-connections-per-ip N]\n\
         \x20         [--header-timeout-secs SECS]\n\
         \x20         [--probe URL] [--version]\n\
         \n\
         Default transport: stdio MCP.\n\
         --policy PATH Fail-closed server policy for weave_run / weave_gate.\n\
                       Missing, unreadable, or invalid policy exits non-zero.\n\
                       On Unix, SIGHUP reloads PATH atomically (fail-closed:\n\
                       invalid/missing keeps the previous policy). Without\n\
                       --policy, SIGHUP is a safe no-op.\n\
         --approval-secret-env VAR\n\
                       Read HMAC secret from environment variable VAR (never\n\
                       pass secrets on the CLI). Unset/empty VAR exits non-zero.\n\
         --audit-log PATH\n\
                       Append-only JSONL audit log (create+append). Directory or\n\
                       unwritable path exits non-zero.\n\
         --audit-fail-closed\n\
                       Require --audit-log. Audit write/flush failures abort the\n\
                       request before any upstream tool call (stdio and --http).\n\
         --audit-chain\n\
                       Require --audit-log. Emit tamper-evident SHA-256 hash-chain\n\
                       fields (seq/prev_hash/entry_hash) on every line. Existing\n\
                       non-empty logs are fully verified at startup (fail closed\n\
                       on tamper/truncation). File::lock + inode swap guard +\n\
                       sync_data; verify with `weave audit --verify-chain`.\n\
         --audit-head-anchor PATH\n\
                       Require --audit-chain. Atomically rewrite PATH with the\n\
                       current tip {{\"seq\":N,\"hash\":\"sha256:…\"}} after every\n\
                       durable append (and at open for resumed logs).\n\
         --audit-checkpoint PATH\n\
                       Require --audit-chain. Append a JSONL pin to PATH every\n\
                       N chained entries (see --audit-checkpoint-every).\n\
         --audit-checkpoint-every N\n\
                       Pin every Nth seq when --audit-checkpoint is set (default 1).\n\
         --receipt-max-ttl-secs SECS\n\
                       Require receipt expires_at within SECS of now (>= 1).\n\
                       Requires --approval-secret-env.\n\
         --receipt-ledger PATH\n\
                       Single-use receipt digests (SHA-256 of signature only).\n\
                       Consumed on weave_run; weave_gate checks read-only.\n\
                       Cross-process File::lock + sync_data; corrupt lines exit 1.\n\
                       Requires --approval-secret-env. Replay → deny, 0 upstream.\n\
         --http BIND   Serve MCP Streamable HTTP on BIND (e.g. 127.0.0.1:8080).\n\
                       Endpoints: POST/DELETE /mcp, GET /healthz, GET /readyz;\n\
                       optional GET /metrics with --metrics; GET /mcp -> 405.\n\
         --metrics     Expose Prometheus GET /metrics (requires --http).\n\
         --shutdown-grace-secs SECS\n\
                       Wait up to SECS (1..=86400, default 10) for in-flight HTTP\n\
                       requests after SIGTERM/SIGINT before exiting 0. Requires\n\
                       --http.\n\
         --rate-limit-rps N\n\
                       Opt-in per-client-IP token bucket: sustained N requests/sec\n\
                       (1..=100000). Keys on TCP peer IP (never X-Forwarded-For).\n\
                       Applies before bearer auth to /mcp (and other non-probe\n\
                       paths); GET /healthz and GET /readyz are never limited.\n\
                       Exceeded → 429 + Retry-After + {{\"error\":\"rate limit exceeded\"}}.\n\
                       Requires --http.\n\
         --rate-limit-burst M\n\
                       Burst capacity per IP (1..=1000000). Defaults to N when\n\
                       --rate-limit-rps is set. Requires --rate-limit-rps.\n\
         --max-connections-per-ip N\n\
                       Opt-in concurrent TCP connections per client IP (1..=128,\n\
                       same ceiling as the global connection cap). Keys on TCP\n\
                       peer IP like --rate-limit-rps (never X-Forwarded-For;\n\
                       IPv6 /64). Checked in the accept loop before spawning a\n\
                       worker. Exceeded → 503 + Retry-After: 1 +\n\
                       {{\"error\":\"too many concurrent connections\"}}.\n\
                       Counter weave_mcp_http_connections_rejected_total (also\n\
                       counts global-cap rejections). Requires --http.\n\
         --header-timeout-secs SECS\n\
                       Wall-clock budget for the HTTP request line and headers\n\
                       (default 5, must be >= 1 and <= request timeout 30s).\n\
                       Body reads still use the full request timeout. Requires\n\
                       --http. Slowloris clients that drip the request line are\n\
                       disconnected at this deadline with 408.\n\
         --probe URL   One-shot HTTP/1.1 GET against URL (http://host:port/path).\n\
                       Exit 0 iff status is 200. Optional --auth-token-env VAR\n\
                       sends Authorization: Bearer (token never logged). Incompatible\n\
                       with server flags (--http, --config, --policy, ...).\n\
         Auth:         --bearer-token, --auth-token-env VAR, or WEAVE_MCP_TOKEN.\n\
                       Non-loopback binds require a token unless\n\
                       --allow-unauthenticated-non-loopback.\n\
         Origins:      Browser Origin must be loopback or listed via --allowed-origin.\n\
         Body limit:   --max-body-bytes (default 1048576); chunked TE supported."
    );
}

#[cfg(test)]
mod request_id_tests {
    use serde_json::json;

    #[test]
    fn string_and_number_ids_do_not_collide() {
        assert_ne!(weave_mcp::request_id_key(&json!("1")), weave_mcp::request_id_key(&json!(1)));
        assert_eq!(weave_mcp::request_id_key(&json!("1")), weave_mcp::request_id_key(&json!("1")));
        assert_eq!(weave_mcp::request_id_key(&json!(1)), weave_mcp::request_id_key(&json!(1)));
        assert_ne!(weave_mcp::request_id_key(&json!("req")), weave_mcp::request_id_key(&json!(0)));
        let active = weave_mcp::request_id_key(&json!("req-string"));
        assert_eq!(active, weave_mcp::request_id_key(&json!("req-string")));
    }
}
