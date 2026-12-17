//! Atomic, fail-closed live policy holder for `--policy` + `SIGHUP` reload.
//!
//! The write lock is never held across file I/O or parsing. Poisoned locks are
//! recovered with `into_inner()` so a panicked reader/writer cannot brick the
//! gate. Invalid / missing / FIFO / oversized reloads leave the previous policy
//! completely untouched.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Instant;

use weave::Policy;

use crate::audit::{AuditDecision, AuditEvent, AuditLog, Transport};
use crate::metrics::{Metrics, PolicyReloadMetric};
use crate::{escape_cli_error, load_server_policy_with_digest};

/// Live server policy behind a poison-safe [`RwLock`], optionally bound to the
/// original `--policy` path for `SIGHUP` hot-reload.
#[derive(Debug)]
pub struct PolicyHolder {
    /// Original `--policy` path. `None` for test-only static policies (reload is
    /// a documented no-op / error).
    path: Option<PathBuf>,
    inner: RwLock<PolicySlot>,
}

#[derive(Clone, Debug)]
struct PolicySlot {
    policy: Policy,
    /// Content digest (`sha256:` + hex) of the validated UTF-8 policy bytes.
    digest: String,
}

/// Successful reload swap details (for logging / audit).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolicyReloadOk {
    pub previous_digest: String,
    pub digest: String,
}

impl PolicyHolder {
    /// Build a holder bound to `path` (production `--policy` load).
    pub fn from_file(path: PathBuf, policy: Policy, digest: String) -> Arc<Self> {
        Arc::new(Self {
            path: Some(path),
            inner: RwLock::new(PolicySlot { policy, digest }),
        })
    }

