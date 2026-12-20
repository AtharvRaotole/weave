//! MCP Streamable HTTP transport for `weave-mcp`.
//!
//! Default mode remains stdio. This module serves:
//! - `POST /mcp` — JSON-RPC requests/notifications (same dispatch as stdio)
//! - `DELETE /mcp` — close an `Mcp-Session-Id`
//! - `GET /mcp` — `405 Method Not Allowed` (no SSE stream)
//! - `GET /healthz` — liveness probe
//! - `GET /readyz` — readiness probe (`200` ready / `503` draining)
//! - `GET /metrics` — Prometheus text (opt-in via `--metrics`)
//!
//! Optional per-peer-IP token-bucket rate limiting (`--rate-limit-rps` /
//! `--rate-limit-burst`) applies to every path **except** `GET /healthz` and
//! `GET /readyz` (query string ignored). The check runs **immediately after
//! the request line** — before headers or body — and before bearer auth, so
//! unauthenticated / already-limited floods get `429` without tying up a
//! worker on a declared 1 MiB body. Client IP comes from the TCP peer address
//! only (never `X-Forwarded-For`).
//!
//! Optional per-peer-IP concurrent connection capping
//! (`--max-connections-per-ip`) is checked in the accept loop **before**
//! spawning a worker thread, using the same canonical peer key as rate
//! limiting. Rejected sockets get a short-timeout `503` so a stalled TCP
//! window cannot block the accept loop.
//!
//! Security defaults are fail-closed: non-loopback binds require a bearer
//! token unless `--allow-unauthenticated-non-loopback` is set. Browser
//! `Origin` headers are validated against loopback hosts and
//! `--allowed-origin` (MCP DNS-rebinding protection).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};

use crate::connlimit::{ConnPermit, PerIpConnLimiter};
use crate::metrics::Metrics;
use crate::ratelimit::{RateLimitDecision, RateLimiter};
use crate::{
    handle_with_meta, request_id_key, RequestControl, RequestMeta, ServerConfig, Transport,
};

/// Write budget for accept-loop `503` rejection responses. Kept short so a
/// client with a tiny TCP receive window cannot stall the accept thread.
const REJECT_WRITE_TIMEOUT: Duration = Duration::from_millis(50);

/// Maximum sustained requests/sec per client IP (`--rate-limit-rps`).
pub const MAX_RATE_LIMIT_RPS: u32 = 100_000;
/// Maximum token-bucket burst per client IP (`--rate-limit-burst`).
pub const MAX_RATE_LIMIT_BURST: u32 = 1_000_000;

/// Default HTTP body budget (1 MiB).
pub const DEFAULT_MAX_BODY_BYTES: usize = 1024 * 1024;
/// Default graceful shutdown wait for in-flight HTTP requests.
pub const DEFAULT_SHUTDOWN_GRACE_SECS: u64 = 10;
/// Maximum `--shutdown-grace-secs` (24 hours).
pub const MAX_SHUTDOWN_GRACE_SECS: u64 = 86_400;
/// Cap for the request line and each individual header line.
pub const MAX_LINE_BYTES: usize = 8 * 1024;
/// Cap for the sum of all header bytes (including CRLFs).
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_SESSIONS: usize = 1024;
/// Hard cap on simultaneously handled TCP connections.
pub const MAX_CONCURRENT_CONNECTIONS: usize = 128;
/// Wall-clock budget for reading one HTTP request (headers + body).
pub const REQUEST_DEADLINE: Duration = Duration::from_secs(30);
/// Default wall-clock budget for the request line and headers only.
///
/// Kept shorter than [`REQUEST_DEADLINE`] so a slowloris client dripping the
/// request line cannot hold a worker / connection slot for the full body
/// budget. Body reads still use [`REQUEST_DEADLINE`] / `request_timeout`.
pub const DEFAULT_HEADER_TIMEOUT: Duration = Duration::from_secs(5);
const SESSION_IDLE: Duration = Duration::from_secs(30 * 60);

/// Options for the Streamable HTTP listener.
#[derive(Clone, Debug)]
pub struct HttpOptions {
    pub bind: SocketAddr,
    pub bearer_token: Option<String>,
    pub max_body_bytes: usize,
    pub allow_unauthenticated_non_loopback: bool,
    /// Extra Origins allowed for browser clients (exact match, including scheme).
    pub allowed_origins: Vec<String>,
    /// Wall-clock budget for reading one HTTP request (headers + body).
    /// Defaults to [`REQUEST_DEADLINE`]. Tests may shorten this to catch slowloris.
    pub request_timeout: Duration,
    /// Wall-clock budget for the request line and headers only.
    /// Defaults to [`DEFAULT_HEADER_TIMEOUT`]. Must be `> 0` and
    /// `<= request_timeout`.
    pub header_timeout: Duration,
    /// Expose `GET /metrics` in Prometheus text format.
    pub metrics_enabled: bool,
    /// Seconds to wait for in-flight requests after SIGTERM/SIGINT (`1..=86400`).
    pub shutdown_grace_secs: u64,
    /// Sustained requests per second per client IP (`1..=100_000`). `None` = off.
    pub rate_limit_rps: Option<u32>,
    /// Token-bucket burst capacity per client IP (`1..=1_000_000`).
    /// When `rate_limit_rps` is set and this is `None`, burst defaults to rps.
    pub rate_limit_burst: Option<u32>,
    /// Max concurrent TCP connections per canonical client IP
    /// (`1..=MAX_CONCURRENT_CONNECTIONS`). `None` = off (global cap only).
    pub max_connections_per_ip: Option<usize>,
}

impl HttpOptions {
    pub fn validate(&self) -> Result<(), String> {
        if self.max_body_bytes == 0 {
            return Err("--max-body-bytes must be > 0".into());
        }
        if self.request_timeout.is_zero() {
            return Err("request_timeout must be > 0".into());
        }
        if self.header_timeout.is_zero() {
            return Err("header_timeout must be > 0".into());
        }
        if self.header_timeout > self.request_timeout {
            return Err("header_timeout must be <= request_timeout".into());
        }
        if !(1..=MAX_SHUTDOWN_GRACE_SECS).contains(&self.shutdown_grace_secs) {
            return Err(format!(
                "--shutdown-grace-secs must be between 1 and {MAX_SHUTDOWN_GRACE_SECS}"
            ));
        }
        if self.rate_limit_burst.is_some() && self.rate_limit_rps.is_none() {
            return Err("--rate-limit-burst requires --rate-limit-rps".into());
        }
        if let Some(rps) = self.rate_limit_rps {
            if !(1..=MAX_RATE_LIMIT_RPS).contains(&rps) {
                return Err(format!(
                    "--rate-limit-rps must be between 1 and {MAX_RATE_LIMIT_RPS}"
                ));
            }
        }
        if let Some(burst) = self.rate_limit_burst {
            if !(1..=MAX_RATE_LIMIT_BURST).contains(&burst) {
                return Err(format!(
                    "--rate-limit-burst must be between 1 and {MAX_RATE_LIMIT_BURST}"
                ));
            }
        }
        if let Some(n) = self.max_connections_per_ip {
            if !(1..=MAX_CONCURRENT_CONNECTIONS).contains(&n) {
                return Err(format!(
                    "--max-connections-per-ip must be between 1 and {MAX_CONCURRENT_CONNECTIONS}"
                ));
            }
        }
        if !is_loopback(&self.bind)
            && self.bearer_token.is_none()
            && !self.allow_unauthenticated_non_loopback
        {
            return Err(format!(
                "refusing to bind non-loopback address {} without a bearer token; \
                 set --bearer-token / --auth-token-env / WEAVE_MCP_TOKEN, or pass \
                 --allow-unauthenticated-non-loopback (insecure)",
                self.bind
            ));
        }
        if let Some(token) = &self.bearer_token {
            if token.is_empty() {
                return Err("bearer token must not be empty".into());
            }
        }
        Ok(())
    }

