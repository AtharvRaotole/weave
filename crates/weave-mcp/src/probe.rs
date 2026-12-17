//! Built-in zero-dependency HTTP probe for Kubernetes liveness/readiness.
//!
//! `weave-mcp --probe <URL>` performs a bounded HTTP/1.1 GET over
//! [`std::net::TcpStream`] so distroless/slim images do not need `curl`/`wget`
//! and bearer tokens stay out of process `argv`.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// Wall-clock budget for connect, write, and read.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Parsed `http://host:port/path` target (IPv4, IPv6, or hostname).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeTarget {
    /// Host header value (`127.0.0.1:8080` or `[::1]:8080`).
    pub host_header: String,
    /// Address list used for `TcpStream::connect_timeout`.
    pub addrs: Vec<SocketAddr>,
    /// Request path (always starts with `/`).
    pub path: String,
}

/// Parse and validate a probe URL. Fail closed on non-`http://`, missing
/// host/port, CR/LF/control characters, or whitespace (` ` / `\t`).
pub fn parse_probe_url(url: &str) -> Result<ProbeTarget, String> {
    if url.is_empty() {
        return Err("probe URL must not be empty".into());
    }
    if contains_forbidden_url_chars(url) {
        return Err("probe URL contains forbidden characters".into());
    }
    let rest = url
        .strip_prefix("http://")
        .ok_or("probe URL must use http:// scheme")?;
    if rest.is_empty() {
        return Err("probe URL is missing host".into());
    }

    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err("probe URL is missing host".into());
    }
    if path.is_empty() || !path.starts_with('/') {
        return Err("probe URL path must start with /".into());
    }
    if contains_forbidden_url_chars(authority) || contains_forbidden_url_chars(path) {
        return Err("probe URL contains forbidden characters".into());
    }

    let (host, port, host_header) = parse_authority(authority)?;
    let addrs: Vec<SocketAddr> = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|err| format!("probe URL host lookup failed: {err}"))?
        .collect();
    if addrs.is_empty() {
        return Err("probe URL host lookup returned no addresses".into());
    }

    Ok(ProbeTarget {
        host_header,
        addrs,
        path: path.to_string(),
    })
}

/// Validate a bearer token for the Authorization header. Fail closed on
/// CR/LF/control characters so header injection via env vars is impossible.
/// Errors never echo the token.
pub fn validate_probe_bearer_token(token: &str) -> Result<(), String> {
    if token.is_empty() {
        return Err("probe bearer token must not be empty".into());
    }
    if token.chars().any(|c| c == '\r' || c == '\n' || c.is_control()) {
        return Err("probe bearer token contains forbidden control characters".into());
    }
    Ok(())
}

/// Perform `GET path` and succeed only when the status line is HTTP `200`.
///
/// Enforces an overall [`PROBE_TIMEOUT`] wall-clock deadline across connect,
/// write, and the read loop so a slow-drip peer cannot stall past 5 seconds.
pub fn run_probe(url: &str, bearer_token: Option<&str>) -> Result<(), String> {
    let target = parse_probe_url(url)?;
    if let Some(token) = bearer_token {
        validate_probe_bearer_token(token)?;
    }

    let deadline = Instant::now()
        .checked_add(PROBE_TIMEOUT)
        .ok_or("probe deadline overflow")?;

    let mut last_err = String::from("probe connect failed");
    let mut stream = None;
    for addr in &target.addrs {
        let connect_budget = remaining_until(deadline)?;
        match TcpStream::connect_timeout(addr, connect_budget) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(err) => last_err = format!("probe connect failed: {err}"),
        }
    }
    let mut stream = stream.ok_or(last_err)?;

    let write_budget = remaining_until(deadline)?;
    stream
        .set_write_timeout(Some(write_budget))
        .map_err(|err| format!("probe set write timeout: {err}"))?;

    let mut req = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        target.path, target.host_header
    );
    if let Some(token) = bearer_token {
        // Token is never logged; only placed on the wire after validation.
        req.push_str("Authorization: Bearer ");
        req.push_str(token);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .map_err(|err| format!("probe write failed: {err}"))?;
    stream
        .flush()
        .map_err(|err| format!("probe flush failed: {err}"))?;

    let mut raw = Vec::with_capacity(1024);
    let mut buf = [0u8; 512];
    loop {
        let remaining = remaining_until(deadline)?;
        stream
            .set_read_timeout(Some(remaining))
            .map_err(|err| format!("probe set read timeout: {err}"))?;
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                // Status line is enough; stop once headers start or we have a line.
                if raw.windows(2).any(|w| w == b"\r\n") || raw.len() >= 8 * 1024 {
                    break;
                }
            }
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut =>
            {
                return Err("probe read timed out".into());
            }
            Err(err) => return Err(format!("probe read failed: {err}")),
        }
    }

    let text = String::from_utf8_lossy(&raw);
    let status_line = text.lines().next().unwrap_or("").trim_end_matches('\r');
    if status_line.is_empty() {
        return Err("probe received empty response".into());
    }
    let status = parse_status_code(status_line)
        .ok_or_else(|| format!("probe bad status line: {status_line}"))?;
    if status == 200 {
        Ok(())
    } else {
        Err(format!("probe HTTP status {status}"))
    }
}

fn remaining_until(deadline: Instant) -> Result<Duration, String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err("probe timed out".into());
    }
    Ok(remaining)
}

