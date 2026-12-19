//! Cross-language HMAC-SHA256 approval receipts.
//!
//! Wire format and signing payload match `python/weave/governance.py`
//! (`ApprovalReceipt.signing_payload` / `verify_receipt`) exactly:
//! canonical sorted-key JSON (no signature field) → HMAC-SHA256 → lowercase hex.
//! Optional `expires_at` is included in the signed payload only when present
//! (so receipts minted without it remain interoperable).

use std::time::{SystemTime, UNIX_EPOCH};

use hmac::{Hmac, KeyInit, Mac};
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
    /// `--receipt-max-ttl-secs` is set but the receipt omits `expires_at`.
    MissingExpiresAt,
    /// Receipt `expires_at` is farther ahead than `now + max_ttl_secs`.
    TtlTooLong,
    /// Active policy `policy_id` does not match the receipt's `policy_id`.
    PolicyIdMismatch,
    /// Plan write tool is absent from a non-empty receipt `allowed_writes`.
    WriteNotAllowed(String),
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
            Self::MissingExpiresAt => {
                write!(f, "approval receipt must include expires_at within the configured max TTL")
            }
            Self::TtlTooLong => {
                write!(f, "approval receipt expires_at exceeds the configured max TTL")
            }
            Self::PolicyIdMismatch => {
                write!(f, "approval receipt policy_id does not match the active policy")
            }
            Self::WriteNotAllowed(tool) => {
                write!(f, "tool `{tool}` is not in the receipt allowed_writes")
            }
            Self::Malformed(msg) => write!(f, "malformed approval receipt: {msg}"),
        }
    }
}

