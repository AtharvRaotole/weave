//! Tamper-evident SHA-256 hash-chain primitives for weave-mcp audit JSONL.
//!
//! Shared by `weave-mcp --audit-chain` and `weave audit --verify-chain` so both
//! sides compute identical digests. Hashing reuses [`crate::plan_hash::canonical_json`]
//! (sorted object keys, compact separators, no NaN). Error messages are
//! structural only — they never echo raw line bytes or field values.

use serde_json::{Map, Value as Json};
use sha2::{Digest, Sha256};

use crate::plan_hash::canonical_json;

/// Genesis `prev_hash` for the first audit entry (`seq == 1`).
pub const AUDIT_CHAIN_GENESIS_HASH: &str =
    "sha256:0000000000000000000000000000000000000000000000000000000000000000";

/// Why an audit-chain check failed. Display text never includes field values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuditChainError {
    /// `line_no` is 1-based physical line number for operator clarity.
    NotObject { line_no: u64 },
    MissingSeq { line_no: u64 },
    WrongSeq { line_no: u64 },
    SeqOverflow { line_no: u64 },
    MissingPrevHash { line_no: u64 },
    WrongPrevHash { line_no: u64 },
    MissingEntryHash { line_no: u64 },
    MalformedHash { line_no: u64 },
    EntryHashMismatch { line_no: u64 },
    Canonicalize { line_no: u64 },
}

impl std::fmt::Display for AuditChainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotObject { line_no } => {
                write!(f, "audit chain line {line_no}: expected a JSON object")
            }
            Self::MissingSeq { line_no } => {
                write!(f, "audit chain line {line_no}: missing or wrong-typed seq")
            }
            Self::WrongSeq { line_no } => {
                write!(f, "audit chain line {line_no}: seq mismatch")
            }
            Self::SeqOverflow { line_no } => {
                write!(f, "audit chain line {line_no}: seq overflow")
            }
            Self::MissingPrevHash { line_no } => {
                write!(
                    f,
                    "audit chain line {line_no}: missing or wrong-typed prev_hash"
                )
            }
            Self::WrongPrevHash { line_no } => {
                write!(f, "audit chain line {line_no}: prev_hash mismatch")
            }
            Self::MissingEntryHash { line_no } => {
                write!(
                    f,
                    "audit chain line {line_no}: missing or wrong-typed entry_hash"
                )
            }
            Self::MalformedHash { line_no } => {
                write!(
                    f,
                    "audit chain line {line_no}: malformed sha256 hash format"
                )
            }
            Self::EntryHashMismatch { line_no } => {
                write!(f, "audit chain line {line_no}: entry_hash mismatch")
            }
            Self::Canonicalize { line_no } => {
                write!(
                    f,
                    "audit chain line {line_no}: failed to canonicalize entry"
                )
            }
        }
    }
}

impl std::error::Error for AuditChainError {}

