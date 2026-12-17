//! Append-only structured JSONL audit log for `weave-mcp`.
//!
//! Privacy: never log raw bearer tokens, HMAC secrets, receipt signatures,
//! script bodies, or tool arguments.
//!
//! Optional `--audit-chain` mode adds a tamper-evident SHA-256 hash chain
//! (`seq` / `prev_hash` / `entry_hash`) using the shared primitives in
//! `weave::governance`. Chain updates use the same Mutex + `File::lock` +
//! `(st_dev, st_ino)` swap guard + `flush`/`sync_data` discipline as the
//! receipt ledger.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value as Json};
use weave::{
    compute_audit_entry_hash, next_audit_seq, verify_audit_chain_value, AUDIT_CHAIN_GENESIS_HASH,
};

/// Max bytes per JSONL line (exclusive of trailing newline), matching `weave audit`.
pub const MAX_AUDIT_LINE_BYTES: usize = 1024 * 1024;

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

struct AuditInner {
    file: File,
    /// Next 1-based sequence number when chain mode is enabled.
    next_seq: u64,
    /// Previous entry hash (or genesis) when chain mode is enabled.
    prev_hash: String,
}

/// Mutex-serialized append-only JSONL writer.
#[derive(Debug)]
pub struct AuditLog {
    path: PathBuf,
    chain: bool,
    inner: Mutex<AuditInner>,
}

impl std::fmt::Debug for AuditInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditInner")
            .field("next_seq", &self.next_seq)
            .field("prev_hash", &self.prev_hash)
            .finish_non_exhaustive()
    }
}