fn contains_forbidden_url_chars(s: &str) -> bool {
    s.chars()
        .any(|c| c == '\r' || c == '\n' || c == ' ' || c == '\t' || c.is_control())
}

fn parse_authority(authority: &str) -> Result<(String, u16, String), String> {
    if authority.starts_with('[') {
        let end = authority
            .find(']')
            .ok_or("probe URL has malformed IPv6 host")?;
        let host = &authority[1..end];
        if host.is_empty() {
            return Err("probe URL is missing host".into());
        }
        let after = &authority[end + 1..];
        let port_str = after
            .strip_prefix(':')
            .ok_or("probe URL is missing port")?;
        if port_str.is_empty() || port_str.contains(':') {
            return Err("probe URL is missing port".into());
        }
        let port: u16 = port_str
            .parse()
            .map_err(|_| format!("probe URL has bad port `{port_str}`"))?;
        if port == 0 {
            return Err("probe URL port must be 1..=65535".into());
        }
        let host_header = format!("[{host}]:{port}");
        return Ok((host.to_string(), port, host_header));
    }

    let (host, port_str) = authority
        .rsplit_once(':')
        .ok_or("probe URL is missing port")?;
    if host.is_empty() {
        return Err("probe URL is missing host".into());
    }
    if host.contains(':') {
        return Err("probe URL IPv6 host must be wrapped in []".into());
    }
    if port_str.is_empty() {
        return Err("probe URL is missing port".into());
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| format!("probe URL has bad port `{port_str}`"))?;
    if port == 0 {
        return Err("probe URL port must be 1..=65535".into());
    }
    let host_header = format!("{host}:{port}");
    Ok((host.to_string(), port, host_header))
}

fn parse_status_code(status_line: &str) -> Option<u16> {
    // HTTP/1.1 200 OK
    let mut parts = status_line.split_whitespace();
    let version = parts.next()?;
    if !version.starts_with("HTTP/") {
        return None;
    }
    parts.next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn parses_ipv4_and_ipv6() {
        let v4 = parse_probe_url("http://127.0.0.1:8080/healthz").unwrap();
        assert_eq!(v4.path, "/healthz");
        assert_eq!(v4.host_header, "127.0.0.1:8080");
        assert!(!v4.addrs.is_empty());

        let v6 = parse_probe_url("http://[::1]:8080/readyz").unwrap();
        assert_eq!(v6.path, "/readyz");
        assert_eq!(v6.host_header, "[::1]:8080");
        assert!(!v6.addrs.is_empty());
    }

    #[test]
    fn rejects_bad_urls() {
        assert!(parse_probe_url("https://127.0.0.1:8080/healthz").is_err());
        assert!(parse_probe_url("http://127.0.0.1/healthz").is_err());
        assert!(parse_probe_url("http://127.0.0.1:8080/healthz\r\nX: y").is_err());
        assert!(parse_probe_url("http://127.0.0.1:8080/\n").is_err());
        assert!(parse_probe_url("ftp://127.0.0.1:8080/x").is_err());
        assert!(parse_probe_url("http://:8080/x").is_err());
    }

    #[test]
    fn rejects_whitespace_in_url() {
        let err = parse_probe_url("http://127.0.0.1:8080/healthz HTTP/1.1").unwrap_err();
        assert!(
            err.contains("forbidden"),
            "expected whitespace rejection, got {err}"
        );
        assert!(parse_probe_url("http://127.0.0.1:8080/healthz\tX").is_err());
        assert!(parse_probe_url("http://127.0.0.1 :8080/healthz").is_err());
    }

    #[test]
    fn rejects_control_chars_in_bearer_token_without_echo() {
        let planted = "secret-token\r\nX-Injected: yes";
        let err = validate_probe_bearer_token(planted).unwrap_err();
        assert!(err.contains("control") || err.contains("forbidden"), "{err}");
        assert!(!err.contains("secret-token"), "token echoed in error: {err}");
        assert!(!err.contains("Injected"), "token echoed in error: {err}");

        let err = run_probe("http://127.0.0.1:1/healthz", Some(planted)).unwrap_err();
        assert!(
            err.contains("control") || err.contains("forbidden"),
            "{err}"
        );
        assert!(!err.contains("secret-token"), "token echoed: {err}");
    }

    #[test]
    fn slow_drip_server_bounded_by_overall_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            // Drain the request so the client can proceed to reading.
            let mut buf = [0u8; 1024];
            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
            let _ = stream.read(&mut buf);
            // Slow-drip: one byte every 2s would stall a per-read 5s timeout
            // for ~10s; the overall Instant deadline must cut this short.
            for &b in b"HTTP/1.1 200 OK\r\n" {
                if stream.write_all(&[b]).is_err() {
                    return;
                }
                let _ = stream.flush();
                thread::sleep(Duration::from_secs(2));
            }
        });

        let url = format!("http://{addr}/healthz");
        let started = Instant::now();
        let err = run_probe(&url, None).unwrap_err();
        let elapsed = started.elapsed();
        assert!(
            err.contains("timed out") || err.contains("timeout") || err.contains("probe"),
            "expected timeout error, got {err}"
        );
        // Must finish well under a naive per-read 5s × many bytes budget.
        assert!(
            elapsed < Duration::from_secs(8),
            "slow-drip stalled too long: {elapsed:?}"
        );
        assert!(
            elapsed >= Duration::from_secs(4),
            "deadline fired too early: {elapsed:?}"
        );
        let _ = handle.join();
    }
}
