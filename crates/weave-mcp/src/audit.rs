//! Append-only structured JSONL audit log for `weave-mcp`.
//!
//! Privacy: never log raw bearer tokens, HMAC secrets, receipt signatures,
//! script bodies, or tool arguments.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value as Json};

/// Transport label written into each audit line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Transport {
    #[default]
    Stdio,
    Http,
}

impl Transport {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
        }
    }
}

/// Per-request metadata for audit lines (never includes secrets).
#[derive(Clone, Debug, Default)]
pub struct RequestMeta {
    pub transport: Transport,
    pub session_id: Option<String>,
}

/// Decision recorded for an audited event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditDecision {
    Allowed,
    Denied,
    Error,
}

impl AuditDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Denied => "denied",
            Self::Error => "error",
        }
    }
}

/// One audit event (serialized as a single JSON line).
#[derive(Clone, Debug)]
pub struct AuditEvent {
    pub transport: Transport,
    pub session_id: Option<String>,
    pub event: &'static str,
    pub tool: Option<String>,
    pub plan_hash: Option<String>,
    pub decision: AuditDecision,
    pub approved_by: Option<String>,
    pub violations: Vec<String>,
    pub duration_ms: u64,
}

/// Mutex-serialized append-only JSONL writer.
#[derive(Debug)]
pub struct AuditLog {
    path: PathBuf,
    file: Mutex<File>,
}

impl AuditLog {
    /// Open `path` in append mode (`create(true).append(true)`). Fail closed if
    /// the path is a directory or cannot be opened for append.
    pub fn open(path: &Path) -> Result<Self, String> {
        if path.is_dir() {
            return Err(format!(
                "--audit-log path `{}` is a directory",
                path.display()
            ));
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                return Err(format!(
                    "--audit-log parent directory `{}` does not exist",
                    parent.display()
                ));
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;
        // Probe writability early (fail closed at startup).
        let metadata = file
            .metadata()
            .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;
        if metadata.permissions().readonly() {
            return Err(format!("--audit-log `{}` is not writable", path.display()));
        }
        Ok(Self {
            path: path.to_path_buf(),
            file: Mutex::new(file),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append one JSON line and flush. Never logs secrets/signatures/args.
    pub fn write(&self, event: &AuditEvent) -> Result<(), String> {
        let line = event_json(event);
        let mut text = serde_json::to_string(&line).map_err(|err| err.to_string())?;
        text.push('\n');
        let mut file = self
            .file
            .lock()
            .map_err(|_| "audit log lock poisoned".to_string())?;
        file.write_all(text.as_bytes())
            .map_err(|err| format!("audit log write: {err}"))?;
        file.flush()
            .map_err(|err| format!("audit log flush: {err}"))?;
        Ok(())
    }
}

fn event_json(event: &AuditEvent) -> Json {
    let mut obj = json!({
        "ts": rfc3339_now(),
        "transport": event.transport.as_str(),
        "event": event.event,
        "decision": event.decision.as_str(),
        "duration_ms": event.duration_ms,
    });
    if let Some(session_id) = &event.session_id {
        if !session_id.is_empty() {
            obj["session_id"] = json!(session_id);
        }
    }
    if let Some(tool) = &event.tool {
        obj["tool"] = json!(tool);
    }
    if let Some(plan_hash) = &event.plan_hash {
        obj["plan_hash"] = json!(plan_hash);
    }
    if let Some(approved_by) = &event.approved_by {
        obj["approved_by"] = json!(approved_by);
    }
    if !event.violations.is_empty() {
        obj["violations"] = json!(event.violations);
    }
    obj
}

fn rfc3339_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // Match Python `_utc_now_iso` style (second resolution, trailing Z).
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let hour = tod / 3600;
    let minute = (tod % 3600) / 60;
    let second = tod % 60;
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn opens_appends_and_rejects_directory() {
        let dir = std::env::temp_dir().join(format!(
            "weave-audit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        assert!(AuditLog::open(&dir).unwrap_err().contains("directory"));

        let path = dir.join("audit.jsonl");
        let log = AuditLog::open(&path).unwrap();
        log.write(&AuditEvent {
            transport: Transport::Stdio,
            session_id: None,
            event: "weave_run",
            tool: None,
            plan_hash: Some("abc".into()),
            decision: AuditDecision::Allowed,
            approved_by: Some("alice".into()),
            violations: Vec::new(),
            duration_ms: 12,
        })
        .unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let line: Json = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(line["event"], "weave_run");
        assert_eq!(line["decision"], "allowed");
        assert_eq!(line["approved_by"], "alice");
        assert_eq!(line["plan_hash"], "abc");
        assert_eq!(line["transport"], "stdio");
        let _ = fs::remove_dir_all(dir);
    }
}
