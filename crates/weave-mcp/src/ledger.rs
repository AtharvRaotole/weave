//! Single-use approval receipt ledger for `weave-mcp`.
//!
//! Stores only the lowercase hex SHA-256 digest of each consumed receipt
//! signature (never the raw HMAC signature or secret).
//!
//! Concurrency:
//! - In-process: a `Mutex` serializes callers.
//! - Cross-process: an exclusive `std::fs::File::lock` (Rust 1.89+) around
//!   refresh + check + append + `flush` + `sync_data`, so two `weave-mcp`
//!   processes sharing one `--receipt-ledger` admit at most one execution.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value as Json;
use weave::receipt_signature_digest;

struct LedgerInner {
    consumed: HashSet<String>,
    file: File,
    /// Byte offset of the next unread ledger byte (end of last ingested line).
    offset: u64,
}

/// Persistently tracks consumed receipt signature digests.
#[derive(Debug)]
pub struct ReceiptLedger {
    path: PathBuf,
    inner: Mutex<LedgerInner>,
}

impl std::fmt::Debug for LedgerInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LedgerInner")
            .field("consumed_len", &self.consumed.len())
            .field("offset", &self.offset)
            .finish_non_exhaustive()
    }
}

impl ReceiptLedger {
    /// Open or create `path`. Fail closed on directories, non-regular files,
    /// unwritable paths, **or any non-empty unparseable ledger line**.
    /// Uses `O_NONBLOCK` + fd `fstat` (`open_regular_file_private`) so FIFOs /
    /// devices never hang in `open(2)`, and tightens mode to `0600` on Unix.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                return Err("--receipt-ledger parent directory does not exist".into());
            }
        }

        // O_NONBLOCK + fd fstat + fchmod(0600): FIFOs / devices / dirs fail
        // closed without hanging (no path-metadata TOCTOU); new and
        // pre-existing files end owner-only.
        let mut options = OpenOptions::new();
        options.read(true).create(true).append(true);
        let file = crate::fsutil::open_regular_file_private(path, options).map_err(|err| {
            match err {
                crate::fsutil::RegularFileError::Directory => {
                    "--receipt-ledger path is a directory".to_string()
                }
                crate::fsutil::RegularFileError::NotRegular => {
                    "--receipt-ledger path is not a regular file".to_string()
                }
                crate::fsutil::RegularFileError::Unreadable => {
                    "--receipt-ledger path is unreadable or not writable".to_string()
                }
            }
        })?;
        let metadata = file
            .metadata()
            .map_err(|_| "--receipt-ledger path is unreadable or not writable".to_string())?;
        if metadata.permissions().readonly() {
            return Err("--receipt-ledger path is unreadable or not writable".into());
        }

        let mut inner = LedgerInner {
            consumed: HashSet::new(),
            file,
            offset: 0,
        };
        // Exclusive lock while loading so concurrent writers cannot race open.
        inner
            .file
            .lock()
            .map_err(|err| format!("--receipt-ledger `{}`: lock failed: {err}", path.display()))?;
        let load = refresh_locked(&mut inner, path);
        let _ = inner.file.unlock();
        load?;

        Ok(Self {
            path: path.to_path_buf(),
            inner: Mutex::new(inner),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read-only check: refresh from disk under the exclusive file lock and
    /// report whether `signature`'s digest was already consumed. Never appends.
    pub fn is_consumed(&self, signature: &str) -> Result<bool, String> {
        let digest = receipt_signature_digest(signature);
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "receipt ledger lock poisoned".to_string())?;
        with_file_lock(&mut inner, &self.path, |inner| {
            Ok(inner.consumed.contains(&digest))
        })
    }

    /// Atomically record that `signature` has been consumed.
    ///
    /// Under an exclusive OS file lock: re-read any new bytes since `offset`
    /// (fail closed on unparseable lines), deny if already present, then append
    /// JSONL + `flush` + `sync_data`. Two processes sharing the same path admit
    /// at most one success.
    pub fn consume(&self, signature: &str) -> Result<(), String> {
        let digest = receipt_signature_digest(signature);
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "receipt ledger lock poisoned".to_string())?;
        with_file_lock(&mut inner, &self.path, |inner| {
            if inner.consumed.contains(&digest) {
                return Err("approval receipt has already been used".into());
            }

            let line = format!(
                "{{\"receipt_digest\":\"{digest}\",\"consumed_at\":\"{}\"}}\n",
                rfc3339_now()
            );
            // `append(true)` always writes at EOF regardless of seek position.
            // `refresh_locked` already advanced `offset` to the pre-append EOF.
            let before = inner.offset;
            inner
                .file
                .write_all(line.as_bytes())
                .map_err(|err| format!("receipt ledger write failed: {err}"))?;
            inner
                .file
                .flush()
                .map_err(|err| format!("receipt ledger flush failed: {err}"))?;
            inner
                .file
                .sync_data()
                .map_err(|err| format!("receipt ledger sync failed: {err}"))?;
            inner.offset = before + line.len() as u64;
            inner.consumed.insert(digest);
            Ok(())
        })
    }
}