impl AuditLog {
    /// Open `path` in append mode (`create(true).append(true)`). Fail closed if
    /// the path is a directory or cannot be opened for append.
    ///
    /// Without chain mode this preserves the historical audit record format
    /// (no `seq` / `prev_hash` / `entry_hash`).
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::open_with_chain(path, false)
    }

    /// Open `path` with optional tamper-evident hash chaining.
    ///
    /// When `chain` is true:
    /// - Rejects directories / non-regular files (FIFO/device) before hanging.
    /// - Streams and verifies every existing line (1 MiB cap, full chain).
    /// - Resumes at `last_seq + 1` / `last_entry_hash`, or genesis if empty.
    pub fn open_with_chain(path: &Path, chain: bool) -> Result<Self, String> {
        if chain {
            reject_non_regular_audit_path(path)?;
        } else if path.is_dir() {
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
            .read(true)
            .create(true)
            .append(true)
            .open(path)
            .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;
        let metadata = file
            .metadata()
            .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;
        if metadata.permissions().readonly() {
            return Err(format!("--audit-log `{}` is not writable", path.display()));
        }
        if chain && !metadata.is_file() {
            return Err(format!(
                "--audit-log `{}` is not a regular file",
                path.display()
            ));
        }

        let mut inner = AuditInner {
            file,
            next_seq: 1,
            prev_hash: AUDIT_CHAIN_GENESIS_HASH.to_string(),
        };

        if chain {
            inner.file.lock().map_err(|err| {
                format!("--audit-log `{}`: lock failed: {err}", path.display())
            })?;
            let load = resume_chain_locked(&mut inner, path);
            let _ = inner.file.unlock();
            load?;
        }

        Ok(Self {
            path: path.to_path_buf(),
            chain,
            inner: Mutex::new(inner),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn chain_enabled(&self) -> bool {
        self.chain
    }

    /// Append one JSON line and flush. Never logs secrets/signatures/args.
    ///
    /// When chain mode is enabled: exclusive file lock, inode swap guard,
    /// `flush` + `sync_data`, and in-memory `(seq, prev_hash)` advance only
    /// after a successful durable write.
    pub fn write(&self, event: &AuditEvent) -> Result<(), String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "audit log lock poisoned".to_string())?;

        if !self.chain {
            let line = event_json(event);
            let mut text = serde_json::to_string(&line).map_err(|err| err.to_string())?;
            text.push('\n');
            inner
                .file
                .write_all(text.as_bytes())
                .map_err(|err| format!("audit log write: {err}"))?;
            inner
                .file
                .flush()
                .map_err(|err| format!("audit log flush: {err}"))?;
            return Ok(());
        }

        with_file_lock(&mut inner, &self.path, |inner| {
            let mut obj = event_json_map(event);
            obj.insert("seq".into(), json!(inner.next_seq));
            obj.insert("prev_hash".into(), json!(inner.prev_hash));
            let entry_hash = compute_audit_entry_hash(&obj)
                .map_err(|err| format!("audit chain canonicalize: {err}"))?;
            obj.insert("entry_hash".into(), Json::String(entry_hash.clone()));

            let mut text = serde_json::to_string(&Json::Object(obj)).map_err(|err| err.to_string())?;
            text.push('\n');

            inner
                .file
                .write_all(text.as_bytes())
                .map_err(|err| format!("audit log write: {err}"))?;
            inner
                .file
                .flush()
                .map_err(|err| format!("audit log flush: {err}"))?;
            inner
                .file
                .sync_data()
                .map_err(|err| format!("audit log sync: {err}"))?;

            // Advance ONLY after durable write succeeds.
            let line_no = inner.next_seq; // best-effort for overflow message
            inner.next_seq = next_audit_seq(inner.next_seq, line_no)
                .map_err(|err| err.to_string())?;
            inner.prev_hash = entry_hash;
            Ok(())
        })
    }
}

fn event_json(event: &AuditEvent) -> Json {
    Json::Object(event_json_map(event))
}

fn event_json_map(event: &AuditEvent) -> Map<String, Json> {
    let mut obj = Map::new();
    obj.insert("ts".into(), json!(rfc3339_now()));
    obj.insert("transport".into(), json!(event.transport.as_str()));
    obj.insert("event".into(), json!(event.event));
    obj.insert("decision".into(), json!(event.decision.as_str()));
    obj.insert("duration_ms".into(), json!(event.duration_ms));
    if let Some(session_id) = &event.session_id {
        if !session_id.is_empty() {
            obj.insert("session_id".into(), json!(session_id));
        }
    }
    if let Some(tool) = &event.tool {
        obj.insert("tool".into(), json!(tool));
    }
    if let Some(plan_hash) = &event.plan_hash {
        obj.insert("plan_hash".into(), json!(plan_hash));
    }
    if let Some(approved_by) = &event.approved_by {
        obj.insert("approved_by".into(), json!(approved_by));
    }
    if !event.violations.is_empty() {
        obj.insert("violations".into(), json!(event.violations));
    }
    obj
}

fn with_file_lock<T>(
    inner: &mut AuditInner,
    path: &Path,
    body: impl FnOnce(&mut AuditInner) -> Result<T, String>,
) -> Result<T, String> {
    inner
        .file
        .lock()
        .map_err(|err| format!("audit log lock failed: {err}"))?;
    let result = (|| {
        ensure_same_inode(inner, path)?;
        body(inner)
    })();
    let unlock = inner.file.unlock();
    match (result, unlock) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(err), _) => Err(err),
        (Ok(_), Err(err)) => Err(format!("audit log unlock failed: {err}")),
    }
}

/// Fail closed if the path was unlinked or atomically replaced while we hold
/// an open handle (different `st_dev`/`st_ino`).
#[cfg(unix)]
fn ensure_same_inode(inner: &AuditInner, path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let path_meta = std::fs::metadata(path).map_err(|_| {
        "audit log file was replaced or removed".to_string()
    })?;
    let file_meta = inner
        .file
        .metadata()
        .map_err(|err| format!("audit log metadata failed: {err}"))?;
    if path_meta.dev() != file_meta.dev() || path_meta.ino() != file_meta.ino() {
        return Err("audit log file was replaced or removed".into());
    }
    Ok(())
}

#[cfg(not(unix))]
fn ensure_same_inode(_inner: &AuditInner, _path: &Path) -> Result<(), String> {
    Ok(())
}

