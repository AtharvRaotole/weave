//! MCP Streamable HTTP transport for `weave-mcp`.
//!
//! Default mode remains stdio. This module serves:
//! - `POST /mcp` — JSON-RPC requests/notifications (same dispatch as stdio)
//! - `DELETE /mcp` — close an `Mcp-Session-Id`
//! - `GET /healthz` — liveness probe
//!
//! Security defaults are fail-closed: non-loopback binds require a bearer
//! token unless `--allow-unauthenticated-non-loopback` is set.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};

use crate::{handle_with_control, request_id_key, RequestControl, ServerConfig};

/// Default HTTP body budget (1 MiB).
pub const DEFAULT_MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_SESSIONS: usize = 1024;
const SESSION_IDLE: Duration = Duration::from_secs(30 * 60);

/// Options for the Streamable HTTP listener.
#[derive(Clone, Debug)]
pub struct HttpOptions {
    pub bind: SocketAddr,
    pub bearer_token: Option<String>,
    pub max_body_bytes: usize,
    pub allow_unauthenticated_non_loopback: bool,
}

impl HttpOptions {
    pub fn validate(&self) -> Result<(), String> {
        if self.max_body_bytes == 0 {
            return Err("--max-body-bytes must be > 0".into());
        }
        if !is_loopback(&self.bind)
            && self.bearer_token.is_none()
            && !self.allow_unauthenticated_non_loopback
        {
            return Err(format!(
                "refusing to bind non-loopback address {} without a bearer token; \
                 set --bearer-token / WEAVE_MCP_TOKEN, or pass \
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
}

/// Running HTTP server. Dropping the handle requests shutdown; call
/// [`HttpServer::join`] to wait for the accept loop.
#[derive(Debug)]
pub struct HttpServer {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    join: Option<JoinHandle<Result<(), String>>>,
}

impl HttpServer {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Signal the accept loop to stop. Idempotent.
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

    /// Shutdown and wait for the accept thread.
    pub fn shutdown_and_join(self) -> Result<(), String> {
        self.shutdown();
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
    let state = Arc::new(State {
        config,
        opts,
        sessions: Mutex::new(HashMap::new()),
        gate: RwLock::new(()),
        session_seq: AtomicU64::new(1),
    });
    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_flag = shutdown.clone();
    let join = thread::spawn(move || accept_loop(listener, state, shutdown_flag));
    Ok(HttpServer {
        addr,
        shutdown,
        join: Some(join),
    })
}

struct State {
    config: ServerConfig,
    opts: HttpOptions,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    gate: RwLock<()>,
    session_seq: AtomicU64,
}

struct Session {
    active: Mutex<HashMap<String, RequestControl>>,
    last_used: Mutex<Instant>,
}

fn accept_loop(listener: TcpListener, state: Arc<State>, shutdown: Arc<AtomicBool>) -> Result<(), String> {
    listener
        .set_nonblocking(true)
        .map_err(|err| format!("listener: {err}"))?;
    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                let state = state.clone();
                let shutdown = shutdown.clone();
                thread::spawn(move || {
                    if shutdown.load(Ordering::SeqCst) {
                        return;
                    }
                    if let Err(err) = handle_connection(stream, &state) {
                        eprintln!("weave-mcp http: {err}");
                    }
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                return Err(format!("accept: {err}"));
            }
        }
    }
    Ok(())
}

fn handle_connection(mut stream: TcpStream, state: &Arc<State>) -> Result<(), String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .map_err(|err| err.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(60)))
        .map_err(|err| err.to_string())?;
    let request = match read_http_request(&mut stream, state.opts.max_body_bytes) {
        Ok(req) => req,
        Err(ReadError::PayloadTooLarge) => {
            return write_raw(&mut stream, 413, "Payload Too Large", "application/json", br#"{"error":"payload too large"}"#);
        }
        Err(ReadError::BadRequest(msg)) => {
            let body = json!({"error": msg}).to_string();
            return write_raw(&mut stream, 400, "Bad Request", "application/json", body.as_bytes());
        }
        Err(ReadError::Io(err)) => return Err(err),
    };

    if let Some(token) = &state.opts.bearer_token {
        if !bearer_authorized(&request.headers, token) {
            return write_raw(
                &mut stream,
                401,
                "Unauthorized",
                "application/json",
                br#"{"error":"unauthorized"}"#,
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
            write_raw(&mut stream, 200, "OK", "application/json", body.as_bytes())
        }
        ("POST", "/mcp") => handle_mcp_post(&mut stream, state, &request),
        ("DELETE", "/mcp") => handle_mcp_delete(&mut stream, state, &request),
        _ => write_raw(
            &mut stream,
            404,
            "Not Found",
            "application/json",
            br#"{"error":"not found"}"#,
        ),
    }
}

fn handle_mcp_post(stream: &mut TcpStream, state: &Arc<State>, request: &HttpRequest) -> Result<(), String> {
    if !content_type_is_json(&request.headers) {
        return write_raw(
            stream,
            415,
            "Unsupported Media Type",
            "application/json",
            br#"{"error":"Content-Type must be application/json"}"#,
        );
    }
    let parsed: Json = match serde_json::from_slice(&request.body) {
        Ok(value) => value,
        Err(_) => {
            // JSON-RPC parse error for a single request-shaped body.
            let body = json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": {"code": -32700, "message": "Parse error"}
            })
            .to_string();
            return write_raw(stream, 200, "OK", "application/json", body.as_bytes());
        }
    };

    prune_sessions(state);
    let session_header = header_value(&request.headers, "mcp-session-id");
    let (session, session_id, is_new) = match resolve_session(state, session_header.as_deref(), &parsed) {
        Ok(Some(resolved)) => resolved,
        Ok(None) => {
            return write_raw(
                stream,
                400,
                "Bad Request",
                "application/json",
                br#"{"error":"missing or unknown Mcp-Session-Id"}"#,
            );
        }
        Err(message) => {
            let body = json!({"error": message}).to_string();
            return write_raw(stream, 503, "Service Unavailable", "application/json", body.as_bytes());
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
            400,
            "Bad Request",
            "application/json",
            br#"{"error":"empty JSON-RPC batch"}"#,
        );
    }

    let mut responses = Vec::new();
    for message in messages {
        if let Some(response) = dispatch_message(state, &session, message) {
            responses.push(response);
        }
    }

    if responses.is_empty() {
        // Notifications only.
        let mut extra = Vec::new();
        if is_new {
            extra.push(("Mcp-Session-Id", session_id));
        }
        return write_response(stream, 202, "Accepted", "application/json", b"", &extra);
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
    write_response(stream, 200, "OK", "application/json", body.as_bytes(), &extra)
}

fn handle_mcp_delete(stream: &mut TcpStream, state: &Arc<State>, request: &HttpRequest) -> Result<(), String> {
    let Some(session_id) = header_value(&request.headers, "mcp-session-id") else {
        return write_raw(
            stream,
            400,
            "Bad Request",
            "application/json",
            br#"{"error":"Mcp-Session-Id required"}"#,
        );
    };
    let removed = {
        let mut sessions = state.sessions.lock().unwrap();
        sessions.remove(&session_id)
    };
    if let Some(session) = removed {
        for control in session.active.lock().unwrap().values() {
            control.cancel();
        }
    }
    write_raw(stream, 200, "OK", "application/json", br#"{"status":"closed"}"#)
}

fn resolve_session(
    state: &Arc<State>,
    session_header: Option<&str>,
    parsed: &Json,
) -> Result<Option<(Arc<Session>, String, bool)>, String> {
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
        return Ok(sessions.get(id).map(|s| (s.clone(), id.to_string(), false)));
    }
    if is_initialize {
        let mut sessions = state.sessions.lock().unwrap();
        if sessions.len() >= MAX_SESSIONS {
            return Err("too many MCP sessions".into());
        }
        let id = new_session_id(&state.session_seq);
        let session = Arc::new(Session {
            active: Mutex::new(HashMap::new()),
            last_used: Mutex::new(Instant::now()),
        });
        sessions.insert(id.clone(), session.clone());
        return Ok(Some((session, id, true)));
    }
    // Stateless one-shot: allow requests without a session (sidecar/curl).
    let session = Arc::new(Session {
        active: Mutex::new(HashMap::new()),
        last_used: Mutex::new(Instant::now()),
    });
    Ok(Some((session, String::new(), false)))
}

fn dispatch_message(state: &Arc<State>, session: &Session, message: Json) -> Option<Json> {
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
        // Other notifications: no response.
        let _ = handle_with_control(&message, &state.config, &RequestControl::default());
        return None;
    }
    if method != "tools/call" {
        return handle_with_control(&message, &state.config, &RequestControl::default());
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
        let result = if read {
            let _guard = state.gate.read().unwrap();
            handle_with_control(&message, &state.config, &control)
        } else {
            let _guard = state.gate.write().unwrap();
            handle_with_control(&message, &state.config, &control)
        };
        result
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

fn new_session_id(seq: &AtomicU64) -> String {
    let n = seq.fetch_add(1, Ordering::SeqCst);
    let mut bytes = [0u8; 16];
    if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
        let _ = file.read_exact(&mut bytes);
    } else {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        bytes[..8].copy_from_slice(&(nanos as u64).to_le_bytes());
        bytes[8..].copy_from_slice(&n.to_le_bytes());
    }
    format!(
        "wmcp-{}-{:016x}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>(),
        n
    )
}

fn is_loopback(addr: &SocketAddr) -> bool {
    match addr {
        SocketAddr::V4(v4) => v4.ip().is_loopback(),
        SocketAddr::V6(v6) => v6.ip().is_loopback(),
    }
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
    BadRequest(String),
    Io(String),
}

fn read_http_request(stream: &mut TcpStream, max_body: usize) -> Result<HttpRequest, ReadError> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| ReadError::Io(e.to_string()))?);
    let mut request_line = String::new();
    reader
        .read_line(&mut request_line)
        .map_err(|e| ReadError::Io(e.to_string()))?;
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