fn with_file_lock<T>(
    inner: &mut LedgerInner,
    path: &Path,
    body: impl FnOnce(&mut LedgerInner) -> Result<T, String>,
) -> Result<T, String> {
    inner
        .file
        .lock()
        .map_err(|err| format!("receipt ledger lock failed: {err}"))?;
    let result = (|| {
        ensure_same_inode(inner, path)?;
        refresh_locked(inner, path)?;
        body(inner)
    })();
    let unlock = inner.file.unlock();
    match (result, unlock) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(err), _) => Err(err),
        (Ok(_), Err(err)) => Err(format!("receipt ledger unlock failed: {err}")),
    }
}

/// Fail closed if the path was unlinked or atomically replaced while we hold
/// an open handle (different `st_dev`/`st_ino`). Without this check, writes
/// would land on the unlinked inode and admit execution against a swapped
/// ledger file.
#[cfg(unix)]
fn ensure_same_inode(inner: &LedgerInner, path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let path_meta = std::fs::metadata(path).map_err(|_| {
        "receipt ledger file was replaced or removed".to_string()
    })?;
    let file_meta = inner.file.metadata().map_err(|err| {
        format!("receipt ledger metadata failed: {err}")
    })?;
    if path_meta.dev() != file_meta.dev() || path_meta.ino() != file_meta.ino() {
        return Err("receipt ledger file was replaced or removed".into());
    }
    Ok(())
}

#[cfg(not(unix))]
fn ensure_same_inode(_inner: &LedgerInner, _path: &Path) -> Result<(), String> {
    Ok(())
}

/// Ingest any bytes from `offset` to EOF. Fail closed on truncated/corrupt lines.
fn refresh_locked(inner: &mut LedgerInner, path: &Path) -> Result<(), String> {
    let end = inner
        .file
        .seek(SeekFrom::End(0))
        .map_err(|err| format!("--receipt-ledger `{}`: {err}", path.display()))?;
    if end < inner.offset {
        return Err(format!(
            "--receipt-ledger `{}` shrank unexpectedly (corrupt or truncated)",
            path.display()
        ));
    }
    if end == inner.offset {
        return Ok(());
    }

    inner
        .file
        .seek(SeekFrom::Start(inner.offset))
        .map_err(|err| format!("--receipt-ledger `{}`: {err}", path.display()))?;
    let mut buf = vec![0u8; (end - inner.offset) as usize];
    inner
        .file
        .read_exact(&mut buf)
        .map_err(|err| format!("--receipt-ledger `{}`: {err}", path.display()))?;

    let text = String::from_utf8(buf).map_err(|_| {
        format!(
            "--receipt-ledger `{}` contains non-UTF-8 data",
            path.display()
        )
    })?;

    // Incomplete trailing line (no final newline) is corrupt — fail closed.
    if !text.is_empty() && !text.ends_with('\n') {
        return Err(format!(
            "--receipt-ledger `{}` has a truncated line",
            path.display()
        ));
    }

    for (idx, line) in text.split_inclusive('\n').enumerate() {
        let line = line.trim_end_matches(['\n', '\r']);
        if line.trim().is_empty() {
            continue;
        }
        let digest = parse_ledger_line(line).map_err(|err| {
            format!(
                "--receipt-ledger `{}` line {}: {err}",
                path.display(),
                // 1-based among newly read physical lines for operator clarity.
                idx + 1
            )
        })?;
        inner.consumed.insert(digest);
    }
    inner.offset = end;
    Ok(())
}

fn parse_ledger_line(line: &str) -> Result<String, String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err("empty ledger line".into());
    }
    if trimmed.starts_with('{') {
        let value: Json = serde_json::from_str(trimmed)
            .map_err(|_| "invalid JSON ledger line".to_string())?;
        let Some(digest) = value.get("receipt_digest").and_then(|v| v.as_str()) else {
            return Err("ledger line missing receipt_digest".into());
        };
        return normalize_digest(digest);
    }
    normalize_digest(trimmed)
}

fn normalize_digest(digest: &str) -> Result<String, String> {
    let digest = digest.trim().to_ascii_lowercase();
    if digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(digest)
    } else {
        Err("receipt_digest must be 64 lowercase hex characters".into())
    }
}