/// Pre-open reject for directories / FIFOs / devices when chain mode is on.
fn reject_non_regular_audit_path(path: &Path) -> Result<(), String> {
    match std::fs::metadata(path) {
        Ok(meta) => {
            if meta.is_dir() {
                return Err(format!(
                    "--audit-log path `{}` is a directory",
                    path.display()
                ));
            }
            if !meta.is_file() {
                return Err(format!(
                    "--audit-log path `{}` is not a regular file",
                    path.display()
                ));
            }
            Ok(())
        }
        Err(_) => {
            // Missing path is fine (create on open); parent checked separately.
            Ok(())
        }
    }
}

/// Stream-verify every existing line and set resume `(next_seq, prev_hash)`.
fn resume_chain_locked(inner: &mut AuditInner, path: &Path) -> Result<(), String> {
    let end = inner
        .file
        .seek(SeekFrom::End(0))
        .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;
    if end == 0 {
        inner.next_seq = 1;
        inner.prev_hash = AUDIT_CHAIN_GENESIS_HASH.to_string();
        return Ok(());
    }

    inner
        .file
        .seek(SeekFrom::Start(0))
        .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;

    let mut expected_seq: u64 = 1;
    let mut expected_prev = AUDIT_CHAIN_GENESIS_HASH.to_string();
    let mut line_no: u64 = 0;
    let mut saw_bytes = false;

    loop {
        let next_line = line_no + 1;
        let line = read_line_bounded(&mut inner.file, MAX_AUDIT_LINE_BYTES).map_err(|err| {
            format!("--audit-log `{}` line {next_line}: {err}", path.display())
        })?;
        let Some(raw) = line else {
            break;
        };
        line_no = next_line;
        saw_bytes = true;

        let mut bytes = raw;
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        if bytes.is_empty() {
            continue;
        }

        let text = std::str::from_utf8(&bytes).map_err(|_| {
            format!(
                "--audit-log `{}` line {line_no}: not valid UTF-8 JSON",
                path.display()
            )
        })?;
        let value: Json = serde_json::from_str(text).map_err(|_| {
            format!(
                "--audit-log `{}` line {line_no}: malformed JSON",
                path.display()
            )
        })?;

        let entry_hash = verify_audit_chain_value(line_no, &value, expected_seq, &expected_prev)
            .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;
        expected_prev = entry_hash;
        expected_seq = next_audit_seq(expected_seq, line_no)
            .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;
    }

    // Truncated trailing line (file ends mid-line without `\n`) fails closed.
    // `read_line_bounded` returns the remnant on EOF; detect via seek position
    // vs reading a non-terminated final chunk: if the file is non-empty and the
    // last byte is not `\n`, reject.
    if saw_bytes {
        inner
            .file
            .seek(SeekFrom::End(0))
            .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;
        // Re-check last byte.
        if end > 0 {
            let mut last = [0u8; 1];
            inner
                .file
                .seek(SeekFrom::Start(end - 1))
                .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;
            inner
                .file
                .read_exact(&mut last)
                .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;
            if last[0] != b'\n' {
                return Err(format!(
                    "--audit-log `{}` has a truncated line",
                    path.display()
                ));
            }
        }
    }

    inner.next_seq = expected_seq;
    inner.prev_hash = expected_prev;
    // Leave file position at EOF for append (OpenOptions append ignores seek,
    // but keep offset consistent).
    let _ = inner.file.seek(SeekFrom::End(0));
    Ok(())
}