    let mut headers = Vec::new();
    let mut header_bytes = 0usize;
    let mut content_length = None::<usize>;
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| ReadError::Io(e.to_string()))?;
        if n == 0 {
            return Err(ReadError::BadRequest("truncated headers".into()));
        }
        header_bytes = header_bytes.saturating_add(n);
        if header_bytes > MAX_HEADER_BYTES {
            return Err(ReadError::BadRequest("headers too large".into()));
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
            content_length = Some(
                value
                    .parse::<usize>()
                    .map_err(|_| ReadError::BadRequest("bad Content-Length".into()))?,
            );
        }
        headers.push((name, value));
    }

    let len = content_length.unwrap_or(0);
    if len > max_body {
        // Drain a little so the peer can read our 413, but never allocate the
        // claimed length.
        let mut sink = vec![0u8; 4096.min(len)];
        let mut remaining = len;
        while remaining > 0 {
            let chunk = remaining.min(sink.len());
            match reader.read(&mut sink[..chunk]) {
                Ok(0) => break,
                Ok(n) => remaining = remaining.saturating_sub(n),
                Err(_) => break,
            }
        }
        return Err(ReadError::PayloadTooLarge);
    }
    let mut body = vec![0u8; len];
    if len > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|e| ReadError::Io(e.to_string()))?;
    }
    Ok(HttpRequest {
        method,
        path,
        headers,
        body,
    })
}

fn write_raw(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(), String> {
    write_response(stream, status, reason, content_type, body, &[])
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    extra_headers: &[(&str, String)],
) -> Result<(), String> {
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

    #[test]
    fn non_loopback_without_token_is_rejected() {
        let opts = HttpOptions {
            bind: "0.0.0.0:8080".parse().unwrap(),
            bearer_token: None,
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            allow_unauthenticated_non_loopback: false,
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
        let opts = HttpOptions {
            bind: "127.0.0.1:0".parse().unwrap(),
            bearer_token: None,
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            allow_unauthenticated_non_loopback: false,
        };
        assert!(opts.validate().is_ok());
    }
}