    /// Effective `(rps, burst)` when rate limiting is enabled.
    pub fn rate_limit_config(&self) -> Option<(u32, u32)> {
        let rps = self.rate_limit_rps?;
        let burst = self.rate_limit_burst.unwrap_or(rps);
        Some((rps, burst))
    }
}

/// Running HTTP server. Dropping the handle requests shutdown; call
/// [`HttpServer::join`] to wait for the accept loop.
pub struct HttpServer {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    state: Arc<State>,
    join: Option<JoinHandle<Result<(), String>>>,
}

impl std::fmt::Debug for HttpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpServer")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl HttpServer {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Shared shutdown flag (also set by Unix SIGTERM/SIGINT handlers).
    pub fn shutdown_flag(&self) -> Arc<AtomicBool> {
        self.shutdown.clone()
    }

    /// Signal the accept loop to stop accepting and begin draining. Idempotent.
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
    }

    /// Wait for the accept thread to finish. Call [`Self::shutdown`] first
    /// unless another task already did.
    pub fn join(mut self) -> Result<(), String> {
        match self.join.take() {
            Some(handle) => handle.join().map_err(|_| "HTTP accept thread panicked".to_string())?,
            None => Ok(()),
        }
    }

    /// Shutdown, wait up to `shutdown_grace_secs` for in-flight work, then join.
    pub fn shutdown_and_join(self) -> Result<(), String> {
        self.shutdown();
        wait_for_drain(&self.state, Duration::from_secs(self.state.opts.shutdown_grace_secs));
        self.join()
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(50));
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

/// Bind and serve until [`HttpServer::join`] or drop. The listener may use
/// port `0`; the actual address is available via [`HttpServer::addr`].
pub fn serve(config: ServerConfig, opts: HttpOptions) -> Result<HttpServer, String> {
    opts.validate()?;
    let listener = TcpListener::bind(opts.bind).map_err(|err| format!("bind {}: {err}", opts.bind))?;
    listener
        .set_nonblocking(false)
        .map_err(|err| format!("listener: {err}"))?;
    let addr = listener.local_addr().map_err(|err| err.to_string())?;
    let shutdown = Arc::new(AtomicBool::new(false));
    let rate_limiter = opts.rate_limit_config().map(|(rps, burst)| {
        Mutex::new(RateLimiter::new(rps, burst))
    });
    let conn_limiter = opts
        .max_connections_per_ip
        .map(|n| Arc::new(PerIpConnLimiter::new(n)));
    let state = Arc::new(State {
        config,
        opts,
        sessions: Mutex::new(HashMap::new()),
        gate: RwLock::new(()),
        session_seq: AtomicU64::new(1),
        active_connections: AtomicUsize::new(0),
        shutdown: shutdown.clone(),
        rate_limiter,
        conn_limiter,
    });
    let state_accept = state.clone();
    let join = thread::spawn(move || accept_loop(listener, state_accept));
    Ok(HttpServer {
        addr,
        shutdown,
        state,
        join: Some(join),
    })
}

struct State {
    config: ServerConfig,
    opts: HttpOptions,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    gate: RwLock<()>,
    session_seq: AtomicU64,
    active_connections: AtomicUsize,
    shutdown: Arc<AtomicBool>,
    rate_limiter: Option<Mutex<RateLimiter>>,
    conn_limiter: Option<Arc<PerIpConnLimiter>>,
}