/// Read one line (without trailing `\n`), bounded to `max` bytes of content.
fn read_line_bounded<R: Read>(reader: &mut R, max: usize) -> Result<Option<Vec<u8>>, String> {
    let mut out = Vec::new();
    let mut one = [0u8; 1];
    loop {
        match reader.read(&mut one) {
            Ok(0) => {
                return if out.is_empty() {
                    Ok(None)
                } else {
                    // Remnant without newline — treat as a line for the caller;
                    // resume_chain_locked also checks the final byte.
                    Ok(Some(out))
                };
            }
            Ok(_) if one[0] == b'\n' => return Ok(Some(out)),
            Ok(_) => {
                if out.len() >= max {
                    return Err(format!("line exceeds {max} byte limit"));
                }
                out.push(one[0]);
            }
            Err(err) => return Err(format!("read error: {err}")),
        }
    }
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

    fn tmp(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "weave-audit-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_event(decision: AuditDecision) -> AuditEvent {
        AuditEvent {
            transport: Transport::Stdio,
            session_id: None,
            event: "weave_run",
            tool: None,
            plan_hash: Some("abc".into()),
            decision,
            approved_by: Some("alice".into()),
            violations: Vec::new(),
            duration_ms: 12,
        }
    }

    #[test]
    fn opens_appends_and_rejects_directory() {
        let dir = tmp("basic");
        assert!(AuditLog::open(&dir).unwrap_err().contains("directory"));

        let path = dir.join("audit.jsonl");
        let log = AuditLog::open(&path).unwrap();
        log.write(&sample_event(AuditDecision::Allowed)).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let line: Json = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(line["event"], "weave_run");
        assert_eq!(line["decision"], "allowed");
        assert_eq!(line["approved_by"], "alice");
        assert_eq!(line["plan_hash"], "abc");
        assert_eq!(line["transport"], "stdio");
        assert!(line.get("seq").is_none());
        assert!(line.get("entry_hash").is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn chain_mode_writes_seq_and_resumes() {
        let dir = tmp("chain");
        let path = dir.join("audit.jsonl");
        {
            let log = AuditLog::open_with_chain(&path, true).unwrap();
            log.write(&sample_event(AuditDecision::Allowed)).unwrap();
            log.write(&sample_event(AuditDecision::Denied)).unwrap();
        }
        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<Json> = text
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["seq"], 1);
        assert_eq!(lines[0]["prev_hash"], AUDIT_CHAIN_GENESIS_HASH);
        assert_eq!(lines[1]["seq"], 2);
        assert_eq!(lines[1]["prev_hash"], lines[0]["entry_hash"]);

        let log2 = AuditLog::open_with_chain(&path, true).unwrap();
        log2.write(&sample_event(AuditDecision::Error)).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<Json> = text
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[2]["seq"], 3);
        assert_eq!(lines[2]["prev_hash"], lines[1]["entry_hash"]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn chain_mode_fails_closed_on_tampered_existing_log() {
        let dir = tmp("tamper");
        let path = dir.join("audit.jsonl");
        {
            let log = AuditLog::open_with_chain(&path, true).unwrap();
            log.write(&sample_event(AuditDecision::Denied)).unwrap();
        }
        let mut text = fs::read_to_string(&path).unwrap();
        text = text.replace("\"denied\"", "\"allowed\"");
        fs::write(&path, text).unwrap();
        let err = AuditLog::open_with_chain(&path, true).unwrap_err();
        assert!(
            err.contains("entry_hash") || err.contains("mismatch") || err.contains("line 1"),
            "{err}"
        );
        assert!(!err.contains("allowed"), "{err}");
        assert!(!err.contains("denied"), "{err}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn chain_mode_fails_closed_on_truncated_line() {
        let dir = tmp("trunc");
        let path = dir.join("audit.jsonl");
        fs::write(&path, "{\"ts\":\"2024-01-15T12:00:00Z\"").unwrap();
        let err = AuditLog::open_with_chain(&path, true).unwrap_err();
        assert!(
            err.contains("truncated") || err.contains("malformed"),
            "{err}"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn chain_inode_swap_fails_closed() {
        let dir = tmp("inode");
        let path = dir.join("audit.jsonl");
        let log = AuditLog::open_with_chain(&path, true).unwrap();
        log.write(&sample_event(AuditDecision::Allowed)).unwrap();

        let replacement = dir.join("replacement.jsonl");
        fs::write(&replacement, "").unwrap();
        fs::rename(&replacement, &path).unwrap();

        let err = log.write(&sample_event(AuditDecision::Allowed)).unwrap_err();
        assert!(err.contains("replaced or removed"), "{err}");
        let _ = fs::remove_dir_all(dir);
    }
}
