//! Cross-language HMAC-SHA256 approval receipts.
//!
//! Wire format and signing payload match `python/weave/governance.py`
//! (`ApprovalReceipt.signing_payload` / `verify_receipt`) exactly:
//! canonical sorted-key JSON (no signature field) → HMAC-SHA256 → lowercase hex.
//! Optional `expires_at` is included in the signed payload only when present
//! (so receipts minted without it remain interoperable).

use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::Sha256;

use crate::plan_hash::canonical_json;

type HmacSha256 = Hmac<Sha256>;

/// Immutable record that a specific plan hash was approved.
///
/// Matches Python `ApprovalReceipt` field names. Unknown JSON keys are rejected.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalReceipt {
    pub plan_hash: String,
    pub approved_at: String,
    #[serde(default)]
    pub approver: Option<String>,
    #[serde(default)]
    pub policy_id: Option<String>,
    #[serde(default)]
    pub allowed_writes: Vec<String>,
    #[serde(default)]
    pub signature: Option<String>,
    /// Optional RFC 3339 / ISO-8601 expiry. When set, it is part of the HMAC
    /// payload and receipts with `expires_at <= now` fail closed.
    #[serde(default)]
    pub expires_at: Option<String>,
}

/// Why receipt verification failed. Messages never include the secret or signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReceiptError {
    MissingSecret,
    EmptySecret,
    MissingSignature,
    InvalidHex,
    BadSignature,
    PlanHashMismatch,
    Expired,
    Malformed(String),
}

impl std::fmt::Display for ReceiptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingSecret => write!(f, "approval secret is not configured"),
            Self::EmptySecret => write!(f, "approval secret must not be empty"),
            Self::MissingSignature => write!(f, "approval receipt is missing a signature"),
            Self::InvalidHex => write!(f, "approval receipt signature is not valid hex"),
            Self::BadSignature => write!(f, "approval receipt signature is invalid"),
            Self::PlanHashMismatch => {
                write!(f, "approval receipt plan_hash does not match the live plan")
            }
            Self::Expired => write!(f, "approval receipt has expired"),
            Self::Malformed(msg) => write!(f, "malformed approval receipt: {msg}"),
        }
    }
}

impl ApprovalReceipt {
    /// Parse a receipt from a JSON value (`deny_unknown_fields`).
    pub fn from_value(value: &serde_json::Value) -> Result<Self, ReceiptError> {
        serde_json::from_value(value.clone()).map_err(|err| ReceiptError::Malformed(err.to_string()))
    }

    /// Canonical signing payload bytes (Python `ApprovalReceipt.signing_payload`).
    pub fn signing_payload(&self) -> Result<Vec<u8>, String> {
        let mut body = serde_json::json!({
            "plan_hash": self.plan_hash,
            "approved_at": self.approved_at,
            "approver": self.approver,
            "policy_id": self.policy_id,
            "allowed_writes": self.allowed_writes,
        });
        // Match Python: only include expires_at in the signed body when set.
        if let Some(expires_at) = &self.expires_at {
            body["expires_at"] = serde_json::Value::String(expires_at.clone());
        }
        canonical_json(&body)
    }

    /// Issue an HMAC-SHA256 signature for this receipt (tests / hosts).
    pub fn sign(&mut self, secret: &[u8]) -> Result<(), String> {
        if secret.is_empty() {
            return Err("signing secret must not be empty".into());
        }
        let payload = self.signing_payload()?;
        self.signature = Some(hmac_sha256_hex(secret, &payload)?);
        Ok(())
    }
}

/// Verify `receipt` against `expected_plan_hash` with HMAC secret `secret`.
///
/// Fail closed on missing/empty secret, missing/invalid signature, plan-hash
/// mismatch, expiry, or malformed fields. Signature comparison is constant-time.
pub fn verify_receipt(
    receipt: &ApprovalReceipt,
    expected_plan_hash: &str,
    secret: Option<&[u8]>,
) -> Result<(), ReceiptError> {
    verify_receipt_at(receipt, expected_plan_hash, secret, &now_utc())
}