fn wait_for_drain(state: &State, grace: Duration) {
    let Some(deadline) = Instant::now().checked_add(grace) else {
        // Pathological overflow: drain without a wall-clock deadline.
        while state.active_connections.load(Ordering::SeqCst) > 0 {
            thread::sleep(Duration::from_millis(10));
        }
        return;
    };
    while state.active_connections.load(Ordering::SeqCst) > 0 {
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

struct Session {
    active: Mutex<HashMap<String, RequestControl>>,
    last_used: Mutex<Instant>,
}

struct ConnectionGuard<'a> {
    counter: &'a AtomicUsize,
}

impl Drop for ConnectionGuard<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Deadline {
    end: Instant,
}

impl Deadline {
    fn at(end: Instant) -> Self {
        Self { end }
    }

    fn remaining(&self) -> Result<Duration, ReadError> {
        let now = Instant::now();
        if now >= self.end {
            return Err(ReadError::Timeout);
        }
        Ok(self.end - now)
    }

    fn apply_read_timeout(&self, stream: &mut TcpStream) -> Result<(), ReadError> {
        let rem = self.remaining()?.max(Duration::from_millis(1));
        stream
            .set_read_timeout(Some(rem))
            .map_err(|e| ReadError::Io(e.to_string()))
    }
}

fn accept_loop(listener: TcpListener, state: Arc<State>) -> Result<(), String> {
    listener
        .set_nonblocking(true)
        .map_err(|err| format!("listener: {err}"))?;
    let grace = Duration::from_secs(state.opts.shutdown_grace_secs);
    let mut drain_started: Option<Instant> = None;
    loop {
        if state.shutdown.load(Ordering::SeqCst) {
            let started = *drain_started.get_or_insert_with(Instant::now);
            let deadline = started.checked_add(grace).unwrap_or(started);
            let now = Instant::now();
            let idle = state.active_connections.load(Ordering::SeqCst) == 0;
            // Keep accepting briefly while idle so /readyz can observe `draining`,
            // then exit; otherwise wait for in-flight work up to the grace window.
            let idle_probe_window = Duration::from_millis(150);
            if now >= deadline || (idle && now.duration_since(started) >= idle_probe_window) {
                if !idle {
                    wait_for_drain(&state, deadline.saturating_duration_since(Instant::now()));
                }
                break;
            }
        }
        match listener.accept() {
            Ok((mut stream, peer)) => {
                let peer_ip = peer.ip();
                // Per-IP cap first so a rejected flooder never consumes a
                // global slot or burns a worker thread.
                let per_ip_permit: Option<ConnPermit> =
                    if let Some(limiter) = &state.conn_limiter {
                        match limiter.try_acquire(peer_ip) {
                            Some(permit) => Some(permit),
                            None => {
                                reject_connection_cap(&mut stream, state.metrics());
                                continue;
                            }
                        }
                    } else {
                        None
                    };

                let previous = state.active_connections.fetch_add(1, Ordering::SeqCst);
                if previous >= MAX_CONCURRENT_CONNECTIONS {
                    state.active_connections.fetch_sub(1, Ordering::SeqCst);
                    // Drop per-IP permit before writing so the slot frees even
                    // if the short-timeout write stalls and we `continue`.
                    drop(per_ip_permit);
                    reject_connection_cap(&mut stream, state.metrics());
                    continue;
                }

                // Hold the per-IP permit in a shared slot so a failed
                // `Builder::spawn` (which may leak the closure on some OSes)
                // still releases the slot from the Err path.
                let permit_slot = Arc::new(Mutex::new(per_ip_permit));
                let permit_slot_worker = Arc::clone(&permit_slot);
                let state_worker = state.clone();
                match thread::Builder::new().spawn(move || {
                    let state = state_worker;
                    let _per_ip = permit_slot_worker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    let _guard = ConnectionGuard {
                        counter: &state.active_connections,
                    };
                    let metrics = state.config.metrics.clone();
                    if let Some(m) = &metrics {
                        m.inflight_inc();
                    }
                    let _inflight = InflightGuard { metrics };
                    if let Err(err) = handle_connection(stream, &state, peer_ip) {
                        eprintln!("weave-mcp http: {err}");
                    }
                }) {
                    Ok(_) => {}
                    Err(_) => {
                        state.active_connections.fetch_sub(1, Ordering::SeqCst);
                        drop(
                            permit_slot
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .take(),
                        );
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                if state.shutdown.load(Ordering::SeqCst) {
                    break;
                }
                return Err(format!("accept: {err}"));
            }
        }
    }
    Ok(())
}

struct InflightGuard {
    metrics: Option<Arc<Metrics>>,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        if let Some(metrics) = &self.metrics {
            metrics.inflight_dec();
        }
    }
}

impl State {
    fn metrics(&self) -> Option<&Metrics> {
        self.config.metrics.as_deref()
    }

    fn draining(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }
}

fn map_read_error(
    stream: &mut TcpStream,
    metrics: Option<&Metrics>,
    err: ReadError,
) -> Result<(), String> {
    match err {
        ReadError::PayloadTooLarge => write_raw(
            stream,
            metrics,
            413,
            "Payload Too Large",
            "application/json",
            br#"{"error":"payload too large"}"#,
            &[],
        ),
        ReadError::UriTooLong => write_raw(
            stream,
            metrics,
            414,
            "URI Too Long",
            "application/json",
            br#"{"error":"request line too long"}"#,
            &[],
        ),
        ReadError::HeaderTooLarge => write_raw(
            stream,
            metrics,
            431,
            "Request Header Fields Too Large",
            "application/json",
            br#"{"error":"header fields too large"}"#,
            &[],
        ),
        ReadError::NotImplemented(msg) => {
            let body = json!({"error": msg}).to_string();
            write_raw(
                stream,
                metrics,
                501,
                "Not Implemented",
                "application/json",
                body.as_bytes(),
                &[],
            )
        }
        ReadError::BadRequest(msg) => {
            let body = json!({"error": msg}).to_string();
            write_raw(
                stream,
                metrics,
                400,
                "Bad Request",
                "application/json",
                body.as_bytes(),
                &[],
            )
        }
        ReadError::Timeout => write_raw(
            stream,
            metrics,
            408,
            "Request Timeout",
            "application/json",
            br#"{"error":"request timed out"}"#,
            &[],
        ),
        ReadError::Io(err) => Err(err),
        ReadError::RateLimited { retry_after_secs } => write_rate_limited(
            stream,
            metrics,
            retry_after_secs,
        ),
    }
}

fn write_rate_limited(
    stream: &mut TcpStream,
    metrics: Option<&Metrics>,
    retry_after_secs: u64,
) -> Result<(), String> {
    if let Some(m) = metrics {
        m.record_rate_limited();
    }
    write_raw(
        stream,
        metrics,
        429,
        "Too Many Requests",
        "application/json",
        br#"{"error":"rate limit exceeded"}"#,
        &[
            ("Retry-After", retry_after_secs.to_string()),
            ("Cache-Control", "no-store".into()),
        ],
    )
}

fn handle_connection(
    mut stream: TcpStream,
    state: &Arc<State>,
    peer_ip: IpAddr,
) -> Result<(), String> {
    // On BSD-derived systems accepted sockets can inherit O_NONBLOCK from
    // the listener. Workers rely on blocking reads bounded by the deadline.
    stream
        .set_nonblocking(false)
        .map_err(|err| err.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(30)))
        .map_err(|err| err.to_string())?;
    let metrics = state.metrics();
    // Shared start instant so header_timeout is a true prefix of request_timeout
    // rather than two independently sampled clocks.
    let started = Instant::now();
    let request_deadline = Deadline::at(started + state.opts.request_timeout);
    let header_deadline = Deadline::at(started + state.opts.header_timeout);

    // Rate-limit immediately after the request line (before headers/body) so a
    // denied IP cannot pin a worker on a huge Content-Length. Probe paths stay
    // exempt. Poisoned mutex recovers rather than panicking the accept worker.
    let rate_check = |method: &str, path: &str| -> Result<(), u64> {
        if probe_path_exempt(method, path) {
            return Ok(());
        }
        let Some(limiter) = &state.rate_limiter else {
            return Ok(());
        };
        let decision = limiter
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .check(peer_ip);
        match decision {
            RateLimitDecision::Allow => Ok(()),
            RateLimitDecision::Deny { retry_after_secs } => Err(retry_after_secs),
        }
    };

    let request = match read_http_request(
        &mut stream,
        state.opts.max_body_bytes,
        &header_deadline,
        &request_deadline,
        rate_check,
    ) {
        Ok(req) => req,
        Err(err) => return map_read_error(&mut stream, metrics, err),
    };

    if let Some(token) = &state.opts.bearer_token {
        if !bearer_authorized(&request.headers, token) {
            return write_raw(
                &mut stream,
                metrics,
                401,
                "Unauthorized",
                "application/json",
                br#"{"error":"unauthorized"}"#,
                &[("WWW-Authenticate", "Bearer".into())],
            );
        }
    }

    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/healthz") => {
            let body = json!({
                "status": "ok",
                "server": "weave-mcp",
                "version": env!("CARGO_PKG_VERSION"),
                "transport": "streamable-http"
            })
            .to_string();
            write_raw(
                &mut stream,
                metrics,
                200,
                "OK",
                "application/json",
                body.as_bytes(),
                &[],
            )
        }
        ("GET", "/readyz") => {
            if state.draining() {
                write_raw(
                    &mut stream,
                    metrics,
                    503,
                    "Service Unavailable",
                    "application/json",
                    br#"{"status":"draining"}"#,
                    &[],
                )
            } else {
                write_raw(
                    &mut stream,
                    metrics,
                    200,
                    "OK",
                    "application/json",
                    br#"{"status":"ready"}"#,
                    &[],
                )
            }
        }
        ("GET", "/metrics") => {
            if !state.opts.metrics_enabled {
                return write_raw(
                    &mut stream,
                    metrics,
                    404,
                    "Not Found",
                    "application/json",
                    br#"{"error":"not found"}"#,
                    &[],
                );
            }
            let body = match state.metrics() {
                Some(m) => m.render(),
                None => Metrics::new().render(),
            };
            write_raw(
                &mut stream,
                metrics,
                200,
                "OK",
                "text/plain; version=0.0.4; charset=utf-8",
                body.as_bytes(),
                &[],
            )
        }
        ("GET", "/mcp") => write_raw(
            &mut stream,
            metrics,
            405,
            "Method Not Allowed",
            "application/json",
            br#"{"error":"SSE stream not offered; use POST or DELETE"}"#,
            &[("Allow", "POST, DELETE".into())],
        ),
        ("POST", "/mcp") | ("DELETE", "/mcp") if state.draining() => write_raw(
            &mut stream,
            metrics,
            503,
            "Service Unavailable",
            "application/json",
            br#"{"error":"server is draining"}"#,
            &[],
        ),
        ("POST", "/mcp") => {
            if let Err(resp) = check_origin(&request.headers, &state.opts.allowed_origins) {
                return write_raw(
                    &mut stream,
                    metrics,
                    403,
                    "Forbidden",
                    "application/json",
                    resp.as_bytes(),
                    &[],
                );
            }
            handle_mcp_post(&mut stream, state, &request)
        }
        ("DELETE", "/mcp") => {
            if let Err(resp) = check_origin(&request.headers, &state.opts.allowed_origins) {
                return write_raw(
                    &mut stream,
                    metrics,
                    403,
                    "Forbidden",
                    "application/json",
                    resp.as_bytes(),
                    &[],
                );
            }
            handle_mcp_delete(&mut stream, state, &request)
        }
        _ => write_raw(
            &mut stream,
            metrics,
            404,
            "Not Found",
            "application/json",
            br#"{"error":"not found"}"#,
            &[],
        ),
    }
}