fn rfc3339_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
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
    use std::sync::Arc;
    use std::thread;

    fn tmp(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "weave-ledger-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn consumes_once_and_survives_reload() {
        let dir = tmp("reload");
        let path = dir.join("ledger.jsonl");
        let ledger = ReceiptLedger::open(&path).unwrap();
        ledger.consume("ab".repeat(32).as_str()).unwrap();
        assert!(ledger
            .consume("ab".repeat(32).as_str())
            .unwrap_err()
            .contains("already"));
        assert!(ledger.is_consumed("ab".repeat(32).as_str()).unwrap());

        let reloaded = ReceiptLedger::open(&path).unwrap();
        assert!(reloaded.is_consumed("ab".repeat(32).as_str()).unwrap());
        assert!(reloaded
            .consume("ab".repeat(32).as_str())
            .unwrap_err()
            .contains("already"));

        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("ab".repeat(32).as_str()));
        assert!(text.contains("receipt_digest"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn concurrent_in_process_consume_admits_at_most_one() {
        let dir = tmp("race-thread");
        let path = dir.join("ledger.jsonl");
        let ledger = Arc::new(ReceiptLedger::open(&path).unwrap());
        let sig = "cd".repeat(32);
        let mut handles = Vec::new();
        for _ in 0..8 {
            let ledger = ledger.clone();
            let sig = sig.clone();
            handles.push(thread::spawn(move || ledger.consume(&sig)));
        }
        let ok = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|r| r.is_ok())
            .count();
        assert_eq!(ok, 1);
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().filter(|l| !l.trim().is_empty()).count(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn concurrent_cross_handle_consume_admits_at_most_one() {
        // Two independent ledger handles (= two processes) on the same file.
        let dir = tmp("race-process");
        let path = dir.join("ledger.jsonl");
        let a = Arc::new(ReceiptLedger::open(&path).unwrap());
        let b = Arc::new(ReceiptLedger::open(&path).unwrap());
        let sig = "ef".repeat(32);
        let mut handles = Vec::new();
        for ledger in [a, b] {
            for _ in 0..4 {
                let ledger = ledger.clone();
                let sig = sig.clone();
                handles.push(thread::spawn(move || ledger.consume(&sig)));
            }
        }
        let ok = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|r| r.is_ok())
            .count();
        assert_eq!(ok, 1, "cross-handle race must admit exactly one consumer");
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().filter(|l| !l.trim().is_empty()).count(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupted_or_truncated_line_fails_closed_at_startup() {
        let dir = tmp("corrupt");
        let path = dir.join("ledger.jsonl");
        // Truncated JSONL (no closing brace / no newline completeness for digest).
        fs::write(&path, "{\"receipt_digest\":\"aabb").unwrap();
        let err = ReceiptLedger::open(&path).unwrap_err();
        assert!(
            err.contains("truncated") || err.contains("invalid") || err.contains("receipt_digest"),
            "{err}"
        );

        // Complete line but invalid digest length.
        fs::write(&path, "{\"receipt_digest\":\"deadbeef\",\"consumed_at\":\"2024-01-01T00:00:00Z\"}\n")
            .unwrap();
        let err = ReceiptLedger::open(&path).unwrap_err();
        assert!(err.contains("64") || err.contains("hex") || err.contains("receipt_digest"), "{err}");

        // Valid digest line then a garbage line.
        let good = format!(
            "{{\"receipt_digest\":\"{}\",\"consumed_at\":\"2024-01-01T00:00:00Z\"}}\nNOT-A-LEDGER-LINE\n",
            "ab".repeat(32)
        );
        fs::write(&path, good).unwrap();
        let err = ReceiptLedger::open(&path).unwrap_err();
        assert!(
            err.contains("invalid") || err.contains("hex") || err.contains("line"),
            "{err}"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_directory() {
        let dir = tmp("dir");
        assert!(ReceiptLedger::open(&dir).unwrap_err().contains("directory"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn is_consumed_sees_writes_from_other_handle() {
        let dir = tmp("is-consumed");
        let path = dir.join("ledger.jsonl");
        let writer = ReceiptLedger::open(&path).unwrap();
        let reader = ReceiptLedger::open(&path).unwrap();
        let sig = "11".repeat(32);
        assert!(!reader.is_consumed(&sig).unwrap());
        writer.consume(&sig).unwrap();
        assert!(reader.is_consumed(&sig).unwrap());
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn swapped_path_fails_closed() {
        let dir = tmp("inode-swap");
        let path = dir.join("ledger.jsonl");
        let ledger = ReceiptLedger::open(&path).unwrap();
        ledger.consume("22".repeat(32).as_str()).unwrap();

        let replacement = dir.join("replacement.jsonl");
        fs::write(&replacement, "").unwrap();
        fs::rename(&replacement, &path).unwrap();

        let err = ledger.consume("33".repeat(32).as_str()).unwrap_err();
        assert!(err.contains("replaced or removed"), "{err}");
        let err = ledger.is_consumed("33".repeat(32).as_str()).unwrap_err();
        assert!(err.contains("replaced or removed"), "{err}");
        let _ = fs::remove_dir_all(dir);
    }
}