/// Like [`verify_receipt`] but with an explicit clock (for expiry tests).
pub fn verify_receipt_at(
    receipt: &ApprovalReceipt,
    expected_plan_hash: &str,
    secret: Option<&[u8]>,
    now: &str,
) -> Result<(), ReceiptError> {
    // Plan-hash compare is also constant-time to avoid leaking the digest.
    if !constant_time_eq(receipt.plan_hash.as_bytes(), expected_plan_hash.as_bytes()) {
        return Err(ReceiptError::PlanHashMismatch);
    }

    let Some(secret) = secret else {
        return Err(ReceiptError::MissingSecret);
    };
    if secret.is_empty() {
        return Err(ReceiptError::EmptySecret);
    }

    let Some(signature) = receipt.signature.as_deref() else {
        return Err(ReceiptError::MissingSignature);
    };
    if !is_lowercase_hex(signature) || signature.len() != 64 {
        return Err(ReceiptError::InvalidHex);
    }

    let payload = receipt
        .signing_payload()
        .map_err(ReceiptError::Malformed)?;
    let expected = hmac_sha256_hex(secret, &payload).map_err(ReceiptError::Malformed)?;
    if !constant_time_eq(signature.as_bytes(), expected.as_bytes()) {
        return Err(ReceiptError::BadSignature);
    }

    if let Some(expires_at) = &receipt.expires_at {
        if !timestamp_still_valid(expires_at, now) {
            return Err(ReceiptError::Expired);
        }
    }

    Ok(())
}