/// MCP DNS-rebinding protection: when `Origin` is present, only loopback
/// origins and explicitly configured `--allowed-origin` values are accepted.
pub fn origin_is_allowed(origin: &str, allowed_origins: &[String]) -> bool {
    let origin = origin.trim();
    if origin.is_empty() {
        return false;
    }
    if allowed_origins.iter().any(|item| item == origin) {
        return true;
    }
    is_loopback_origin(origin)
}

fn is_loopback_origin(origin: &str) -> bool {
    let Some((scheme, rest)) = origin.split_once("://") else {
        return false;
    };
    if scheme != "http" && scheme != "https" {
        return false;
    }
    let host = rest.split('/').next().unwrap_or("");
    let host = host.split('?').next().unwrap_or("");
    let host_lower = host.to_ascii_lowercase();
    // Strip brackets for IPv6 literals before comparing the host part.
    let (name, _port) = split_host_port(&host_lower);
    matches!(name, "localhost" | "127.0.0.1" | "::1")
}

fn split_host_port(host: &str) -> (&str, Option<&str>) {
    if let Some(inner) = host.strip_prefix('[').and_then(|h| h.split_once(']')) {
        let port = inner.1.strip_prefix(':').filter(|p| !p.is_empty());
        return (inner.0, port);
    }
    match host.rsplit_once(':') {
        Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => (name, Some(port)),
        _ => (host, None),
    }
}

fn check_origin(headers: &[(String, String)], allowed: &[String]) -> Result<(), String> {
    match header_value(headers, "origin") {
        None => Ok(()),
        Some(origin) if origin_is_allowed(&origin, allowed) => Ok(()),
        Some(_) => Err(r#"{"error":"origin not allowed"}"#.into()),
    }
}

fn handle_mcp_post(stream: &mut TcpStream, state: &Arc<State>, request: &HttpRequest) -> Result<(), String> {
    let metrics = state.metrics();
    if !content_type_is_json(&request.headers) {
        return write_raw(
            stream,
            metrics,
            415,
            "Unsupported Media Type",
            "application/json",
            br#"{"error":"Content-Type must be application/json"}"#,
            &[],
        );
    }
    let parsed: Json = match serde_json::from_slice(&request.body) {
        Ok(value) => value,
        Err(_) => {
            let body = json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": {"code": -32700, "message": "Parse error"}
            })
            .to_string();
            return write_raw(
                stream,
                metrics,
                200,
                "OK",
                "application/json",
                body.as_bytes(),
                &[],
            );
        }
    };

    prune_sessions(state);
    let session_header = header_value(&request.headers, "mcp-session-id");
    let (session, session_id, is_new) = match resolve_session(state, session_header.as_deref(), &parsed) {
        Ok(SessionLookup::Ready(resolved)) => resolved,
        Ok(SessionLookup::Unknown) => {
            return write_raw(
                stream,
                metrics,
                404,
                "Not Found",
                "application/json",
                br#"{"error":"unknown or expired Mcp-Session-Id"}"#,
                &[],
            );
        }
        Err(message) => {
            let body = json!({"error": message}).to_string();
            return write_raw(
                stream,
                metrics,
                503,
                "Service Unavailable",
                "application/json",
                body.as_bytes(),
                &[],
            );
        }
    };
    touch_session(&session);

    let messages = match &parsed {
        Json::Array(items) => items.clone(),
        other => vec![other.clone()],
    };
    if messages.is_empty() {
        return write_raw(
            stream,
            metrics,
            400,
            "Bad Request",
            "application/json",
            br#"{"error":"empty JSON-RPC batch"}"#,
            &[],
        );
    }

    let mut responses = Vec::new();
    for message in messages {
        if let Some(response) = dispatch_message(state, &session, &session_id, message) {
            responses.push(response);
        }
    }

    if responses.is_empty() {
        let mut extra = Vec::new();
        if is_new {
            extra.push(("Mcp-Session-Id", session_id));
        }
        return write_response(
            stream,
            metrics,
            202,
            "Accepted",
            "application/json",
            b"",
            &extra,
        );
    }

    let body = if responses.len() == 1 && !parsed.is_array() {
        responses.pop().unwrap().to_string()
    } else {
        Json::Array(responses).to_string()
    };
    let mut extra = Vec::new();
    if is_new {
        extra.push(("Mcp-Session-Id", session_id));
    }
    write_response(
        stream,
        metrics,
        200,
        "OK",
        "application/json",
        body.as_bytes(),
        &extra,
    )
}

