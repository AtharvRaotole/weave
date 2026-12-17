//! Built-in zero-dependency HTTP probe for Kubernetes liveness/readiness.
//!
//! `weave-mcp --probe <URL>` performs a bounded HTTP/1.1 GET over
//! [`std::net::TcpStream`] so distroless/slim images do not need `curl`/`wget`
//! and bearer tokens stay out of process `argv`.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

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
/// host/port, or CR/LF/control characters.
pub fn parse_probe_url(url: &str) -> Result<ProbeTarget, String> {
    if url.is_empty() {
        return Err("probe URL must not be empty".into());
    }
    if contains_forbidden_chars(url) {
        return Err("probe URL contains forbidden control characters".into());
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
    if contains_forbidden_chars(authority) || contains_forbidden_chars(path) {
        return Err("probe URL contains forbidden control characters".into());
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

/// Perform `GET path` and succeed only when the status line is HTTP `200`.
pub fn run_probe(url: &str, bearer_token: Option<&str>) -> Result<(), String> {
    let target = parse_probe_url(url)?;
    let mut last_err = String::from("probe connect failed");
    let mut stream = None;
    for addr in &target.addrs {
        match TcpStream::connect_timeout(addr, PROBE_TIMEOUT) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(err) => last_err = format!("probe connect failed: {err}"),
        }
    }
    let mut stream = stream.ok_or(last_err)?;
    stream
        .set_read_timeout(Some(PROBE_TIMEOUT))
        .map_err(|err| format!("probe set read timeout: {err}"))?;
    stream
        .set_write_timeout(Some(PROBE_TIMEOUT))
        .map_err(|err| format!("probe set write timeout: {err}"))?;

    let mut req = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        target.path, target.host_header
    );
    if let Some(token) = bearer_token {
        // Token is never logged; only placed on the wire.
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
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                // Status line is enough; stop once headers start or we have a line.
                if raw.windows(2).any(|w| w == b"\r\n") || raw.len() >= 8 * 1024 {
                    break;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock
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

fn contains_forbidden_chars(s: &str) -> bool {
    s.chars().any(|c| c == '\r' || c == '\n' || c.is_control())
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
}