impl ApprovalReceipt {
    /// Parse a receipt from a JSON value (`deny_unknown_fields`).
    ///
    /// Error messages are structural only: they never echo caller-supplied
    /// string/number values (so a double-encoded receipt string that embeds a
    /// signature cannot leak into MCP errors or the audit log).
    pub fn from_value(value: &serde_json::Value) -> Result<Self, ReceiptError> {
        let Some(obj) = value.as_object() else {
            return Err(ReceiptError::Malformed(
                "approval_receipt must be a JSON object".into(),
            ));
        };
        const KNOWN: &[&str] = &[
            "plan_hash",
            "approved_at",
            "approver",
            "policy_id",
            "allowed_writes",
            "signature",
            "expires_at",
        ];
        for key in obj.keys() {
            if !KNOWN.contains(&key.as_str()) {
                return Err(ReceiptError::Malformed(
                    "invalid approval_receipt: unknown field".into(),
                ));
            }
        }
        let plan_hash = require_string(obj, "plan_hash")?;
        let approved_at = require_string(obj, "approved_at")?;
        let approver = optional_string(obj, "approver")?;
        let policy_id = optional_string(obj, "policy_id")?;
        let signature = optional_string(obj, "signature")?;
        let expires_at = optional_string(obj, "expires_at")?;
        let allowed_writes = match obj.get("allowed_writes") {
            None | Some(serde_json::Value::Null) => Vec::new(),
            Some(serde_json::Value::Array(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    let Some(text) = item.as_str() else {
                        return Err(ReceiptError::Malformed(
                            "invalid approval_receipt: missing or wrong-typed field".into(),
                        ));
                    };
                    out.push(text.to_string());
                }
                out
            }
            Some(_) => {
                return Err(ReceiptError::Malformed(
                    "invalid approval_receipt: missing or wrong-typed field".into(),
                ));
            }
        };
        Ok(Self {
            plan_hash,
            approved_at,
            approver,
            policy_id,
            allowed_writes,
            signature,
            expires_at,
        })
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

/// Maximum TTL accepted by [`sign_approval_receipt`] / CLI `--ttl-secs` (10 years).
pub const MAX_RECEIPT_TTL_SECS: u64 = 315_360_000;

/// Inputs for [`sign_approval_receipt`].
///
/// `plan_hash` is the bare 64-lowercase-hex digest (no `sha256:` prefix) that
/// appears on the wire in `ApprovalReceipt.plan_hash`.
#[derive(Clone, Debug)]
pub struct SignApprovalReceipt<'a> {
    pub plan_hash: &'a str,
    pub approved_by: &'a str,
    pub secret: &'a [u8],
    pub expires_at: Option<&'a str>,
    pub policy_id: Option<&'a str>,
    pub allowed_writes: &'a [String],
    /// Override wall clock for tests. When `None`, uses [`receipt_now_utc`].
    pub approved_at: Option<&'a str>,
}

/// Mint a signed [`ApprovalReceipt`] with the canonical HMAC-SHA256 format
/// (same payload as Python `issue_receipt` / TypeScript `mintApprovalReceipt`).
///
/// Validates inputs fail-closed (messages never include the secret):
/// - `plan_hash`: exactly 64 lowercase hex digits
/// - `approved_by`: non-empty, no leading/trailing whitespace, no control chars
/// - `secret`: non-empty
/// - `expires_at` (when set): strict RFC 3339
/// - `policy_id` (when set): non-empty after trim, no leading/trailing whitespace
/// - `allowed_writes`: non-empty tool names; deduplicated and sorted
pub fn sign_approval_receipt(args: SignApprovalReceipt<'_>) -> Result<ApprovalReceipt, ReceiptError> {
    if !is_lowercase_hex(args.plan_hash) || args.plan_hash.len() != 64 {
        return Err(ReceiptError::Malformed(
            "plan_hash must be 64 lowercase hex digits".into(),
        ));
    }
    let approved_by = validate_approver(args.approved_by)?;
    if args.secret.is_empty() {
        return Err(ReceiptError::EmptySecret);
    }
    let expires_at = match args.expires_at {
        None => None,
        Some(raw) => {
            if !is_valid_rfc3339(raw) {
                return Err(ReceiptError::Malformed(
                    "expires_at must be a strict RFC 3339 timestamp".into(),
                ));
            }
            Some(raw.to_string())
        }
    };
    let policy_id = match args.policy_id {
        None => None,
        Some(raw) => Some(validate_policy_id(raw)?),
    };
    let allowed_writes = normalize_allowed_writes(args.allowed_writes)?;
    let approved_at = match args.approved_at {
        Some(raw) => {
            if !is_valid_rfc3339(raw) {
                return Err(ReceiptError::Malformed(
                    "approved_at must be a strict RFC 3339 timestamp".into(),
                ));
            }
            raw.to_string()
        }
        None => receipt_now_utc(),
    };

    let mut receipt = ApprovalReceipt {
        plan_hash: args.plan_hash.to_string(),
        approved_at,
        approver: Some(approved_by),
        policy_id,
        allowed_writes,
        signature: None,
        expires_at,
    };
    receipt
        .sign(args.secret)
        .map_err(ReceiptError::Malformed)?;
    Ok(receipt)
}

/// Build `expires_at = now + ttl_secs` as strict RFC 3339 UTC (`…Z`).
///
/// `ttl_secs` must be in `1..=MAX_RECEIPT_TTL_SECS`.
pub fn expires_at_from_ttl_secs(ttl_secs: u64) -> Result<String, ReceiptError> {
    if !(1..=MAX_RECEIPT_TTL_SECS).contains(&ttl_secs) {
        return Err(ReceiptError::Malformed(format!(
            "ttl_secs must be in 1..={MAX_RECEIPT_TTL_SECS}"
        )));
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let exp = now.saturating_add(ttl_secs as i64);
    Ok(format_rfc3339_z(exp))
}

/// When `expected` is provided (non-empty after trim), require an exact
/// `receipt.policy_id` match (fail closed on omit/mismatch).
pub fn check_receipt_policy_id(
    receipt: &ApprovalReceipt,
    expected: &str,
) -> Result<(), ReceiptError> {
    if expected.trim().is_empty() || expected.trim() != expected {
        return Err(ReceiptError::Malformed(
            "expected policy_id must be non-empty without leading/trailing whitespace".into(),
        ));
    }
    match receipt.policy_id.as_deref() {
        Some(id) if id == expected => Ok(()),
        _ => Err(ReceiptError::PolicyIdMismatch),
    }
}

/// When `receipt.allowed_writes` is non-empty, every plan write tool must be
/// listed (empty `allowed_writes` is a no-op for backward compatibility).
pub fn check_receipt_allowed_writes(
    receipt: &ApprovalReceipt,
    plan_write_tools: &[String],
) -> Result<(), ReceiptError> {
    if receipt.allowed_writes.is_empty() {
        return Ok(());
    }
    let allowed: std::collections::BTreeSet<&str> =
        receipt.allowed_writes.iter().map(String::as_str).collect();
    for tool in plan_write_tools {
        if !allowed.contains(tool.as_str()) {
            return Err(ReceiptError::WriteNotAllowed(tool.clone()));
        }
    }
    Ok(())
}

fn validate_approver(raw: &str) -> Result<String, ReceiptError> {
    if raw.is_empty() || raw.trim() != raw {
        return Err(ReceiptError::Malformed(
            "approved_by must be non-empty without leading/trailing whitespace".into(),
        ));
    }
    if raw.chars().any(|c| c.is_control()) {
        return Err(ReceiptError::Malformed(
            "approved_by must not contain control characters".into(),
        ));
    }
    Ok(raw.to_string())
}

fn validate_policy_id(raw: &str) -> Result<String, ReceiptError> {
    if raw.is_empty() || raw.trim().is_empty() || raw.trim() != raw {
        return Err(ReceiptError::Malformed(
            "policy_id must be non-empty without leading/trailing whitespace".into(),
        ));
    }
    if raw.chars().any(|c| c.is_control()) {
        return Err(ReceiptError::Malformed(
            "policy_id must not contain control characters".into(),
        ));
    }
    Ok(raw.to_string())
}

fn normalize_allowed_writes(tools: &[String]) -> Result<Vec<String>, ReceiptError> {
    let mut out: Vec<String> = Vec::new();
    for tool in tools {
        if tool.is_empty() || tool.trim() != tool {
            return Err(ReceiptError::Malformed(
                "allowed_writes tool names must be non-empty without leading/trailing whitespace"
                    .into(),
            ));
        }
        if tool.chars().any(|c| c.is_control()) {
            return Err(ReceiptError::Malformed(
                "allowed_writes tool names must not contain control characters".into(),
            ));
        }
        out.push(tool.clone());
    }
    out.sort();
    out.dedup();
    Ok(out)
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

/// When `max_ttl_secs` is configured, require `expires_at` and reject receipts
/// whose expiry is farther than `now + max_ttl_secs` (fail closed).
pub fn check_receipt_max_ttl(
    receipt: &ApprovalReceipt,
    max_ttl_secs: u64,
    now: &str,
) -> Result<(), ReceiptError> {
    let Some(expires_at) = &receipt.expires_at else {
        return Err(ReceiptError::MissingExpiresAt);
    };
    let Some(exp) = parse_rfc3339_secs(expires_at) else {
        // Unparseable expiry is already fail-closed via Expired in verify; keep
        // structural messaging here without echoing the raw timestamp.
        return Err(ReceiptError::Expired);
    };
    let Some(now_secs) = parse_rfc3339_secs(now) else {
        return Err(ReceiptError::Expired);
    };
    let max_allowed = now_secs.saturating_add(max_ttl_secs as i64);
    if exp > max_allowed {
        return Err(ReceiptError::TtlTooLong);
    }
    Ok(())
}

/// Lowercase hex SHA-256 of a receipt signature (for single-use ledgers).
///
/// Never store the raw HMAC signature; only this digest is safe to persist.
pub fn receipt_signature_digest(signature: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(signature.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Current UTC time as RFC 3339 with a trailing `Z` (second resolution).
pub fn receipt_now_utc() -> String {
    now_utc()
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

fn require_string(
    obj: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<String, ReceiptError> {
    match obj.get(key) {
        Some(serde_json::Value::String(text)) => Ok(text.clone()),
        _ => Err(ReceiptError::Malformed(
            "invalid approval_receipt: missing or wrong-typed field".into(),
        )),
    }
}

fn optional_string(
    obj: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<String>, ReceiptError> {
    match obj.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(ReceiptError::Malformed(
            "invalid approval_receipt: missing or wrong-typed field".into(),
        )),
    }
}

/// Parse a strict RFC 3339 timestamp to UTC unix seconds.
///
/// Accepts exact `YYYY-MM-DDTHH:MM:SS[.d+](Z|±HH:MM)` with ASCII digits only
/// (`0..=9`), fixed-width fields, uppercase `T`/`Z`, year `0001..=9999`, and
/// Gregorian calendar validation. Optional fractional seconds require ≥1 ASCII
/// digit after `.` (truncated for epoch seconds). Leap second `:60` is accepted
/// and maps to the following UTC second. Rejects whitespace, leading `+/-` on
/// the year, Unicode digits, missing timezone, lowercase `t`/`z`, and malformed
/// offsets.
pub fn parse_rfc3339_utc_secs(s: &str) -> Option<i64> {
    parse_rfc3339_secs(s)
}

/// True when `s` is a strict RFC 3339 timestamp (see [`parse_rfc3339_utc_secs`]).
pub fn is_valid_rfc3339(s: &str) -> bool {
    parse_rfc3339_secs(s).is_some()
}

/// Parse exactly `len` ASCII decimal digits (`0..=9`) into an `i64`.
fn ascii_digits(s: &str, len: usize) -> Option<i64> {
    if s.len() != len || !s.as_bytes().iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn parse_rfc3339_secs(s: &str) -> Option<i64> {
    // No leading/trailing whitespace; exact grammar only.
    if s.is_empty() || s.as_bytes().iter().any(|b| b.is_ascii_whitespace()) {
        return None;
    }
    let (datetime, offset_secs) = split_rfc3339_offset(s)?;
    // Optional fractional seconds: if `.` is present it MUST be followed by
    // one or more ASCII digits. Fractions are truncated for epoch seconds.
    let datetime = match datetime.split_once('.') {
        Some((main, frac)) => {
            if frac.is_empty() || !frac.as_bytes().iter().all(|b| b.is_ascii_digit()) {
                return None;
            }
            main
        }
        None => datetime,
    };
    let (date, time) = datetime.split_once('T')?;
    let mut d = date.split('-');
    let year = ascii_digits(d.next()?, 4)?;
    let month = ascii_digits(d.next()?, 2)?;
    let day = ascii_digits(d.next()?, 2)?;
    if d.next().is_some() {
        return None;
    }
    if !(1..=9999).contains(&year) {
        return None;
    }
    let mut t = time.split(':');
    let hour = ascii_digits(t.next()?, 2)?;
    let minute = ascii_digits(t.next()?, 2)?;
    let second = ascii_digits(t.next()?, 2)?;
    if t.next().is_some() {
        return None;
    }
    if !(1..=12).contains(&month) {
        return None;
    }
    let dim = days_in_month(year, month);
    if day < 1 || day > dim {
        return None;
    }
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=60).contains(&second) {
        return None;
    }
    // Civil local → Unix, then subtract the offset to get UTC.
    let local =
        days_from_civil(year, month, day)? * 86_400 + hour * 3600 + minute * 60 + second;
    Some(local - offset_secs)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Split `YYYY-MM-DDTHH:MM:SS[.fff](Z|±HH:MM)` into `(datetime_without_offset, offset_secs)`.
/// `offset_secs` is east-of-UTC (positive for `+05:30`).
fn split_rfc3339_offset(s: &str) -> Option<(&str, i64)> {
    if let Some(rest) = s.strip_suffix('Z') {
        return Some((rest, 0));
    }
    // Find the last `+` or `-` that introduces a timezone offset (after the `T`).
    // Uppercase `T` only — lowercase `t` / missing separator fail closed.
    let t_pos = s.find('T')?;
    let after_t = &s[t_pos + 1..];
    let rel = after_t.rfind(['+', '-'])?;
    let abs_idx = t_pos + 1 + rel;
    let sign_ch = s.as_bytes().get(abs_idx).copied()?;
    let sign = if sign_ch == b'+' {
        1i64
    } else if sign_ch == b'-' {
        -1i64
    } else {
        return None;
    };
    let datetime = &s[..abs_idx];
    let offset = &s[abs_idx + 1..];
    let (oh, om) = offset.split_once(':')?;
    let oh = ascii_digits(oh, 2)?;
    let om = ascii_digits(om, 2)?;
    if !(0..=23).contains(&oh) || !(0..=59).contains(&om) {
        return None;
    }
    Some((datetime, sign * (oh * 3600 + om * 60)))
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

    /// Shared CLI-shaped fixture (`tests/fixtures/cli_signed_receipt.json`).
    #[test]
    fn cli_signed_receipt_fixture_verifies_cross_language() {
        const SECRET: &[u8] = b"cross-lang-golden-secret-v1";
        let raw = include_str!("../../../tests/fixtures/cli_signed_receipt.json");
        let doc: serde_json::Value = serde_json::from_str(raw).expect("fixture json");
        let mut clean = doc.as_object().unwrap().clone();
        clean.remove("_meta");
        let receipt = ApprovalReceipt::from_value(&serde_json::Value::Object(clean)).unwrap();
        verify_receipt(&receipt, &receipt.plan_hash, Some(SECRET)).unwrap();
        check_receipt_policy_id(&receipt, "prod-v1").unwrap();
        check_receipt_allowed_writes(&receipt, &["close_ticket".into()]).unwrap();

        // Remint via sign_approval_receipt must match the fixture signature.
        let writes = vec!["close_ticket".to_string()];
        let minted = sign_approval_receipt(SignApprovalReceipt {
            plan_hash: &receipt.plan_hash,
            approved_by: "alice",
            secret: SECRET,
            expires_at: receipt.expires_at.as_deref(),
            policy_id: Some("prod-v1"),
            allowed_writes: &writes,
            approved_at: Some("2024-01-15T12:00:00Z"),
        })
        .unwrap();
        assert_eq!(minted.signature, receipt.signature);
    }

    #[test]
    fn sign_approval_receipt_matches_golden_and_rejects_bad_inputs() {
        const SECRET: &[u8] = b"cross-lang-golden-secret-v1";
        const EXPECTED_SIG: &str =
            "cedb2535023fb8db0f8bf50b5d50b789ef7f2584f77a3d07951117e13e1fcc9f";
        let writes = vec!["send_email".to_string()];
        let receipt = sign_approval_receipt(SignApprovalReceipt {
            plan_hash: &"a".repeat(64),
            approved_by: "alice",
            secret: SECRET,
            expires_at: None,
            policy_id: Some("payments-v1"),
            allowed_writes: &writes,
            approved_at: Some("2024-01-15T12:00:00Z"),
        })
        .unwrap();
        assert_eq!(receipt.signature.as_deref(), Some(EXPECTED_SIG));
        verify_receipt(&receipt, &receipt.plan_hash, Some(SECRET)).unwrap();

        // Dedup + sort allowed_writes.
        let messy = vec![
            "close".to_string(),
            "send_email".to_string(),
            "close".to_string(),
        ];
        let sorted = sign_approval_receipt(SignApprovalReceipt {
            plan_hash: &"b".repeat(64),
            approved_by: "bob",
            secret: SECRET,
            expires_at: Some("2099-01-01T00:00:00Z"),
            policy_id: None,
            allowed_writes: &messy,
            approved_at: Some("2024-01-15T12:00:00Z"),
        })
        .unwrap();
        assert_eq!(
            sorted.allowed_writes,
            vec!["close".to_string(), "send_email".to_string()]
        );

        assert!(matches!(
            sign_approval_receipt(SignApprovalReceipt {
                plan_hash: &"a".repeat(64),
                approved_by: " alice",
                secret: SECRET,
                expires_at: None,
                policy_id: None,
                allowed_writes: &[],
                approved_at: None,
            }),
            Err(ReceiptError::Malformed(_))
        ));
        assert!(matches!(
            sign_approval_receipt(SignApprovalReceipt {
                plan_hash: &"a".repeat(64),
                approved_by: "alice",
                secret: b"",
                expires_at: None,
                policy_id: None,
                allowed_writes: &[],
                approved_at: None,
            }),
            Err(ReceiptError::EmptySecret)
        ));
        assert!(matches!(
            sign_approval_receipt(SignApprovalReceipt {
                plan_hash: &"a".repeat(64),
                approved_by: "alice",
                secret: SECRET,
                expires_at: Some("not-rfc3339"),
                policy_id: None,
                allowed_writes: &[],
                approved_at: None,
            }),
            Err(ReceiptError::Malformed(_))
        ));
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

    /// Shared cross-language golden vector (Rust + Python + TypeScript SDK).
    /// Inputs and secret must produce this exact lowercase hex HMAC-SHA256.
    #[test]
    fn cross_language_golden_hmac_vector() {
        const SECRET: &[u8] = b"cross-lang-golden-secret-v1";
        const EXPECTED_SIG: &str =
            "cedb2535023fb8db0f8bf50b5d50b789ef7f2584f77a3d07951117e13e1fcc9f";
        let mut receipt = sample_receipt(None);
        receipt.sign(SECRET).unwrap();
        assert_eq!(receipt.signature.as_deref(), Some(EXPECTED_SIG));
        verify_receipt(&receipt, &receipt.plan_hash, Some(SECRET)).unwrap();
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
            ReceiptError::MissingExpiresAt,
            ReceiptError::TtlTooLong,
            ReceiptError::PolicyIdMismatch,
            ReceiptError::WriteNotAllowed("close".into()),
            ReceiptError::Malformed("bad field".into()),
        ] {
            let text = err.to_string();
            assert!(!text.contains(secret), "{text}");
            assert!(!text.contains(&sig), "{text}");
        }
    }

    #[test]
    fn max_ttl_requires_expires_at_and_rejects_too_long() {
        let mut receipt = sample_receipt(None);
        receipt.sign(b"secret").unwrap();
        let now = "2024-01-15T12:00:00Z";
        assert_eq!(
            check_receipt_max_ttl(&receipt, 3600, now),
            Err(ReceiptError::MissingExpiresAt)
        );

        receipt.expires_at = Some("2024-01-15T14:00:00Z".into()); // 2h ahead
        receipt.sign(b"secret").unwrap();
        assert_eq!(
            check_receipt_max_ttl(&receipt, 3600, now),
            Err(ReceiptError::TtlTooLong)
        );

        receipt.expires_at = Some("2024-01-15T12:30:00Z".into()); // 30m ahead
        receipt.sign(b"secret").unwrap();
        assert!(check_receipt_max_ttl(&receipt, 3600, now).is_ok());
    }

    #[test]
    fn signature_digest_is_stable_lowercase_hex() {
        let digest = receipt_signature_digest("ab".repeat(32).as_str());
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        assert_eq!(digest, receipt_signature_digest("ab".repeat(32).as_str()));
    }

    #[test]
    fn from_value_never_echoes_planted_signature_or_wrong_typed_values() {
        let planted_sig = "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef9999";
        // Double-encoded receipt string (common client mistake).
        let as_string = json!(format!(
            r#"{{"plan_hash":"{}","approved_at":"2024-01-15T12:00:00Z","signature":"{planted_sig}"}}"#,
            "a".repeat(64)
        ));
        let err = ApprovalReceipt::from_value(&as_string).unwrap_err().to_string();
        assert!(err.contains("must be a JSON object"), "{err}");
        assert!(!err.contains(planted_sig), "leaked signature in: {err}");
        assert!(!err.contains("deadbeef"), "leaked signature fragment in: {err}");

        // Wrong-typed signature (integer) — must not echo the number either.
        let wrong_sig = json!({
            "plan_hash": "a".repeat(64),
            "approved_at": "2024-01-15T12:00:00Z",
            "signature": 42
        });
        let err = ApprovalReceipt::from_value(&wrong_sig).unwrap_err().to_string();
        assert!(err.contains("missing or wrong-typed field"), "{err}");
        assert!(!err.contains("42"), "leaked typed value in: {err}");

        // Wrong-typed allowed_writes containing a planted secret string.
        let planted = "PLANTED-ALLOWED-WRITES-SECRET-do-not-leak";
        let wrong_writes = json!({
            "plan_hash": "a".repeat(64),
            "approved_at": "2024-01-15T12:00:00Z",
            "allowed_writes": planted
        });
        let err = ApprovalReceipt::from_value(&wrong_writes).unwrap_err().to_string();
        assert!(err.contains("missing or wrong-typed field"), "{err}");
        assert!(!err.contains(planted), "leaked planted value in: {err}");

        // Unknown field — structural message only.
        let unknown = json!({
            "plan_hash": "a".repeat(64),
            "approved_at": "2024-01-15T12:00:00Z",
            "evil": planted_sig
        });
        let err = ApprovalReceipt::from_value(&unknown).unwrap_err().to_string();
        assert!(err.contains("unknown field"), "{err}");
        assert!(!err.contains(planted_sig), "leaked signature in: {err}");
    }

    #[test]
    fn rfc3339_offsets_convert_to_utc_and_reject_invalid() {
        // 2024-01-15T12:00:00Z == 2024-01-15T17:30:00+05:30 == 2024-01-15T08:00:00-04:00
        let z = parse_rfc3339_secs("2024-01-15T12:00:00Z").unwrap();
        let plus = parse_rfc3339_secs("2024-01-15T17:30:00+05:30").unwrap();
        let minus = parse_rfc3339_secs("2024-01-15T08:00:00-04:00").unwrap();
        assert_eq!(z, plus);
        assert_eq!(z, minus);

        assert!(parse_rfc3339_secs("2024-01-15T12:00:00+25:00").is_none());
        assert!(parse_rfc3339_secs("2024-01-15T12:00:00-99:99").is_none());
        assert!(parse_rfc3339_secs("not-a-timestamp").is_none());
        assert!(parse_rfc3339_secs("2024-01-15T12:00:00").is_none());

        // Invalid calendar days must fail closed (no month rollover).
        assert!(parse_rfc3339_secs("2027-02-29T00:00:00Z").is_none());
        assert!(parse_rfc3339_secs("2099-04-31T00:00:00Z").is_none());
        assert!(parse_rfc3339_secs("2099-06-31T00:00:00Z").is_none());
        assert!(parse_rfc3339_secs("2024-02-29T00:00:00Z").is_some()); // leap year
        assert!(parse_rfc3339_secs("2000-02-29T00:00:00Z").is_some());

        // Offset-aware expiry still works against a Z "now".
        let mut receipt = sample_receipt(None);
        receipt.expires_at = Some("2024-01-15T17:30:00+05:30".into());
        receipt.sign(b"secret").unwrap();
        assert_eq!(
            verify_receipt_at(
                &receipt,
                &receipt.plan_hash,
                Some(b"secret"),
                "2024-01-15T12:00:00Z"
            ),
            Err(ReceiptError::Expired)
        );
        assert!(verify_receipt_at(
            &receipt,
            &receipt.plan_hash,
            Some(b"secret"),
            "2024-01-15T11:59:59Z"
        )
        .is_ok());
    }

    /// Shared fixture consumed by Rust, Python, and TypeScript SDK tests.
    #[test]
    fn rfc3339_shared_golden_vectors() {
        let raw = include_str!("../../../tests/fixtures/rfc3339_vectors.json");
        let doc: serde_json::Value = serde_json::from_str(raw).expect("rfc3339_vectors.json");
        let valid = doc["valid"].as_array().expect("valid array");
        let invalid = doc["invalid"].as_array().expect("invalid array");

        for case in valid {
            let id = case["id"].as_str().unwrap_or("?");
            let input = case["input"].as_str().expect("valid.input");
            let expected = case["epoch_secs"].as_i64().expect("valid.epoch_secs");
            let got = parse_rfc3339_secs(input);
            assert_eq!(
                got,
                Some(expected),
                "valid vector {id:?} input={input:?} got={got:?} expected={expected}"
            );
        }
        for case in invalid {
            let id = case["id"].as_str().unwrap_or("?");
            let input = case["input"].as_str().expect("invalid.input");
            assert!(
                parse_rfc3339_secs(input).is_none(),
                "invalid vector {id:?} unexpectedly accepted input={input:?}"
            );
        }
    }
}