fn hmac_sha256_hex(secret: &[u8], payload: &[u8]) -> Result<String, String> {
    let mut mac = HmacSha256::new_from_slice(secret).map_err(|_| "invalid HMAC key".to_string())?;
    mac.update(payload);
    let result = mac.finalize().into_bytes();
    let mut out = String::with_capacity(result.len() * 2);
    for byte in result {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

fn is_lowercase_hex(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Constant-time equality (length mismatch still walks the longer slice).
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

/// RFC 3339 / Python `_utc_now_iso` style timestamps (`...Z` or `...+00:00`).
/// Returns true when `expires_at` is strictly after `now` (fail closed on `<=`).
fn timestamp_still_valid(expires_at: &str, now: &str) -> bool {
    match (parse_rfc3339_secs(expires_at), parse_rfc3339_secs(now)) {
        (Some(exp), Some(now_secs)) => exp > now_secs,
        _ => false,
    }
}

fn parse_rfc3339_secs(s: &str) -> Option<i64> {
    // Accept: YYYY-MM-DDTHH:MM:SSZ and YYYY-MM-DDTHH:MM:SS+00:00 (and with fractional secs).
    let s = s.trim();
    let datetime = if let Some(rest) = s.strip_suffix('Z') {
        rest
    } else if let Some(rest) = s.strip_suffix("+00:00") {
        rest
    } else {
        s.strip_suffix("-00:00")?
    };
    // Drop fractional seconds if present.
    let datetime = match datetime.split_once('.') {
        Some((main, _)) => main,
        None => datetime,
    };
    let (date, time) = datetime.split_once('T')?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    if d.next().is_some() {
        return None;
    }
    let mut t = time.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let second: i64 = t.next()?.parse().ok()?;
    if t.next().is_some() {
        return None;
    }
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=60).contains(&second) {
        return None;
    }
    // Civil → Unix seconds (UTC), sufficient for expiry comparisons.
    Some(days_from_civil(year, month, day)? * 86_400 + hour * 3600 + minute * 60 + second)
}

/// Howard Hinnant civil-from-days inverse (UTC midnight → days since 1970-01-01).
fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    if !(0..=365).contains(&doy) {
        return None;
    }
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

fn now_utc() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_rfc3339_z(secs)
}

fn format_rfc3339_z(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let tod = unix_secs.rem_euclid(86_400);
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
    use serde_json::json;

    fn sample_receipt(sig: Option<&str>) -> ApprovalReceipt {
        ApprovalReceipt {
            plan_hash: "a".repeat(64),
            approved_at: "2024-01-15T12:00:00Z".into(),
            approver: Some("alice".into()),
            policy_id: Some("payments-v1".into()),
            allowed_writes: vec!["send_email".into()],
            signature: sig.map(str::to_string),
            expires_at: None,
        }
    }

    #[test]
    fn signs_and_verifies_round_trip() {
        let secret = b"super-secret";
        let mut receipt = sample_receipt(None);
        receipt.plan_hash = "b".repeat(64);
        receipt.sign(secret).unwrap();
        verify_receipt(&receipt, &receipt.plan_hash, Some(secret)).unwrap();
    }

    #[test]
    fn signing_payload_matches_python_field_set() {
        let receipt = sample_receipt(None);
        let payload = String::from_utf8(receipt.signing_payload().unwrap()).unwrap();
        // Sorted keys, compact separators, nulls for optional empties omitted only for expires_at.
        assert_eq!(
            payload,
            r#"{"allowed_writes":["send_email"],"approved_at":"2024-01-15T12:00:00Z","approver":"alice","plan_hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","policy_id":"payments-v1"}"#
        );
    }

    #[test]
    fn rejects_tampered_signature_wrong_hash_expired_and_unknown_fields() {
        let secret = b"super-secret";
        let mut receipt = sample_receipt(None);
        receipt.sign(secret).unwrap();

        let mut bad_sig = receipt.clone();
        bad_sig.signature = Some("ab".repeat(32));
        assert_eq!(
            verify_receipt(&bad_sig, &receipt.plan_hash, Some(secret)),
            Err(ReceiptError::BadSignature)
        );

        assert_eq!(
            verify_receipt(&receipt, &("c".repeat(64)), Some(secret)),
            Err(ReceiptError::PlanHashMismatch)
        );

        let mut expired = receipt.clone();
        expired.expires_at = Some("2020-01-01T00:00:00Z".into());
        expired.sign(secret).unwrap();
        assert_eq!(
            verify_receipt_at(
                &expired,
                &expired.plan_hash,
                Some(secret),
                "2024-01-15T12:00:00Z"
            ),
            Err(ReceiptError::Expired)
        );

        let err = ApprovalReceipt::from_value(&json!({
            "plan_hash": "a".repeat(64),
            "approved_at": "2024-01-15T12:00:00Z",
            "extra": true
        }))
        .unwrap_err();
        assert!(matches!(err, ReceiptError::Malformed(_)));
    }

    #[test]
    fn rejects_missing_empty_secret_and_invalid_hex() {
        let receipt = sample_receipt(Some(&"ab".repeat(32)));
        assert_eq!(
            verify_receipt(&receipt, &receipt.plan_hash, None),
            Err(ReceiptError::MissingSecret)
        );
        assert_eq!(
            verify_receipt(&receipt, &receipt.plan_hash, Some(b"")),
            Err(ReceiptError::EmptySecret)
        );
        let mut bad = receipt.clone();
        bad.signature = Some("zz".repeat(32));
        assert_eq!(
            verify_receipt(&bad, &bad.plan_hash, Some(b"secret")),
            Err(ReceiptError::InvalidHex)
        );
        let mut missing = receipt.clone();
        missing.signature = None;
        assert_eq!(
            verify_receipt(&missing, &missing.plan_hash, Some(b"secret")),
            Err(ReceiptError::MissingSignature)
        );
    }

    #[test]
    fn constant_time_eq_rejects_mismatches() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"Secret"));
        assert!(!constant_time_eq(b"secret", b"secre"));
    }

    #[test]
    fn error_display_never_echoes_secret_or_signature() {
        let secret = "PLANTED-HMAC-SECRET-do-not-leak";
        let sig = "aabbccdd".to_string() + &"ee".repeat(28);
        for err in [
            ReceiptError::MissingSecret,
            ReceiptError::EmptySecret,
            ReceiptError::MissingSignature,
            ReceiptError::InvalidHex,
            ReceiptError::BadSignature,
            ReceiptError::PlanHashMismatch,
            ReceiptError::Expired,
            ReceiptError::Malformed("bad field".into()),
        ] {
            let text = err.to_string();
            assert!(!text.contains(secret), "{text}");
            assert!(!text.contains(&sig), "{text}");
        }
    }
}