/// True when `s` is exactly `sha256:` + 64 lowercase hex digits.
pub fn is_audit_chain_hash(s: &str) -> bool {
    let Some(hex) = s.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Canonical SHA-256 digest of an audit event object, excluding `"entry_hash"`.
///
/// Format: `"sha256:<64 lowercase hex>"`.
pub fn compute_audit_entry_hash(obj: &Map<String, Json>) -> Result<String, String> {
    let mut view = Map::new();
    for (k, v) in obj {
        if k == "entry_hash" {
            continue;
        }
        view.insert(k.clone(), v.clone());
    }
    let bytes = canonical_json(&Json::Object(view))?;
    Ok(format_sha256_prefixed(&bytes))
}

/// Compute the entry hash for a JSON value that must be an object.
pub fn compute_audit_entry_hash_value(value: &Json) -> Result<String, String> {
    let Some(obj) = value.as_object() else {
        return Err("expected a JSON object".into());
    };
    compute_audit_entry_hash(obj)
}

fn format_sha256_prefixed(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    format!("sha256:{hex}")
}

/// SHA-256 digest of raw bytes as `sha256:<64 lowercase hex>`.
///
/// Used by `weave-mcp --audit-chain` to fingerprint the exact on-disk bytes of
/// the last verified JSONL entry (including its trailing newline) so under-lock
/// catch-up can detect truncate-and-pad / in-place overwrite of the tail.
pub fn sha256_hex_prefixed(data: &[u8]) -> String {
    format_sha256_prefixed(data)
}

/// Verify one chained audit object against the expected sequence position.
///
/// On success returns the verified `entry_hash` (to become the next
/// `prev_hash`). Never echoes raw field values.
pub fn verify_audit_chain_entry(
    line_no: u64,
    obj: &Map<String, Json>,
    expected_seq: u64,
    expected_prev_hash: &str,
) -> Result<String, AuditChainError> {
    // Overflow guard for callers that would ask for seq beyond u64::MAX.
    if expected_seq == 0 {
        return Err(AuditChainError::SeqOverflow { line_no });
    }

    let seq = match obj.get("seq") {
        Some(Json::Number(n)) => n
            .as_u64()
            .ok_or(AuditChainError::MissingSeq { line_no })?,
        Some(_) | None => return Err(AuditChainError::MissingSeq { line_no }),
    };
    if seq != expected_seq {
        return Err(AuditChainError::WrongSeq { line_no });
    }

    let prev_hash = match obj.get("prev_hash") {
        Some(Json::String(s)) => s.as_str(),
        Some(_) | None => return Err(AuditChainError::MissingPrevHash { line_no }),
    };
    if !is_audit_chain_hash(prev_hash) {
        return Err(AuditChainError::MalformedHash { line_no });
    }
    if prev_hash != expected_prev_hash {
        return Err(AuditChainError::WrongPrevHash { line_no });
    }

    let entry_hash = match obj.get("entry_hash") {
        Some(Json::String(s)) => s.as_str(),
        Some(_) | None => return Err(AuditChainError::MissingEntryHash { line_no }),
    };
    if !is_audit_chain_hash(entry_hash) {
        return Err(AuditChainError::MalformedHash { line_no });
    }

    let computed = compute_audit_entry_hash(obj).map_err(|_| AuditChainError::Canonicalize {
        line_no,
    })?;
    if computed != entry_hash {
        return Err(AuditChainError::EntryHashMismatch { line_no });
    }

    Ok(entry_hash.to_string())
}

/// Verify a JSON value that must be an object.
pub fn verify_audit_chain_value(
    line_no: u64,
    value: &Json,
    expected_seq: u64,
    expected_prev_hash: &str,
) -> Result<String, AuditChainError> {
    let Some(obj) = value.as_object() else {
        return Err(AuditChainError::NotObject { line_no });
    };
    verify_audit_chain_entry(line_no, obj, expected_seq, expected_prev_hash)
}

/// Next sequence number after a verified `seq`, or overflow error.
pub fn next_audit_seq(seq: u64, line_no: u64) -> Result<u64, AuditChainError> {
    seq.checked_add(1)
        .ok_or(AuditChainError::SeqOverflow { line_no })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_obj(seq: u64, prev: &str, decision: &str) -> Map<String, Json> {
        let mut obj = json!({
            "ts": "2024-01-15T12:00:00Z",
            "transport": "stdio",
            "event": "weave_run",
            "decision": decision,
            "duration_ms": 1,
            "seq": seq,
            "prev_hash": prev,
        })
        .as_object()
        .unwrap()
        .clone();
        let hash = compute_audit_entry_hash(&obj).unwrap();
        obj.insert("entry_hash".into(), Json::String(hash));
        obj
    }

    #[test]
    fn genesis_and_chain_round_trip() {
        assert!(is_audit_chain_hash(AUDIT_CHAIN_GENESIS_HASH));
        let e1 = sample_obj(1, AUDIT_CHAIN_GENESIS_HASH, "allowed");
        let h1 = verify_audit_chain_entry(1, &e1, 1, AUDIT_CHAIN_GENESIS_HASH).unwrap();
        let e2 = sample_obj(2, &h1, "denied");
        let h2 = verify_audit_chain_entry(2, &e2, 2, &h1).unwrap();
        assert!(is_audit_chain_hash(&h2));
        assert_ne!(h1, h2);
    }

    #[test]
    fn tampered_field_breaks_entry_hash() {
        let mut e1 = sample_obj(1, AUDIT_CHAIN_GENESIS_HASH, "denied");
        e1.insert("decision".into(), Json::String("allowed".into()));
        let err = verify_audit_chain_entry(1, &e1, 1, AUDIT_CHAIN_GENESIS_HASH).unwrap_err();
        assert!(matches!(err, AuditChainError::EntryHashMismatch { .. }));
        assert!(!err.to_string().contains("allowed"));
        assert!(!err.to_string().contains("denied"));
    }

    #[test]
    fn wrong_seq_and_prev_hash_fail_closed() {
        let e1 = sample_obj(1, AUDIT_CHAIN_GENESIS_HASH, "allowed");
        let h1 = e1.get("entry_hash").unwrap().as_str().unwrap().to_string();
        let e2 = sample_obj(3, &h1, "allowed");
        assert!(matches!(
            verify_audit_chain_entry(2, &e2, 2, &h1),
            Err(AuditChainError::WrongSeq { .. })
        ));
        let e2b = sample_obj(2, AUDIT_CHAIN_GENESIS_HASH, "allowed");
        assert!(matches!(
            verify_audit_chain_entry(2, &e2b, 2, &h1),
            Err(AuditChainError::WrongPrevHash { .. })
        ));
    }

    #[test]
    fn uppercase_hash_rejected() {
        let mut e1 = sample_obj(1, AUDIT_CHAIN_GENESIS_HASH, "allowed");
        let upper = e1
            .get("entry_hash")
            .unwrap()
            .as_str()
            .unwrap()
            .to_ascii_uppercase()
            .replacen("SHA256:", "sha256:", 1);
        // Force uppercase hex digits while keeping prefix.
        let hex = e1.get("entry_hash").unwrap().as_str().unwrap();
        let upper_hex = format!(
            "sha256:{}",
            hex.strip_prefix("sha256:").unwrap().to_ascii_uppercase()
        );
        e1.insert("entry_hash".into(), Json::String(upper_hex));
        let err = verify_audit_chain_entry(1, &e1, 1, AUDIT_CHAIN_GENESIS_HASH).unwrap_err();
        assert!(matches!(err, AuditChainError::MalformedHash { .. }), "{err}");
        let _ = upper;
    }

    #[test]
    fn entry_hash_omitted_from_digest_input() {
        let mut e1 = sample_obj(1, AUDIT_CHAIN_GENESIS_HASH, "allowed");
        let h = e1.get("entry_hash").unwrap().clone();
        // Recomputing with entry_hash present must match stored hash.
        assert_eq!(compute_audit_entry_hash(&e1).unwrap(), h.as_str().unwrap());
        e1.remove("entry_hash");
        assert_eq!(compute_audit_entry_hash(&e1).unwrap(), h.as_str().unwrap());
    }
}
