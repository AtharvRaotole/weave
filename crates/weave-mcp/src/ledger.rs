//! Single-use approval receipt ledger for `weave-mcp`.
//!
//! Stores only the lowercase hex SHA-256 digest of each consumed receipt
//! signature (never the raw HMAC signature or secret). Consumption is
//! mutex-serialized so concurrent races with the same valid receipt admit at
//! most one execution.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value as Json;
use weave::receipt_signature_digest;

/// Persistently tracks consumed receipt signature digests.
#[derive(Debug)]
pub struct ReceiptLedger {
    path: PathBuf,
    consumed: Mutex<HashSet<String>>,
    file: Mutex<File>,
}

impl ReceiptLedger {
    /// Open or create `path`. Fail closed on directories, non-regular files, or
    /// unwritable paths. Loads previously consumed digests so replay protection
    /// survives process restarts. Uses `fs::metadata` before open so FIFOs never
    /// hang in `open(2)`.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.is_dir() {
                return Err(format!(
                    "--receipt-ledger path `{}` is a directory",
                    path.display()
                ));
            }
            if !meta.is_file() {
                return Err(format!(
                    "--receipt-ledger path `{}` is not a regular file",
                    path.display()
                ));
            }
        } else if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                return Err(format!(
                    "--receipt-ledger parent directory `{}` does not exist",
                    parent.display()
                ));
            }
        }

        let mut consumed = HashSet::new();
        if path.exists() {
            let existing = File::open(path).map_err(|err| {
                format!("--receipt-ledger `{}`: {err}", path.display())
            })?;
            let reader = BufReader::new(existing);
            for line in reader.lines() {
                let line = line.map_err(|err| {
                    format!("--receipt-ledger `{}`: {err}", path.display())
                })?;
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                if let Some(digest) = parse_ledger_line(line) {
                    consumed.insert(digest);
                }
            }
        }

        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|err| format!("--receipt-ledger `{}`: {err}", path.display()))?;
        let metadata = file
            .metadata()
            .map_err(|err| format!("--receipt-ledger `{}`: {err}", path.display()))?;
        if metadata.permissions().readonly() {
            return Err(format!(
                "--receipt-ledger `{}` is not writable",
                path.display()
            ));
        }

        Ok(Self {
            path: path.to_path_buf(),
            consumed: Mutex::new(consumed),
            file: Mutex::new(file),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Atomically record that `signature` has been consumed.
    ///
    /// Holds the in-memory set + file append under one mutex so two concurrent
    /// requests with the same valid receipt cannot both succeed. On write
    /// failure, the digest is not marked consumed and the caller must fail
    /// closed (no upstream execution).
    pub fn consume(&self, signature: &str) -> Result<(), String> {
        let digest = receipt_signature_digest(signature);
        let mut set = self
            .consumed
            .lock()
            .map_err(|_| "receipt ledger lock poisoned".to_string())?;
        if set.contains(&digest) {
            return Err("approval receipt has already been used".into());
        }

        let line = format!(
            "{{\"receipt_digest\":\"{digest}\",\"consumed_at\":\"{}\"}}\n",
            rfc3339_now()
        );
        {
            let mut file = self
                .file
                .lock()
                .map_err(|_| "receipt ledger lock poisoned".to_string())?;
            file.write_all(line.as_bytes())
                .map_err(|err| format!("receipt ledger write failed: {err}"))?;
            file.flush()
                .map_err(|err| format!("receipt ledger flush failed: {err}"))?;
        }
        set.insert(digest);
        Ok(())
    }
}

fn parse_ledger_line(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.starts_with('{') {
        let value: Json = serde_json::from_str(trimmed).ok()?;
        let digest = value.get("receipt_digest")?.as_str()?;
        return normalize_digest(digest);
    }
    normalize_digest(trimmed)
}

fn normalize_digest(digest: &str) -> Option<String> {
    let digest = digest.trim().to_ascii_lowercase();
    if digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Some(digest)
    } else {
        None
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

    #[test]
    fn consumes_once_and_survives_reload() {
        let dir = std::env::temp_dir().join(format!(
            "weave-ledger-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ledger.jsonl");
        let ledger = ReceiptLedger::open(&path).unwrap();
        ledger.consume("ab".repeat(32).as_str()).unwrap();
        assert!(ledger.consume("ab".repeat(32).as_str()).unwrap_err().contains("already"));

        let reloaded = ReceiptLedger::open(&path).unwrap();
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
    fn concurrent_consume_admits_at_most_one() {
        let dir = std::env::temp_dir().join(format!(
            "weave-ledger-race-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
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
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_directory() {
        let dir = std::env::temp_dir().join(format!(
            "weave-ledger-dir-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        assert!(ReceiptLedger::open(&dir).unwrap_err().contains("directory"));
        let _ = fs::remove_dir_all(dir);
    }
}