fn handle_mcp_delete(stream: &mut TcpStream, state: &Arc<State>, request: &HttpRequest) -> Result<(), String> {
    let metrics = state.metrics();
    let Some(session_id) = header_value(&request.headers, "mcp-session-id") else {
        return write_raw(
            stream,
            metrics,
            400,
            "Bad Request",
            "application/json",
            br#"{"error":"Mcp-Session-Id required"}"#,
            &[],
        );
    };
    let removed = {
        let mut sessions = state.sessions.lock().unwrap();
        sessions.remove(&session_id)
    };
    let Some(session) = removed else {
        return write_raw(
            stream,
            metrics,
            404,
            "Not Found",
            "application/json",
            br#"{"error":"unknown or expired Mcp-Session-Id"}"#,
            &[],
        );
    };
    for control in session.active.lock().unwrap().values() {
        control.cancel();
    }
    write_raw(
        stream,
        metrics,
        200,
        "OK",
        "application/json",
        br#"{"status":"closed"}"#,
        &[],
    )
}

enum SessionLookup {
    Ready((Arc<Session>, String, bool)),
    Unknown,
}

fn resolve_session(
    state: &Arc<State>,
    session_header: Option<&str>,
    parsed: &Json,
) -> Result<SessionLookup, String> {
    let first = match parsed {
        Json::Array(items) => items.first(),
        other => Some(other),
    };
    let is_initialize = first
        .and_then(|m| m.get("method"))
        .and_then(Json::as_str)
        == Some("initialize");

    if let Some(id) = session_header {
        let sessions = state.sessions.lock().unwrap();
        return Ok(match sessions.get(id) {
            Some(session) => SessionLookup::Ready((session.clone(), id.to_string(), false)),
            None => SessionLookup::Unknown,
        });
    }
    if is_initialize {
        let mut sessions = state.sessions.lock().unwrap();
        if sessions.len() >= MAX_SESSIONS {
            return Err("too many MCP sessions".into());
        }
        let id = new_session_id(&state.session_seq)?;
        let session = Arc::new(Session {
            active: Mutex::new(HashMap::new()),
            last_used: Mutex::new(Instant::now()),
        });
        sessions.insert(id.clone(), session.clone());
        return Ok(SessionLookup::Ready((session, id, true)));
    }
    // Stateless one-shot: allow requests without a session (sidecar/curl).
    let session = Arc::new(Session {
        active: Mutex::new(HashMap::new()),
        last_used: Mutex::new(Instant::now()),
    });
    Ok(SessionLookup::Ready((session, String::new(), false)))
}

fn dispatch_message(
    state: &Arc<State>,
    session: &Session,
    session_id: &str,
    message: Json,
) -> Option<Json> {
    let meta = RequestMeta {
        transport: Transport::Http,
        session_id: if session_id.is_empty() {
            None
        } else {
            Some(session_id.to_string())
        },
    };
    let method = message.get("method").and_then(Json::as_str).unwrap_or("");
    if method == "notifications/cancelled" && message.get("id").is_none() {
        if let Some(id) = message.pointer("/params/requestId") {
            let key = request_id_key(id);
            if let Some(control) = session.active.lock().unwrap().get(&key) {
                control.cancel();
            }
        }
        return None;
    }
    if message.get("id").is_none() {
        let _ = handle_with_meta(
            &message,
            &state.config,
            &RequestControl::default(),
            &meta,
        );
        return None;
    }
    if method != "tools/call" {
        return handle_with_meta(
            &message,
            &state.config,
            &RequestControl::default(),
            &meta,
        );
    }

    let id = request_id_key(&message["id"]);
    let control = RequestControl::default();
    let rejected = {
        let mut requests = session.active.lock().unwrap();
        if requests.contains_key(&id) {
            Some("duplicate active request id")
        } else if requests.len() >= 16 {
            Some("maximum 16 in-flight tool requests; retry explicitly")
        } else {
            requests.insert(id.clone(), control.clone());
            None
        }
    };
    if let Some(reason) = rejected {
        return Some(json!({
            "jsonrpc": "2.0",
            "id": message["id"],
            "error": {"code": -32000, "message": reason}
        }));
    }

    let read = message
        .pointer("/params/name")
        .and_then(Json::as_str)
        .is_some_and(|name| {
            state
                .config
                .upstreams
                .iter()
                .any(|u| u.tools.iter().any(|t| t.name == name && t.effect <= weave::Effect::Read))
                || state
                    .config
                    .tools
                    .iter()
                    .any(|t| t.name == name && t.effect <= weave::Effect::Read)
        });
    let response = {
        if read {
            let _guard = state.gate.read().unwrap();
            handle_with_meta(&message, &state.config, &control, &meta)
        } else {
            let _guard = state.gate.write().unwrap();
            handle_with_meta(&message, &state.config, &control, &meta)
        }
    };
    session.active.lock().unwrap().remove(&id);
    response
}

fn prune_sessions(state: &State) {
    let mut sessions = state.sessions.lock().unwrap();
    let now = Instant::now();
    sessions.retain(|_, session| {
        let last = *session.last_used.lock().unwrap();
        if now.duration_since(last) > SESSION_IDLE {
            for control in session.active.lock().unwrap().values() {
                control.cancel();
            }
            false
        } else {
            true
        }
    });
}

fn touch_session(session: &Session) {
    *session.last_used.lock().unwrap() = Instant::now();
}