    /// Test / library helper: policy without a reload path.
    pub fn from_static(policy: Policy) -> Arc<Self> {
        Arc::new(Self {
            path: None,
            // Stable non-secret marker; not a file content digest.
            inner: RwLock::new(PolicySlot {
                policy,
                digest: "sha256:0000000000000000000000000000000000000000000000000000000000000000"
                    .into(),
            }),
        })
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Clone the current policy under a poison-safe read lock.
    pub fn snapshot(&self) -> Policy {
        self.read_slot().policy.clone()
    }

    /// Current content `policy_digest`.
    pub fn digest(&self) -> String {
        self.read_slot().digest.clone()
    }

    fn read_slot(&self) -> std::sync::RwLockReadGuard<'_, PolicySlot> {
        self.inner
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write_slot(&self) -> std::sync::RwLockWriteGuard<'_, PolicySlot> {
        self.inner
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Re-read and validate the policy file, then atomically swap on success.
    ///
    /// Fail-closed: on any load/parse error the previous slot is untouched.
    /// File I/O and parsing happen **before** acquiring the write lock.
    pub fn try_reload(&self) -> Result<PolicyReloadOk, String> {
        let path = self
            .path
            .as_ref()
            .ok_or_else(|| "policy reload requires a --policy path".to_string())?;
        let (policy, digest) = load_server_policy_with_digest(path)?;
        let previous_digest = self.digest();
        {
            let mut slot = self.write_slot();
            slot.policy = policy;
            slot.digest = digest.clone();
        }
        Ok(PolicyReloadOk {
            previous_digest,
            digest,
        })
    }
}

/// Short, control-char-safe digest prefix for stderr (`sha256:` + 12 hex).
pub fn digest_prefix(digest: &str) -> String {
    let hex = digest.strip_prefix("sha256:").unwrap_or(digest);
    let take = hex.len().min(12);
    let mut out = String::from("sha256:");
    out.push_str(&hex[..take]);
    if hex.len() > take {
        out.push('…');
    }
    escape_cli_error(&out)
}

/// Apply a reload attempt: metrics, optional audit, stderr, fail-closed audit.
///
/// `--audit-fail-closed` semantics: on a **valid** new policy, the audit
/// `policy_reload`/`ok` line is written **before** the slot swap. If that
/// durable write fails, the previous policy stays active (never silently
/// apply a change without an audit record). Invalid policies never swap;
/// an audit `error` line is best-effort (still attempted) and audit write
/// failures are logged / counted without crashing the server.
pub fn apply_policy_reload(
    holder: &PolicyHolder,
    audit_log: Option<&AuditLog>,
    audit_fail_closed: bool,
    metrics: Option<&Metrics>,
    transport: Transport,
) -> Result<PolicyReloadOk, String> {
    let started = Instant::now();
    let path = holder
        .path
        .as_ref()
        .ok_or_else(|| "policy reload requires a --policy path".to_string())?;

    let previous_digest = holder.digest();
    let loaded = load_server_policy_with_digest(path);

    match loaded {
        Ok((policy, digest)) => {
            let event = AuditEvent {
                transport,
                session_id: None,
                event: "policy_reload",
                tool: None,
                plan_hash: None,
                decision: AuditDecision::Allowed,
                approved_by: None,
                violations: Vec::new(),
                duration_ms: started.elapsed().as_millis() as u64,
                reload_outcome: Some("ok"),
                previous_policy_digest: Some(previous_digest.clone()),
                policy_digest: Some(digest.clone()),
            };

            if let Some(log) = audit_log {
                if let Err(err) = log.write(&event) {
                    if let Some(m) = metrics {
                        m.record_audit_write_error();
                    }
                    let safe = sanitize_reload_audit_error(&err);
                    if audit_fail_closed {
                        if let Some(m) = metrics {
                            m.record_policy_reload(PolicyReloadMetric::Error);
                        }
                        eprintln!(
                            "weave-mcp: policy reload audit write failed (policy unchanged): {}",
                            escape_cli_error(&safe)
                        );
                        return Err(format!(
                            "policy reload aborted: audit write failed under --audit-fail-closed ({safe})"
                        ));
                    }
                    // Non-fail-closed: still apply the validated policy so
                    // governance can advance even if the audit sink is wedged.
                    eprintln!(
                        "weave-mcp: policy reload audit write failed (applying policy anyway): {}",
                        escape_cli_error(&safe)
                    );
                }
            }

            {
                let mut slot = holder.write_slot();
                slot.policy = policy;
                slot.digest = digest.clone();
            }

            if let Some(m) = metrics {
                m.record_policy_reload(PolicyReloadMetric::Ok);
            }
            eprintln!(
                "weave-mcp: policy reload ok previous={} new={}",
                digest_prefix(&previous_digest),
                digest_prefix(&digest)
            );
            Ok(PolicyReloadOk {
                previous_digest,
                digest,
            })
        }
        Err(err) => {
            let safe = escape_cli_error(&err);
            let event = AuditEvent {
                transport,
                session_id: None,
                event: "policy_reload",
                tool: None,
                plan_hash: None,
                decision: AuditDecision::Error,
                approved_by: None,
                violations: vec![safe.clone()],
                duration_ms: started.elapsed().as_millis() as u64,
                reload_outcome: Some("error"),
                previous_policy_digest: Some(previous_digest.clone()),
                policy_digest: None,
            };

            if let Some(log) = audit_log {
                if let Err(audit_err) = log.write(&event) {
                    if let Some(m) = metrics {
                        m.record_audit_write_error();
                    }
                    eprintln!(
                        "weave-mcp: policy reload error audit write failed: {}",
                        escape_cli_error(&sanitize_reload_audit_error(&audit_err))
                    );
                }
            }

            if let Some(m) = metrics {
                m.record_policy_reload(PolicyReloadMetric::Error);
            }
            eprintln!(
                "weave-mcp: policy reload error (keeping previous {}): {safe}",
                digest_prefix(&previous_digest)
            );
            Err(err)
        }
    }
}

fn sanitize_reload_audit_error(err: &str) -> String {
    let lower = err.to_ascii_lowercase();
    if lower.contains("permission") || lower.contains("read-only") || lower.contains("readonly") {
        "permission denied".into()
    } else if lower.contains("no space") || lower.contains("enospc") || lower.contains("full") {
        "no space left on device".into()
    } else if lower.contains("not found") || lower.contains("enoent") {
        "path not found".into()
    } else {
        "write or flush failed".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use weave::parse_policy;

    fn tmp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "weave-policy-holder-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_policy(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
    }

    #[test]
    fn swap_on_valid_policy_retains_on_invalid() {
        let dir = tmp_dir("swap");
        let path = dir.join("policy.json");
        write_policy(&path, r#"{ "allow_tools": ["foo"] }"#);
        let (policy, digest) = load_server_policy_with_digest(&path).unwrap();
        let holder = PolicyHolder::from_file(path.clone(), policy, digest.clone());
        assert_eq!(holder.digest(), digest);
        assert_eq!(
            holder.snapshot().allow_tools.as_ref().unwrap(),
            &vec!["foo".to_string()]
        );

        let tmp = dir.join("policy.json.tmp");
        write_policy(&tmp, r#"{ "allow_tools": ["bar"] }"#);
        fs::rename(&tmp, &path).unwrap();
        let ok = holder.try_reload().unwrap();
        assert_ne!(ok.previous_digest, ok.digest);
        assert_eq!(
            holder.snapshot().allow_tools.as_ref().unwrap(),
            &vec!["bar".to_string()]
        );
        let digest_b = holder.digest();

        write_policy(&path, "{ not-json");
        let err = holder.try_reload().unwrap_err();
        assert!(
            err.contains("invalid policy") || err.contains("JSON"),
            "{err}"
        );
        assert!(!err.contains("not-json"), "{err}");
        assert_eq!(holder.digest(), digest_b);
        assert_eq!(
            holder.snapshot().allow_tools.as_ref().unwrap(),
            &vec!["bar".to_string()]
        );

        fs::remove_file(&path).unwrap();
        assert!(holder.try_reload().is_err());
        assert_eq!(holder.digest(), digest_b);

        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn fifo_reload_fails_closed() {
        let dir = tmp_dir("fifo");
        let path = dir.join("policy.json");
        write_policy(&path, r#"{ "deny_tools": ["x"] }"#);
        let (policy, digest) = load_server_policy_with_digest(&path).unwrap();
        let holder = PolicyHolder::from_file(path.clone(), policy, digest.clone());

        fs::remove_file(&path).unwrap();
        let status = std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .expect("mkfifo");
        assert!(status.success());

        let err = holder.try_reload().unwrap_err();
        assert!(
            err.contains("not a regular file") || err.contains("unreadable"),
            "{err}"
        );
        assert!(!err.contains('\0'));
        assert_eq!(holder.digest(), digest);

        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn poison_safe_lock_recovery() {
        let holder = PolicyHolder::from_static(parse_policy(r#"{ "max_calls": 3 }"#).unwrap());
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = holder.write_slot();
            panic!("poison");
        }));
        assert_eq!(holder.snapshot().max_calls, Some(3));
        let mut slot = holder.write_slot();
        slot.policy.max_calls = Some(9);
        drop(slot);
        assert_eq!(holder.snapshot().max_calls, Some(9));
    }

    #[test]
    fn concurrent_readers_during_reload() {
        let dir = tmp_dir("concurrent");
        let path = dir.join("policy.json");
        write_policy(&path, r#"{ "max_calls": 1 }"#);
        let (policy, digest) = load_server_policy_with_digest(&path).unwrap();
        let holder = PolicyHolder::from_file(path.clone(), policy, digest);
        let stop = Arc::new(AtomicBool::new(false));
        let reads = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let holder = Arc::clone(&holder);
            let stop = Arc::clone(&stop);
            let reads = Arc::clone(&reads);
            handles.push(std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let _ = holder.snapshot();
                    reads.fetch_add(1, Ordering::Relaxed);
                }
            }));
        }

        for i in 0..20u64 {
            let tmp = dir.join(format!("p-{i}.tmp"));
            write_policy(&tmp, &format!(r#"{{ "max_calls": {} }}"#, i + 2));
            fs::rename(&tmp, &path).unwrap();
            holder.try_reload().unwrap();
        }
        stop.store(true, Ordering::SeqCst);
        for h in handles {
            h.join().unwrap();
        }
        assert!(reads.load(Ordering::Relaxed) > 0);
        assert_eq!(holder.snapshot().max_calls, Some(21));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn digest_prefix_is_control_safe() {
        let p = digest_prefix(
            "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        );
        assert!(p.starts_with("sha256:0123456789ab"));
        assert!(p.contains('…'));
    }

    #[test]
    fn audit_fail_closed_aborts_swap_on_audit_write_failure() {
        use crate::AuditLog;

        let dir = tmp_dir("audit-fail-closed");
        let policy_path = dir.join("policy.json");
        write_policy(&policy_path, r#"{ "max_calls": 1 }"#);
        let (policy, digest) = load_server_policy_with_digest(&policy_path).unwrap();
        let holder = PolicyHolder::from_file(policy_path.clone(), policy, digest.clone());

        let audit_path = dir.join("audit.jsonl");
        let log = AuditLog::open_with_chain(&audit_path, true).unwrap();
        // Inode-swap the audit file so the next durable write fails closed.
        let replacement = dir.join("audit-replacement.jsonl");
        fs::write(&replacement, "").unwrap();
        fs::rename(&replacement, &audit_path).unwrap();

        // Valid new policy on disk — would swap without audit-fail-closed.
        write_policy(&policy_path, r#"{ "max_calls": 99 }"#);
        let err = apply_policy_reload(
            &holder,
            Some(&log),
            true,
            None,
            Transport::Stdio,
        )
        .unwrap_err();
        assert!(
            err.contains("audit") || err.contains("fail-closed"),
            "{err}"
        );
        assert_eq!(
            holder.digest(),
            digest,
            "previous policy must stay active under --audit-fail-closed"
        );
        assert_eq!(holder.snapshot().max_calls, Some(1));

        let _ = fs::remove_dir_all(dir);
    }
}