/// Fill `buf` with cryptographically secure OS randomness.
///
/// Fail closed on every platform: never fall back to timestamps, counters, or
/// silently leaving the buffer as zeros when the OS RNG is unavailable.
fn fill_os_random(buf: &mut [u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        let mut file = std::fs::File::open("/dev/urandom")
            .map_err(|err| format!("open /dev/urandom: {err}"))?;
        file.read_exact(buf)
            .map_err(|err| format!("read /dev/urandom: {err}"))?;
        Ok(())
    }
    #[cfg(windows)]
    {
        // RtlGenRandom / SystemFunction036 — CryptGenRandom wrapper present on
        // all supported Windows versions; no extra crate dependency.
        #[link(name = "advapi32")]
        unsafe extern "system" {
            #[link_name = "SystemFunction036"]
            fn RtlGenRandom(buffer: *mut u8, length: u32) -> u8;
        }
        if buf.len() > u32::MAX as usize {
            return Err("random buffer too large".into());
        }
        // SAFETY: buffer is a valid mutable slice; length matches buf.len().
        let ok = unsafe { RtlGenRandom(buf.as_mut_ptr(), buf.len() as u32) };
        if ok == 0 {
            return Err("RtlGenRandom failed".into());
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = buf;
        Err("secure OS randomness is unavailable on this platform".into())
    }
}

fn new_session_id(seq: &AtomicU64) -> Result<String, String> {
    let n = seq.fetch_add(1, Ordering::SeqCst);
    let mut bytes = [0u8; 16];
    fill_os_random(&mut bytes)?;
    Ok(format!(
        "wmcp-{}-{:016x}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>(),
        n
    ))
}

fn is_loopback(addr: &SocketAddr) -> bool {
    match addr {
        SocketAddr::V4(v4) => v4.ip().is_loopback(),
        SocketAddr::V6(v6) => v6.ip().is_loopback(),
    }
}

/// `GET /healthz` and `GET /readyz` are never rate-limited so kubelet probes
/// stay healthy during `/mcp` traffic spikes. `path` is already stripped of
/// any query string by the request-line parser.
fn probe_path_exempt(method: &str, path: &str) -> bool {
    matches!((method, path), ("GET", "/healthz") | ("GET", "/readyz"))
}

/// Constant-time equality for bearer tokens (length mismatch still compared
/// against the expected token to avoid short-circuit leaks on content).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    let max = a.len().max(b.len());
    for i in 0..max {
        let x = *a.get(i).unwrap_or(&0);
        let y = *b.get(i).unwrap_or(&0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

fn bearer_authorized(headers: &[(String, String)], expected: &str) -> bool {
    let Some(value) = header_value(headers, "authorization") else {
        return false;
    };
    let Some(token) = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))
    else {
        return false;
    };
    constant_time_eq(token.as_bytes(), expected.as_bytes())
}

fn content_type_is_json(headers: &[(String, String)]) -> bool {
    header_value(headers, "content-type")
        .map(|value| {
            let media = value.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
            media == "application/json"
        })
        .unwrap_or(false)
}

fn header_value(headers: &[(String, String)], name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim().to_string())
}

struct HttpRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

enum ReadError {
    PayloadTooLarge,
    UriTooLong,
    HeaderTooLarge,
    NotImplemented(String),
    BadRequest(String),
    Timeout,
    Io(String),
    /// Rate limited after the request line; headers/body were not read.
    RateLimited { retry_after_secs: u64 },
}

fn read_http_request<F>(
    stream: &mut TcpStream,
    max_body: usize,
    header_deadline: &Deadline,
    request_deadline: &Deadline,
    rate_check: F,
) -> Result<HttpRequest, ReadError>
where
    F: FnOnce(&str, &str) -> Result<(), u64>,
{
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| ReadError::Io(e.to_string()))?);
    let request_line =
        read_line_limited(&mut reader, stream, header_deadline, MAX_LINE_BYTES, true)?;
    if request_line.is_empty() {
        return Err(ReadError::Io("empty request".into()));
    }
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| ReadError::BadRequest("malformed request line".into()))?
        .to_string();
    let target = parts
        .next()
        .ok_or_else(|| ReadError::BadRequest("malformed request line".into()))?
        .to_string();
    let path = target
        .split('?')
        .next()
        .unwrap_or(target.as_str())
        .to_string();

    // Fail closed on rate limit before touching headers or the body.
    if let Err(retry_after_secs) = rate_check(&method, &path) {
        return Err(ReadError::RateLimited { retry_after_secs });
    }

    let mut headers = Vec::new();
    let mut header_bytes = 0usize;
    let mut content_length = None::<usize>;
    let mut transfer_encoding = None::<String>;
    let mut saw_origin = false;
    let mut saw_authorization = false;
    let mut saw_session_id = false;
    loop {
        let line =
            read_line_limited(&mut reader, stream, header_deadline, MAX_LINE_BYTES, false)?;
        header_bytes = header_bytes.saturating_add(line.len().saturating_add(2)); // approx CRLF
        if header_bytes > MAX_HEADER_BYTES {
            return Err(ReadError::HeaderTooLarge);
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        let Some((name, value)) = trimmed.split_once(':') else {
            return Err(ReadError::BadRequest("malformed header".into()));
        };
        let name = name.trim().to_string();
        let value = value.trim().to_string();
        if name.eq_ignore_ascii_case("content-length") {
            if content_length.is_some() {
                return Err(ReadError::BadRequest("duplicate Content-Length".into()));
            }
            content_length = Some(
                value
                    .parse::<usize>()
                    .map_err(|_| ReadError::BadRequest("bad Content-Length".into()))?,
            );
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            if transfer_encoding.is_some() {
                return Err(ReadError::BadRequest("duplicate Transfer-Encoding".into()));
            }
            transfer_encoding = Some(value.to_ascii_lowercase());
        } else if name.eq_ignore_ascii_case("origin") {
            if saw_origin {
                return Err(ReadError::BadRequest("duplicate Origin".into()));
            }
            saw_origin = true;
        } else if name.eq_ignore_ascii_case("authorization") {
            if saw_authorization {
                return Err(ReadError::BadRequest("duplicate Authorization".into()));
            }
            saw_authorization = true;
        } else if name.eq_ignore_ascii_case("mcp-session-id") {
            // Closely related: first-match session routing must not silently
            // prefer one of two conflicting session ids.
            if saw_session_id {
                return Err(ReadError::BadRequest("duplicate Mcp-Session-Id".into()));
            }
            saw_session_id = true;
        }
        headers.push((name, value));
    }

    let body = if let Some(te) = transfer_encoding.as_deref() {
        if content_length.is_some() {
            return Err(ReadError::BadRequest(
                "Content-Length and Transfer-Encoding are mutually exclusive".into(),
            ));
        }
        let encodings: Vec<&str> = te.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
        if encodings != ["chunked"] {
            return Err(ReadError::NotImplemented(format!(
                "unsupported Transfer-Encoding `{te}`"
            )));
        }
        read_chunked_body(&mut reader, stream, request_deadline, max_body)?
    } else {
        let len = content_length.unwrap_or(0);
        if len > max_body {
            // Close immediately without draining.
            return Err(ReadError::PayloadTooLarge);
        }
        let mut body = vec![0u8; len];
        if len > 0 {
            read_exact_deadline(&mut reader, stream, request_deadline, &mut body)?;
        }
        body
    };

    Ok(HttpRequest {
        method,
        path,
        headers,
        body,
    })
}

fn line_too_long(is_request_line: bool) -> ReadError {
    if is_request_line {
        ReadError::UriTooLong
    } else {
        ReadError::HeaderTooLarge
    }
}

/// Read one HTTP line under a wall-clock deadline.
///
/// Unlike `BufRead::read_line`, this re-checks [`Deadline`] before every
/// `fill_buf` / consume step so a slowloris client dripping one byte at a
/// time cannot reset the OS socket timeout past the overall budget.
fn read_line_limited(
    reader: &mut BufReader<TcpStream>,
    stream: &mut TcpStream,
    deadline: &Deadline,
    max_bytes: usize,
    is_request_line: bool,
) -> Result<String, ReadError> {
    let mut line = Vec::new();
    loop {
        // Hard wall-clock check before any blocking read.
        deadline.remaining()?;
        deadline.apply_read_timeout(stream)?;
        let available = match reader.fill_buf() {
            Ok(buf) => buf,
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut =>
            {
                return Err(ReadError::Timeout);
            }
            // SIGHUP (and other signals) can surface as EINTR on worker reads;
            // retry so an in-flight request body is never dropped.
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(ReadError::Io(err.to_string())),
        };
        if available.is_empty() {
            return Err(ReadError::Io("connection closed".into()));
        }
        // Allow one extra byte so a line longer than `max_bytes` is detected.
        let room = (max_bytes + 1).saturating_sub(line.len());
        if room == 0 {
            return Err(line_too_long(is_request_line));
        }
        let take = available.len().min(room);
        if let Some(newline) = available[..take].iter().position(|&b| b == b'\n') {
            line.extend_from_slice(&available[..=newline]);
            reader.consume(newline + 1);
            break;
        }
        line.extend_from_slice(&available[..take]);
        reader.consume(take);
        if line.len() > max_bytes {
            return Err(line_too_long(is_request_line));
        }
    }
    if line.len() > max_bytes {
        return Err(line_too_long(is_request_line));
    }
    String::from_utf8(line).map_err(|err| ReadError::BadRequest(format!("request line is not UTF-8: {err}")))
}

fn read_exact_deadline(
    reader: &mut BufReader<TcpStream>,
    stream: &mut TcpStream,
    deadline: &Deadline,
    buf: &mut [u8],
) -> Result<(), ReadError> {
    let mut filled = 0;
    while filled < buf.len() {
        // Re-check wall clock so slow drips cannot outrun the budget.
        deadline.remaining()?;
        deadline.apply_read_timeout(stream)?;
        match reader.read(&mut buf[filled..]) {
            Ok(0) => return Err(ReadError::Io("truncated body".into())),
            Ok(n) => filled += n,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock || err.kind() == std::io::ErrorKind::TimedOut => {
                return Err(ReadError::Timeout);
            }
            // SIGHUP (and other signals) can surface as EINTR on worker reads;
            // retry so an in-flight request body is never dropped.
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(ReadError::Io(err.to_string())),
        }
    }
    Ok(())
}

fn read_chunked_body(
    reader: &mut BufReader<TcpStream>,
    stream: &mut TcpStream,
    deadline: &Deadline,
    max_body: usize,
) -> Result<Vec<u8>, ReadError> {
    let mut body = Vec::new();
    loop {
        let size_line = read_line_limited(reader, stream, deadline, MAX_LINE_BYTES, false)?;
        let size_text = size_line.trim_end_matches(['\r', '\n']);
        let size_hex = size_text.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| ReadError::BadRequest("bad chunk size".into()))?;
        if size == 0 {
            // Consume trailers until empty line.
            loop {
                let trailer = read_line_limited(reader, stream, deadline, MAX_LINE_BYTES, false)?;
                if trailer.trim_end_matches(['\r', '\n']).is_empty() {
                    break;
                }
            }
            break;
        }
        if body.len().saturating_add(size) > max_body {
            return Err(ReadError::PayloadTooLarge);
        }
        let mut chunk = vec![0u8; size];
        read_exact_deadline(reader, stream, deadline, &mut chunk)?;
        body.extend_from_slice(&chunk);
        // Chunk data is followed by CRLF.
        let mut crlf = [0u8; 2];
        read_exact_deadline(reader, stream, deadline, &mut crlf)?;
        if &crlf != b"\r\n" {
            return Err(ReadError::BadRequest("chunk missing CRLF".into()));
        }
    }
    Ok(body)
}

fn write_raw(
    stream: &mut TcpStream,
    metrics: Option<&Metrics>,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    extra_headers: &[(&str, String)],
) -> Result<(), String> {
    write_response(stream, metrics, status, reason, content_type, body, extra_headers)
}

/// Accept-loop rejection for global / per-IP connection caps.
///
/// Uses a short write timeout and ignores `WouldBlock` / timeout / other write
/// errors so a malicious client with a tiny TCP receive window cannot stall
/// the accept thread. Increments `weave_mcp_http_connections_rejected_total`
/// (and the usual `5xx` status class) when metrics are enabled.
fn reject_connection_cap(stream: &mut TcpStream, metrics: Option<&Metrics>) {
    if let Some(m) = metrics {
        m.record_connection_rejected();
        m.record_http_status(503);
    }
    let body = r#"{"error":"too many concurrent connections"}"#;
    let response = format!(
        "HTTP/1.1 503 Service Unavailable\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Retry-After: 1\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.set_write_timeout(Some(REJECT_WRITE_TIMEOUT));
    let _ = stream.set_read_timeout(Some(REJECT_WRITE_TIMEOUT));
    // Queue headers and body together. A separate body write can be delayed
    // until after close when the rejected client's request is still unread.
    let _ = stream.write_all(response.as_bytes());
}

fn write_response(
    stream: &mut TcpStream,
    metrics: Option<&Metrics>,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    extra_headers: &[(&str, String)],
) -> Result<(), String> {
    if let Some(metrics) = metrics {
        metrics.record_http_status(status);
    }
    let mut out = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        if value.is_empty() {
            continue;
        }
        out.push_str(name);
        out.push_str(": ");
        out.push_str(value);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    stream.write_all(out.as_bytes()).map_err(|e| e.to_string())?;
    if !body.is_empty() {
        stream.write_all(body).map_err(|e| e.to_string())?;
    }
    stream.flush().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_rejects_mismatches() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"Secret"));
        assert!(!constant_time_eq(b"secret", b"secre"));
        assert!(!constant_time_eq(b"secret", b"secret!"));
    }

    fn base_opts() -> HttpOptions {
        HttpOptions {
            bind: "127.0.0.1:0".parse().unwrap(),
            bearer_token: None,
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            allow_unauthenticated_non_loopback: false,
            allowed_origins: Vec::new(),
            request_timeout: REQUEST_DEADLINE,
            header_timeout: DEFAULT_HEADER_TIMEOUT,
            metrics_enabled: false,
            shutdown_grace_secs: DEFAULT_SHUTDOWN_GRACE_SECS,
            rate_limit_rps: None,
            rate_limit_burst: None,
            max_connections_per_ip: None,
        }
    }

    #[test]
    fn header_timeout_must_be_positive_and_within_request_timeout() {
        let zero = HttpOptions {
            header_timeout: Duration::ZERO,
            ..base_opts()
        };
        assert!(zero.validate().unwrap_err().contains("header_timeout"));
        let too_long = HttpOptions {
            header_timeout: REQUEST_DEADLINE + Duration::from_secs(1),
            ..base_opts()
        };
        assert!(too_long
            .validate()
            .unwrap_err()
            .contains("header_timeout must be <= request_timeout"));
        let ok = HttpOptions {
            header_timeout: DEFAULT_HEADER_TIMEOUT,
            request_timeout: REQUEST_DEADLINE,
            ..base_opts()
        };
        assert!(ok.validate().is_ok());
        let equal = HttpOptions {
            header_timeout: Duration::from_millis(300),
            request_timeout: Duration::from_millis(300),
            ..base_opts()
        };
        assert!(equal.validate().is_ok());
    }

    #[test]
    fn session_ids_use_os_randomness_and_are_unique() {
        let seq = AtomicU64::new(0);
        let mut ids = std::collections::HashSet::new();
        let mut random_hex_parts = Vec::new();
        for _ in 0..64 {
            let id = new_session_id(&seq).expect("OS RNG must succeed");
            assert!(id.starts_with("wmcp-"), "{id}");
            let rest = id.strip_prefix("wmcp-").unwrap();
            let (hex, counter) = rest.split_once('-').expect("wmcp-<hex>-<counter>");
            assert_eq!(hex.len(), 32, "{id}");
            assert!(hex.chars().all(|c| c.is_ascii_hexdigit()), "{id}");
            assert_eq!(counter.len(), 16, "{id}");
            assert!(ids.insert(id.clone()), "duplicate session id {id}");
            random_hex_parts.push(hex.to_string());
        }
        // Timestamp/counter fallbacks and ignored /dev/urandom errors produce
        // all-zero entropy; OS RNG must not.
        assert!(
            random_hex_parts.iter().any(|h| h != &"0".repeat(32)),
            "session id entropy was all zeros"
        );
        assert!(
            random_hex_parts
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                > 1,
            "session id entropy was not unique across samples"
        );
    }

    #[test]
    fn fill_os_random_writes_non_zero_bytes() {
        let mut buf = [0u8; 32];
        fill_os_random(&mut buf).expect("OS RNG must succeed");
        assert!(buf.iter().any(|&b| b != 0), "RNG left buffer all zeros");
    }

    #[test]
    fn non_loopback_without_token_is_rejected() {
        let opts = HttpOptions {
            bind: "0.0.0.0:8080".parse().unwrap(),
            ..base_opts()
        };
        let err = opts.validate().unwrap_err();
        assert!(err.contains("bearer token"), "{err}");
        let allowed = HttpOptions {
            allow_unauthenticated_non_loopback: true,
            ..opts
        };
        assert!(allowed.validate().is_ok());
    }

    #[test]
    fn loopback_without_token_is_allowed() {
        assert!(base_opts().validate().is_ok());
    }

    #[test]
    fn shutdown_grace_secs_must_be_in_range() {
        let base = HttpOptions {
            shutdown_grace_secs: 0,
            ..base_opts()
        };
        assert!(base.validate().unwrap_err().contains("shutdown-grace-secs"));
        let too_large = HttpOptions {
            shutdown_grace_secs: MAX_SHUTDOWN_GRACE_SECS + 1,
            ..base.clone()
        };
        assert!(too_large.validate().unwrap_err().contains("shutdown-grace-secs"));
        let ok = HttpOptions {
            shutdown_grace_secs: MAX_SHUTDOWN_GRACE_SECS,
            ..base
        };
        assert!(ok.validate().is_ok());
    }

    #[test]
    fn rate_limit_burst_requires_rps() {
        let opts = HttpOptions {
            rate_limit_burst: Some(10),
            rate_limit_rps: None,
            ..base_opts()
        };
        let err = opts.validate().unwrap_err();
        assert!(err.contains("--rate-limit-burst requires --rate-limit-rps"), "{err}");
    }

    #[test]
    fn rate_limit_bounds_reject_zero_and_overflow() {
        let zero_rps = HttpOptions {
            rate_limit_rps: Some(0),
            ..base_opts()
        };
        assert!(zero_rps.validate().unwrap_err().contains("rate-limit-rps"));
        let big_rps = HttpOptions {
            rate_limit_rps: Some(MAX_RATE_LIMIT_RPS + 1),
            ..base_opts()
        };
        assert!(big_rps.validate().unwrap_err().contains("rate-limit-rps"));
        let zero_burst = HttpOptions {
            rate_limit_rps: Some(10),
            rate_limit_burst: Some(0),
            ..base_opts()
        };
        assert!(zero_burst.validate().unwrap_err().contains("rate-limit-burst"));
        let big_burst = HttpOptions {
            rate_limit_rps: Some(10),
            rate_limit_burst: Some(MAX_RATE_LIMIT_BURST + 1),
            ..base_opts()
        };
        assert!(big_burst.validate().unwrap_err().contains("rate-limit-burst"));
        let ok = HttpOptions {
            rate_limit_rps: Some(10),
            rate_limit_burst: Some(20),
            ..base_opts()
        };
        assert!(ok.validate().is_ok());
        assert_eq!(ok.rate_limit_config(), Some((10, 20)));
        let default_burst = HttpOptions {
            rate_limit_rps: Some(7),
            rate_limit_burst: None,
            ..base_opts()
        };
        assert!(default_burst.validate().is_ok());
        assert_eq!(default_burst.rate_limit_config(), Some((7, 7)));
    }

    #[test]
    fn probe_paths_are_rate_limit_exempt() {
        assert!(probe_path_exempt("GET", "/healthz"));
        assert!(probe_path_exempt("GET", "/readyz"));
        assert!(!probe_path_exempt("POST", "/healthz"));
        assert!(!probe_path_exempt("GET", "/mcp"));
        assert!(!probe_path_exempt("GET", "/metrics"));
    }

    #[test]
    fn max_connections_per_ip_bounds_reject_zero_and_overflow() {
        let zero = HttpOptions {
            max_connections_per_ip: Some(0),
            ..base_opts()
        };
        assert!(zero
            .validate()
            .unwrap_err()
            .contains("max-connections-per-ip"));
        let big = HttpOptions {
            max_connections_per_ip: Some(MAX_CONCURRENT_CONNECTIONS + 1),
            ..base_opts()
        };
        assert!(big
            .validate()
            .unwrap_err()
            .contains("max-connections-per-ip"));
        let ok = HttpOptions {
            max_connections_per_ip: Some(MAX_CONCURRENT_CONNECTIONS),
            ..base_opts()
        };
        assert!(ok.validate().is_ok());
        let one = HttpOptions {
            max_connections_per_ip: Some(1),
            ..base_opts()
        };
        assert!(one.validate().is_ok());
    }

    #[test]
    fn origin_allows_loopback_and_configured() {
        assert!(origin_is_allowed("http://localhost:1234", &[]));
        assert!(origin_is_allowed("https://127.0.0.1", &[]));
        assert!(origin_is_allowed("http://[::1]:8080", &[]));
        assert!(!origin_is_allowed("http://evil.example", &[]));
        assert!(origin_is_allowed(
            "https://app.example",
            &["https://app.example".into()]
        ));
        assert!(!origin_is_allowed("http://app.example", &["https://app.example".into()]));
    }
}
