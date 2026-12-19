//! `weave audit <PATH>` — validate and summarize weave-mcp JSONL audit logs.
//!
//! Schema matches `crates/weave-mcp/src/audit.rs` exactly. Fail closed on
//! non-regular files (FIFO / directory / device), oversized lines, and any
//! malformed or invalid-schema line — without echoing raw line contents.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde_json::{json, Map, Value as Json};
use weave::{
    is_audit_chain_hash, next_audit_seq, parse_checkpoint_anchor_reader, parse_head_anchor_bytes,
    verify_audit_chain_value, AuditAnchor, AUDIT_CHAIN_GENESIS_HASH, MAX_HEAD_ANCHOR_BYTES,
};

use crate::fsutil::{self, BoundedReadError, RegularFileError};

/// Max bytes per JSONL line (exclusive of trailing newline).
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditFormat {
    Text,
    Json,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecisionFilter {
    Allowed,
    Denied,
    Error,
}

impl DecisionFilter {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Denied => "denied",
            Self::Error => "error",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "allowed" => Ok(Self::Allowed),
            "denied" => Ok(Self::Denied),
            "error" => Ok(Self::Error),
            other => Err(format!(
                "unknown --filter-decision `{other}` (expected allowed|denied|error)"
            )),
        }
    }
}

#[derive(Clone, Debug)]
struct AuditEvent {
    ts: String,
    decision: String,
    approved_by: Option<String>,
    violations: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct AuditSummary {
    pub total_events: usize,
    pub filtered_events: usize,
    pub filter: Option<DecisionFilter>,
    pub by_decision: BTreeMap<String, usize>,
    pub by_approved_by: BTreeMap<String, usize>,
    pub violation_counts: BTreeMap<String, usize>,
    pub first_timestamp: Option<String>,
    pub last_timestamp: Option<String>,
    /// True when the matching (post-filter) set contains at least one denied event.
    pub has_denied: bool,
    /// Set when `--verify-chain` was requested and the full raw sequence verified.
    pub chain_verified: Option<bool>,
    /// Head `entry_hash` when chain verified (genesis sentinel when empty).
    pub chain_head: Option<String>,
    /// Number of chained entries verified (equals total non-empty JSON objects).
    pub chain_entries: Option<usize>,
    /// Last verified `seq` when chain verified (`0` when the log is empty).
    pub chain_last_seq: Option<u64>,
    /// Set to `true` when `--anchor` / `--checkpoint` was given and verified.
    pub anchor_verified: Option<bool>,
    /// Set to `true` when `--expected-head` / `--head-anchor` was given and matched.
    pub expected_head_verified: Option<bool>,
}

/// Optional external anchors for `--verify-chain`.
#[derive(Clone, Debug, Default)]
pub struct ChainAnchorOpts {
    /// Require the verified final `chain_head` equal this digest.
    pub expected_head: Option<String>,
    /// Require final `(chain_last_seq, chain_head)` equal this pin (from `--head-anchor`).
    pub head_anchor: Option<(u64, String)>,
    /// Require entry `seq` to have this verified `entry_hash` (and that the log reaches it).
    pub anchor: Option<(u64, String)>,
    /// Mid-chain pins from `--checkpoint` JSONL (strictly increasing `seq >= 1`).
    pub checkpoints: Vec<(u64, String)>,
}

/// Parse `--expected-head sha256:<64 lowercase hex>`.
pub fn parse_expected_head(value: &str) -> Result<String, String> {
    if is_audit_chain_hash(value) {
        Ok(value.to_string())
    } else {
        Err(
            "malformed --expected-head (expected sha256: followed by 64 lowercase hex digits)"
                .into(),
        )
    }
}

/// Load a head-anchor file (`{"seq":N,"hash":"sha256:…"}`) via hardened IO.
pub fn load_head_anchor_file(path: &Path) -> Result<AuditAnchor, String> {
    let bytes = fsutil::read_regular_file_bounded(path, MAX_HEAD_ANCHOR_BYTES as u64).map_err(
        |err| match err {
            BoundedReadError::Directory => {
                format!("head anchor `{}` is a directory", path.display())
            }
            BoundedReadError::NotRegular => {
                format!("head anchor `{}` is not a regular file", path.display())
            }
            BoundedReadError::Unreadable => {
                format!("head anchor `{}` is unreadable", path.display())
            }
            BoundedReadError::TooLarge => "head anchor file exceeds size limit".into(),
        },
    )?;
    parse_head_anchor_bytes(&bytes).map_err(|err| err.to_string())
}

/// Load a checkpoint-anchor JSONL file via hardened streaming IO (per-line cap).
pub fn load_checkpoint_anchor_file(path: &Path) -> Result<Vec<AuditAnchor>, String> {
    let mut file = fsutil::open_regular_file(path).map_err(|err| match err {
        RegularFileError::Directory => {
            format!("checkpoint anchor `{}` is a directory", path.display())
        }
        RegularFileError::NotRegular => {
            format!(
                "checkpoint anchor `{}` is not a regular file",
                path.display()
            )
        }
        RegularFileError::Unreadable => {
            format!("checkpoint anchor `{}` is unreadable", path.display())
        }
    })?;
    parse_checkpoint_anchor_reader(&mut file).map_err(|err| err.to_string())
}

/// Parse `--anchor <seq>:<sha256:64-lowercase-hex>`.
///
/// `<seq>` is strict base-10 ASCII `u64 >= 1` (no leading `+`, no whitespace, no
/// leading zeros). The digest must pass [`is_audit_chain_hash`].
pub fn parse_anchor(value: &str) -> Result<(u64, String), String> {
    let Some((seq_text, hash_text)) = value.split_once(':') else {
        return Err(
            "malformed --anchor (expected <seq>:sha256:<64 lowercase hex>)".into(),
        );
    };
    // Hash portion still needs the `sha256:` prefix — rejoin after first `:`.
    // Format is `<seq>:sha256:<hex>`, so split_once on first `:` yields
    // seq + `sha256:<hex>`.
    if seq_text.is_empty()
        || !seq_text.bytes().all(|b| b.is_ascii_digit())
        || seq_text.starts_with('0')
    {
        return Err(
            "malformed --anchor seq (expected base-10 u64 >= 1 with no leading zeros)".into(),
        );
    }
    let seq: u64 = seq_text.parse().map_err(|_| {
        "malformed --anchor seq (expected base-10 u64 >= 1 with no leading zeros)".to_string()
    })?;
    if seq < 1 {
        return Err(
            "malformed --anchor seq (expected base-10 u64 >= 1 with no leading zeros)".into(),
        );
    }
    if !is_audit_chain_hash(hash_text) {
        return Err(
            "malformed --anchor hash (expected sha256: followed by 64 lowercase hex digits)"
                .into(),
        );
    }
    Ok((seq, hash_text.to_string()))
}

/// Parse `--format text|json` for audit (rejects sarif and unknowns).
pub fn parse_audit_format(value: &str) -> Result<AuditFormat, String> {
    match value {
        "text" => Ok(AuditFormat::Text),
        "json" => Ok(AuditFormat::Json),
        other => Err(format!(
            "unknown --format `{other}` (expected text|json)"
        )),
    }
}

/// Open `path` as a regular file only. Rejects directories, FIFOs, and devices
/// without hanging on a FIFO/`open(2)` TOCTOU swap (Unix: `O_NONBLOCK` + fstat).
pub fn open_audit_file(path: &Path) -> Result<File, String> {
    fsutil::open_regular_file(path).map_err(|err| match err {
        RegularFileError::Directory => {
            format!("audit log `{}` is a directory", path.display())
        }
        RegularFileError::NotRegular => {
            format!("audit log `{}` is not a regular file", path.display())
        }
        RegularFileError::Unreadable => {
            format!("audit log `{}` is unreadable", path.display())
        }
    })
}

/// Read, validate, and summarize a weave-mcp JSONL audit log.
///
/// On any malformed / invalid-schema / oversized line, returns `Err` naming the
/// 1-based line number **without** echoing raw line contents.
///
/// When `verify_chain` is true, every JSON object line is checked against the
/// full raw hash chain (`seq` / `prev_hash` / `entry_hash`) **before** any
/// `--filter-decision` accounting — deleting a filtered-out line cannot bypass
/// verification. Truncated trailing content (no final newline) fails closed.
/// Empty/whitespace-only lines also fail closed under `--verify-chain` (unchained
/// logs still skip blank lines for backwards compatibility).
pub fn summarize_audit_log(
    path: &Path,
    filter: Option<DecisionFilter>,
) -> Result<AuditSummary, String> {
    summarize_audit_log_with_chain(path, filter, false, ChainAnchorOpts::default())
}

/// Like [`summarize_audit_log`], with optional hash-chain verification and
/// external anchors (`--expected-head` / `--anchor`).
pub fn summarize_audit_log_with_chain(
    path: &Path,
    filter: Option<DecisionFilter>,
    verify_chain: bool,
    anchors: ChainAnchorOpts,
) -> Result<AuditSummary, String> {
    let mut file = open_audit_file(path)?;
    let mut summary = AuditSummary {
        filter,
        by_decision: BTreeMap::from([
            ("allowed".into(), 0usize),
            ("denied".into(), 0usize),
            ("error".into(), 0usize),
        ]),
        ..AuditSummary::default()
    };

    let mut line_no: usize = 0;
    let mut expected_seq: u64 = 1;
    let mut expected_prev = AUDIT_CHAIN_GENESIS_HASH.to_string();
    let mut chain_entries: usize = 0;
    let mut last_seq: u64 = 0;
    let mut saw_content = false;
    let mut last_byte_was_newline = true;
    let mut anchor_seen = false;
    // Merge single `--anchor` with `--checkpoint` pins; reject conflicting seq.
    let mut checkpoint_pins: Vec<(u64, String)> = anchors.checkpoints.clone();
    if let Some((seq, hash)) = &anchors.anchor {
        if let Some((_, existing)) = checkpoint_pins.iter().find(|(s, _)| s == seq) {
            if existing != hash {
                return Err(format!(
                    "conflicting anchor / checkpoint pin at seq {seq}"
                ));
            }
        } else {
            checkpoint_pins.push((*seq, hash.clone()));
            checkpoint_pins.sort_by_key(|(s, _)| *s);
        }
    }
    let mut checkpoint_idx: usize = 0;

    loop {
        let next_line = line_no + 1;
        let line = read_line_bounded(&mut file, MAX_LINE_BYTES).map_err(|err| {
            // Oversized / IO — attribute to the line we were about to count (1-based).
            format!("audit log line {next_line}: {err}")
        })?;
        let Some((raw, terminated)) = line else {
            break;
        };
        line_no = next_line;
        saw_content = true;
        last_byte_was_newline = terminated;

        // Strip optional trailing `\r` (CRLF).
        let mut bytes = raw;
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        // Blank / whitespace-only: skip when unchained; fail closed when verifying.
        if bytes.iter().all(|b| b.is_ascii_whitespace()) {
            if verify_chain {
                return Err(format!(
                    "audit log line {line_no}: blank line in chained audit log"
                ));
            }
            continue;
        }

        let text = match std::str::from_utf8(&bytes) {
            Ok(t) => t,
            Err(_) => {
                return Err(format!(
                    "audit log line {line_no}: not valid UTF-8 JSON"
                ));
            }
        };

        let value: Json = serde_json::from_str(text).map_err(|_| {
            format!("audit log line {line_no}: malformed JSON")
        })?;

        let event = parse_audit_event(&value).map_err(|msg| {
            format!("audit log line {line_no}: {msg}")
        })?;

        // Chain verification always covers the full raw sequence (not filtered).
        if verify_chain {
            let entry_hash = verify_audit_chain_value(
                line_no as u64,
                &value,
                expected_seq,
                &expected_prev,
            )
            .map_err(|err| err.to_string())?;
            while checkpoint_idx < checkpoint_pins.len()
                && checkpoint_pins[checkpoint_idx].0 == expected_seq
            {
                let (anchor_seq, anchor_hash) = &checkpoint_pins[checkpoint_idx];
                if entry_hash != *anchor_hash {
                    return Err(format!(
                        "audit log line {line_no}: anchor hash mismatch at seq {anchor_seq}"
                    ));
                }
                anchor_seen = true;
                checkpoint_idx += 1;
            }
            last_seq = expected_seq;
            expected_prev = entry_hash;
            expected_seq = next_audit_seq(expected_seq, line_no as u64)
                .map_err(|err| err.to_string())?;
            chain_entries += 1;
        }

        summary.total_events += 1;
        if summary.first_timestamp.is_none() {
            summary.first_timestamp = Some(event.ts.clone());
        }
        summary.last_timestamp = Some(event.ts.clone());

        let matches_filter = match filter {
            None => true,
            Some(DecisionFilter::Allowed) => event.decision == "allowed",
            Some(DecisionFilter::Denied) => event.decision == "denied",
            Some(DecisionFilter::Error) => event.decision == "error",
        };
        if !matches_filter {
            continue;
        }

        summary.filtered_events += 1;
        *summary
            .by_decision
            .entry(event.decision.clone())
            .or_insert(0) += 1;
        if event.decision == "denied" {
            summary.has_denied = true;
        }
        if let Some(approver) = &event.approved_by {
            *summary
                .by_approved_by
                .entry(approver.clone())
                .or_insert(0) += 1;
        }
        for reason in &event.violations {
            *summary.violation_counts.entry(reason.clone()).or_insert(0) += 1;
        }
    }

    if verify_chain {
        if saw_content && !last_byte_was_newline {
            return Err(format!(
                "audit log line {line_no}: truncated line"
            ));
        }
        if checkpoint_idx < checkpoint_pins.len() {
            let (anchor_seq, _) = &checkpoint_pins[checkpoint_idx];
            return Err(format!(
                "audit log does not reach anchor seq {anchor_seq}"
            ));
        }
        if !checkpoint_pins.is_empty() {
            // `anchor_seen` is true whenever at least one pin matched; empty
            // checkpoint files leave `checkpoints` empty and skip this branch.
            let _ = anchor_seen;
            summary.anchor_verified = Some(true);
        } else if anchors.anchor.is_some() {
            summary.anchor_verified = Some(true);
        }
        let chain_head = if chain_entries == 0 {
            AUDIT_CHAIN_GENESIS_HASH.to_string()
        } else {
            expected_prev
        };
        if let Some((head_seq, head_hash)) = &anchors.head_anchor {
            if last_seq != *head_seq || chain_head != *head_hash {
                return Err(format!(
                    "audit chain head mismatch: expected seq {head_seq} hash {head_hash}, actual seq {last_seq} hash {chain_head}"
                ));
            }
            if let Some(expected) = &anchors.expected_head {
                if expected != head_hash {
                    return Err(
                        "conflicting --expected-head and --head-anchor hash".into(),
                    );
                }
            }
            summary.expected_head_verified = Some(true);
        } else if let Some(expected) = &anchors.expected_head {
            // Empty logs verify as the genesis sentinel; `--expected-head` must
            // match that sentinel (or any real head on a non-empty log). Fail
            // closed on mismatch — never treat a missing head as success.
            if chain_head != *expected {
                return Err(format!(
                    "audit chain head mismatch: expected {expected}, actual {chain_head}"
                ));
            }
            summary.expected_head_verified = Some(true);
        }
        summary.chain_verified = Some(true);
        summary.chain_entries = Some(chain_entries);
        summary.chain_head = Some(chain_head);
        summary.chain_last_seq = Some(last_seq);
    }

    // When unfiltered, filtered_events == total_events.
    if filter.is_none() {
        summary.filtered_events = summary.total_events;
    }

    Ok(summary)
}

/// Parse one audit event object. Messages are structural only (never echo values).
fn parse_audit_event(value: &Json) -> Result<AuditEvent, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "expected a JSON object".to_string())?;

    const KNOWN: &[&str] = &[
        "ts",
        "transport",
        "event",
        "decision",
        "duration_ms",
        "session_id",
        "tool",
        "plan_hash",
        "approved_by",
        "violations",
        // Optional hash-chain fields from `weave-mcp --audit-chain`.
        "seq",
        "prev_hash",
        "entry_hash",
        // Optional `policy_reload` fields from `weave-mcp` SIGHUP hot-reload.
        "outcome",
        "previous_policy_digest",
        "policy_digest",
    ];
    for key in obj.keys() {
        if !KNOWN.contains(&key.as_str()) {
            return Err("unknown field".into());
        }
    }

    let ts = require_string(obj, "ts")?;
    // Strict RFC 3339 — never echo the invalid value (may contain secrets).
    if !weave::governance::is_valid_rfc3339(&ts) {
        return Err("invalid ts timestamp".into());
    }
    let transport = require_string(obj, "transport")?;
    let event = require_string(obj, "event")?;
    let decision = require_string(obj, "decision")?;
    if decision != "allowed" && decision != "denied" && decision != "error" {
        return Err("invalid decision".into());
    }
    let duration_ms = require_u64(obj, "duration_ms")?;

    let session_id = optional_string(obj, "session_id")?;
    let tool = optional_string(obj, "tool")?;
    let plan_hash = optional_string(obj, "plan_hash")?;
    let approved_by = optional_string(obj, "approved_by")?;
    let violations = optional_string_array(obj, "violations")?;
    // Type-check optional chain fields when present (full chain check is separate).
    let _seq = optional_u64(obj, "seq")?;
    let _prev_hash = optional_string(obj, "prev_hash")?;
    let _entry_hash = optional_string(obj, "entry_hash")?;

    // Optional SIGHUP policy-reload fields (type-check when present).
    let outcome = optional_string(obj, "outcome")?;
    if let Some(ref outcome) = outcome {
        if outcome != "ok" && outcome != "error" {
            return Err("invalid outcome".into());
        }
    }
    let previous_policy_digest = optional_string(obj, "previous_policy_digest")?;
    if let Some(ref digest) = previous_policy_digest {
        if !is_audit_chain_hash(digest) {
            return Err("invalid previous_policy_digest".into());
        }
    }
    let policy_digest = optional_string(obj, "policy_digest")?;
    if let Some(ref digest) = policy_digest {
        if !is_audit_chain_hash(digest) {
            return Err("invalid policy_digest".into());
        }
    }
    if event == "policy_reload" {
        // Fail closed on malformed reload records (never echo values).
        if outcome.is_none() {
            return Err("policy_reload missing outcome".into());
        }
        if previous_policy_digest.is_none() {
            return Err("policy_reload missing previous_policy_digest".into());
        }
    }

    // Transport must be one of the weave-mcp labels when present.
    if transport != "stdio" && transport != "http" {
        return Err("invalid transport".into());
    }

    // Validated above for schema fidelity; only summary fields are retained.
    let _ = (
        transport,
        event,
        duration_ms,
        session_id,
        tool,
        plan_hash,
        outcome,
        previous_policy_digest,
        policy_digest,
    );

    Ok(AuditEvent {
        ts,
        decision,
        approved_by,
        violations,
    })
}

fn require_string(obj: &Map<String, Json>, key: &str) -> Result<String, String> {
    match obj.get(key) {
        Some(Json::String(text)) => Ok(text.clone()),
        Some(_) => Err(format!("missing or wrong-typed field `{key}`")),
        None => Err(format!("missing or wrong-typed field `{key}`")),
    }
}

fn optional_string(obj: &Map<String, Json>, key: &str) -> Result<Option<String>, String> {
    match obj.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("missing or wrong-typed field `{key}`")),
    }
}

fn require_u64(obj: &Map<String, Json>, key: &str) -> Result<u64, String> {
    match obj.get(key) {
        Some(Json::Number(n)) => n
            .as_u64()
            .ok_or_else(|| format!("missing or wrong-typed field `{key}`")),
        _ => Err(format!("missing or wrong-typed field `{key}`")),
    }
}

fn optional_u64(obj: &Map<String, Json>, key: &str) -> Result<Option<u64>, String> {
    match obj.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Number(n)) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("missing or wrong-typed field `{key}`")),
        Some(_) => Err(format!("missing or wrong-typed field `{key}`")),
    }
}

fn optional_string_array(obj: &Map<String, Json>, key: &str) -> Result<Vec<String>, String> {
    match obj.get(key) {
        None | Some(Json::Null) => Ok(Vec::new()),
        Some(Json::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(text) = item.as_str() else {
                    return Err(format!("missing or wrong-typed field `{key}`"));
                };
                out.push(text.to_string());
            }
            Ok(out)
        }
        Some(_) => Err(format!("missing or wrong-typed field `{key}`")),
    }
}

/// Read one line (without trailing `\n`), bounded to `max` bytes of content.
///
/// Returns `Ok(None)` on EOF with no buffered bytes. On a successful read,
/// the bool is `true` when the line was terminated by `\n`, and `false` when
/// EOF ended a remnant without a newline (truncated trailing line).
fn read_line_bounded<R: Read>(
    reader: &mut R,
    max: usize,
) -> Result<Option<(Vec<u8>, bool)>, String> {
    let mut out = Vec::new();
    let mut one = [0u8; 1];
    loop {
        match reader.read(&mut one) {
            Ok(0) => {
                return if out.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some((out, false)))
                };
            }
            Ok(_) if one[0] == b'\n' => return Ok(Some((out, true))),
            Ok(_) => {
                if out.len() >= max {
                    return Err(format!(
                        "line exceeds {max} byte limit"
                    ));
                }
                out.push(one[0]);
            }
            Err(err) => return Err(format!("read error: {err}")),
        }
    }
}

/// Escape C0/C1 control characters (including ANSI ESC, CR, LF) for text output.
///
/// Printable UTF-8 is preserved; control chars use `escape_debug` so a hostile
/// `approved_by` / violation string cannot forge terminal lines or inject CSI.
pub(crate) fn escape_text_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_control() {
            out.extend(ch.escape_debug());
        } else {
            out.push(ch);
        }
    }
    out
}

/// Escape control/ANSI bytes in a multi-line CLI error message.
///
/// Like [`escape_text_field`], but preserves `\n` so help text and multi-line
/// diagnostics stay readable on stderr while still blocking CSI / NUL injection.
pub(crate) fn escape_cli_error(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch == '\n' {
            out.push(ch);
        } else if ch.is_control() {
            out.extend(ch.escape_debug());
        } else {
            out.push(ch);
        }
    }
    out
}

/// Render a human-readable summary.
pub fn render_text(summary: &AuditSummary) -> String {
    let mut out = String::new();
    if summary.filter.is_some() {
        out.push_str(&format!(
            "events: {} (filtered: {})\n",
            summary.total_events, summary.filtered_events
        ));
    } else {
        out.push_str(&format!("events: {}\n", summary.total_events));
    }
    out.push_str("by_decision:\n");
    for key in ["allowed", "denied", "error"] {
        let count = summary.by_decision.get(key).copied().unwrap_or(0);
        out.push_str(&format!("  {key}: {count}\n"));
    }
    out.push_str("by_approved_by:\n");
    if summary.by_approved_by.is_empty() {
        out.push_str("  (none)\n");
    } else {
        for (name, count) in &summary.by_approved_by {
            out.push_str(&format!("  {}: {count}\n", escape_text_field(name)));
        }
    }
    out.push_str("top_violations:\n");
    let top = top_violations(summary);
    if top.is_empty() {
        out.push_str("  (none)\n");
    } else {
        for (reason, count) in top {
            out.push_str(&format!("  {count}\t{}\n", escape_text_field(&reason)));
        }
    }
    match (&summary.first_timestamp, &summary.last_timestamp) {
        (Some(first), Some(last)) => {
            out.push_str(&format!(
                "first_timestamp: {}\n",
                escape_text_field(first)
            ));
            out.push_str(&format!(
                "last_timestamp: {}\n",
                escape_text_field(last)
            ));
        }
        _ => {
            out.push_str("first_timestamp: null\n");
            out.push_str("last_timestamp: null\n");
        }
    }
    if let (Some(true), Some(n), Some(head), Some(last_seq)) = (
        summary.chain_verified,
        summary.chain_entries,
        summary.chain_head.as_deref(),
        summary.chain_last_seq,
    ) {
        if n == 0 {
            out.push_str("chain: verified (0 entries, empty)\n");
        } else {
            out.push_str(&format!(
                "chain: verified ({n} entries, last_seq {last_seq}, head {})\n",
                escape_text_field(head)
            ));
        }
        if summary.anchor_verified == Some(true) {
            out.push_str("anchor: verified\n");
        }
        if summary.expected_head_verified == Some(true) {
            out.push_str("expected_head: verified\n");
        }
    }
    out
}

/// Render a JSON summary object.
pub fn render_json(summary: &AuditSummary) -> Result<String, String> {
    let top: Vec<Json> = top_violations(summary)
        .into_iter()
        .map(|(reason, count)| json!({ "reason": reason, "count": count }))
        .collect();
    let mut by_approved = Map::new();
    for (name, count) in &summary.by_approved_by {
        by_approved.insert(name.clone(), json!(count));
    }
    let mut body = json!({
        "total_events": summary.total_events,
        "filtered_events": summary.filtered_events,
        "by_decision": {
            "allowed": summary.by_decision.get("allowed").copied().unwrap_or(0),
            "denied": summary.by_decision.get("denied").copied().unwrap_or(0),
            "error": summary.by_decision.get("error").copied().unwrap_or(0),
        },
        "by_approved_by": by_approved,
        "top_violations": top,
        "first_timestamp": summary.first_timestamp,
        "last_timestamp": summary.last_timestamp,
    });
    if let Some(filter) = summary.filter {
        body["filter_decision"] = json!(filter.as_str());
    }
    // Only include chain fields when --verify-chain was requested so existing
    // JSON schema consumers are not broken by new required keys.
    if let Some(verified) = summary.chain_verified {
        body["chain_verified"] = json!(verified);
        body["chain_entries"] = json!(summary.chain_entries);
        body["chain_head"] = json!(summary.chain_head);
        body["chain_last_seq"] = json!(summary.chain_last_seq);
        if summary.anchor_verified == Some(true) {
            body["anchor_verified"] = json!(true);
        }
        if summary.expected_head_verified == Some(true) {
            body["expected_head_verified"] = json!(true);
        }
    }
    serde_json::to_string_pretty(&body).map_err(|err| err.to_string())
}

/// Deterministic top violations: count descending, then reason ascending.
fn top_violations(summary: &AuditSummary) -> Vec<(String, usize)> {
    let mut items: Vec<(String, usize)> = summary
        .violation_counts
        .iter()
        .map(|(k, v)| (k.clone(), *v))
        .collect();
    items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    fn temp_path(name: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        // Parallel tests can see the same clock tick. Never delete a
        // directory that may still belong to another running test.
        static ID: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "weave-cli-audit-{}-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        dir.join(name)
    }

    fn sample_line(
        ts: &str,
        decision: &str,
        approved_by: Option<&str>,
        violations: &[&str],
    ) -> String {
        let mut obj = json!({
            "ts": ts,
            "transport": "stdio",
            "event": "weave_run",
            "decision": decision,
            "duration_ms": 12,
        });
        if let Some(a) = approved_by {
            obj["approved_by"] = json!(a);
        }
        if !violations.is_empty() {
            obj["violations"] = json!(violations);
        }
        format!("{obj}\n")
    }

    #[test]
    fn summarizes_valid_log_and_rejects_bad_decision() {
        let path = temp_path("ok.jsonl");
        let mut file = File::create(&path).unwrap();
        write!(
            file,
            "{}{}{}",
            sample_line("2024-01-15T12:00:00Z", "allowed", Some("alice"), &[]),
            sample_line(
                "2024-01-15T12:00:01Z",
                "denied",
                None,
                &["forbid_writes", "deny_tools:close"]
            ),
            sample_line("2024-01-15T12:00:02Z", "error", None, &[]),
        )
        .unwrap();
        drop(file);

        let summary = summarize_audit_log(&path, None).unwrap();
        assert_eq!(summary.total_events, 3);
        assert_eq!(summary.by_decision["allowed"], 1);
        assert_eq!(summary.by_decision["denied"], 1);
        assert_eq!(summary.by_decision["error"], 1);
        assert_eq!(summary.by_approved_by["alice"], 1);
        assert!(summary.has_denied);
        assert_eq!(
            summary.first_timestamp.as_deref(),
            Some("2024-01-15T12:00:00Z")
        );
        assert_eq!(
            summary.last_timestamp.as_deref(),
            Some("2024-01-15T12:00:02Z")
        );

        let bad = temp_path("bad.jsonl");
        fs::write(
            &bad,
            r#"{"ts":"2024-01-15T12:00:00Z","transport":"stdio","event":"weave_run","decision":"maybe","duration_ms":1}
"#,
        )
        .unwrap();
        let err = summarize_audit_log(&bad, None).unwrap_err();
        assert!(err.contains("line 1"), "{err}");
        assert!(err.contains("invalid decision"), "{err}");
        assert!(!err.contains("maybe"), "must not echo bad value: {err}");
    }

    #[test]
    fn accepts_policy_reload_fields_and_summarizes() {
        let path = temp_path("policy-reload.jsonl");
        let digest_a = format!("sha256:{}", "a".repeat(64));
        let digest_b = format!("sha256:{}", "b".repeat(64));
        let line = json!({
            "ts": "2024-01-15T12:00:00Z",
            "transport": "http",
            "event": "policy_reload",
            "decision": "allowed",
            "duration_ms": 3,
            "outcome": "ok",
            "previous_policy_digest": digest_a,
            "policy_digest": digest_b,
        });
        fs::write(&path, format!("{line}\n")).unwrap();
        let summary = summarize_audit_log(&path, None).unwrap();
        assert_eq!(summary.total_events, 1);
        assert_eq!(summary.by_decision["allowed"], 1);

        let err_line = json!({
            "ts": "2024-01-15T12:00:01Z",
            "transport": "http",
            "event": "policy_reload",
            "decision": "error",
            "duration_ms": 1,
            "outcome": "error",
            "previous_policy_digest": digest_b,
            "violations": ["invalid policy JSON"],
        });
        fs::write(&path, format!("{line}\n{err_line}\n")).unwrap();
        let summary = summarize_audit_log(&path, None).unwrap();
        assert_eq!(summary.total_events, 2);
        assert_eq!(summary.by_decision["error"], 1);

        // Unknown field still rejected.
        let planted = "PLANTED-UNKNOWN-FIELD-do-not-leak";
        fs::write(
            &path,
            format!(
                r#"{{"ts":"2024-01-15T12:00:00Z","transport":"stdio","event":"weave_run","decision":"allowed","duration_ms":1,"{planted}":true}}
"#
            ),
        )
        .unwrap();
        let err = summarize_audit_log(&path, None).unwrap_err();
        assert!(err.contains("unknown field"), "{err}");
        assert!(!err.contains(planted), "{err}");
    }

    #[test]
    fn empty_log_is_ok() {
        let path = temp_path("empty.jsonl");
        fs::write(&path, "").unwrap();
        let summary = summarize_audit_log(&path, None).unwrap();
        assert_eq!(summary.total_events, 0);
        assert_eq!(summary.first_timestamp, None);
        assert!(!summary.has_denied);
    }

    #[test]
    fn rejects_directory_and_oversized_line() {
        let dir = temp_path("dir-marker");
        let parent = dir.parent().unwrap().to_path_buf();
        let err = open_audit_file(&parent).unwrap_err();
        assert!(err.contains("directory") || err.contains("not a regular file"), "{err}");

        let path = temp_path("huge.jsonl");
        let mut huge = vec![b'x'; MAX_LINE_BYTES + 8];
        huge.push(b'\n');
        fs::write(&path, &huge).unwrap();
        let err = summarize_audit_log(&path, None).unwrap_err();
        assert!(err.contains("line 1"), "{err}");
        assert!(err.contains("limit"), "{err}");
        assert!(!err.contains(&"x".repeat(32)), "must not echo line: {err}");
    }

    #[test]
    fn rejects_invalid_ts_without_echoing_secret() {
        let secret = "PLANTED-AUDIT-SECRET-999";
        let path = temp_path("planted-ts.jsonl");
        fs::write(
            &path,
            format!(
                r#"{{"ts":"{secret}","transport":"stdio","event":"weave_run","decision":"allowed","duration_ms":1}}
"#
            ),
        )
        .unwrap();
        let err = summarize_audit_log(&path, None).unwrap_err();
        assert!(err.contains("line 1"), "{err}");
        assert!(err.contains("invalid ts"), "{err}");
        assert!(
            !err.contains(secret),
            "must not echo planted ts secret: {err}"
        );

        // Missing timezone / space separator / impossible calendar date.
        for bad in [
            "2024-01-15T12:00:00",
            "2024-01-15 12:00:00Z",
            "2027-02-29T00:00:00Z",
            "2099-04-31T00:00:00Z",
            "",
        ] {
            let path = temp_path("bad-ts.jsonl");
            let mut obj = json!({
                "ts": bad,
                "transport": "stdio",
                "event": "weave_run",
                "decision": "allowed",
                "duration_ms": 1,
            });
            // Force empty string through JSON even when `bad` is empty.
            if bad.is_empty() {
                obj["ts"] = json!("");
            }
            fs::write(&path, format!("{obj}\n")).unwrap();
            let err = summarize_audit_log(&path, None).unwrap_err();
            assert!(err.contains("invalid ts"), "bad={bad:?} err={err}");
            if !bad.is_empty() {
                assert!(!err.contains(bad), "must not echo ts: {err}");
            }
        }
    }

    #[test]
    fn accepts_rfc3339_variants() {
        for ts in [
            "2024-01-15T12:00:00Z",
            "2024-01-15T12:00:00.123Z",
            "2024-01-15T12:00:00.123456789+00:00",
            "2024-01-15T17:30:00+05:30",
            "2024-01-15T08:00:00-04:00",
            "2024-02-29T00:00:00Z", // leap year
        ] {
            let path = temp_path("ok-ts.jsonl");
            fs::write(&path, sample_line(ts, "allowed", None, &[])).unwrap();
            let summary = summarize_audit_log(&path, None).unwrap();
            assert_eq!(summary.first_timestamp.as_deref(), Some(ts));
        }
    }

    #[test]
    fn text_format_escapes_control_and_ansi() {
        let mut summary = AuditSummary {
            total_events: 1,
            filtered_events: 1,
            by_decision: BTreeMap::from([
                ("allowed".into(), 1usize),
                ("denied".into(), 0usize),
                ("error".into(), 0usize),
            ]),
            first_timestamp: Some("2024-01-15T12:00:00Z".into()),
            last_timestamp: Some("2024-01-15T12:00:00Z".into()),
            ..AuditSummary::default()
        };
        summary
            .by_approved_by
            .insert("eve\u{1b}[31mRED\r\nforged".into(), 1);
        summary
            .violation_counts
            .insert("deny\u{1b}[0m\r\ninjected".into(), 3);

        let text = render_text(&summary);
        assert!(
            !text.as_bytes().contains(&0x1b),
            "raw ESC must not appear: {text:?}"
        );
        assert!(!text.contains('\r'), "raw CR must not appear: {text:?}");
        // Structural newlines from the renderer are fine; forged payload newlines
        // must be escaped so they cannot introduce extra logical fields.
        assert!(
            text.contains("\\n") || text.contains("\\u{a}") || text.contains("\\u{A}"),
            "expected escaped newline: {text:?}"
        );
        assert!(
            text.contains("\\u{1b}") || text.contains("\\u{1B}"),
            "expected escaped ESC: {text:?}"
        );
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines.iter().all(|line| !line.starts_with("forged")),
            "CRLF must not forge a bare line: {text:?}"
        );

        // JSON path still round-trips via serde escapes (no raw control breakout).
        let json = render_json(&summary).unwrap();
        assert!(json.contains("\\u001b") || json.contains("\\u001B") || json.contains("\\u001b"));
        assert!(!json.as_bytes().contains(&0x1b));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_fifo_quickly() {
        let path = temp_path("audit.fifo");
        mkfifo(&path);
        let started = Instant::now();
        let err = open_audit_file(&path).unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "FIFO open hung: {:?}",
            started.elapsed()
        );
        assert!(
            err.contains("not a regular file") || err.contains("unreadable"),
            "{err}"
        );
        let _ = fs::remove_file(&path);
    }

    #[cfg(unix)]
    fn mkfifo(path: &Path) {
        use std::ffi::CString;
        let c_path = CString::new(path.to_str().unwrap()).unwrap();
        unsafe extern "C" {
            fn mkfifo(path: *const i8, mode: u32) -> i32;
        }
        let rc = unsafe { mkfifo(c_path.as_ptr(), 0o644) };
        assert_eq!(rc, 0, "mkfifo failed for {}", path.display());
    }

    fn chained_line(
        seq: u64,
        prev: &str,
        ts: &str,
        decision: &str,
        approved_by: Option<&str>,
    ) -> (String, String) {
        let mut obj = json!({
            "ts": ts,
            "transport": "stdio",
            "event": "weave_run",
            "decision": decision,
            "duration_ms": 1,
            "seq": seq,
            "prev_hash": prev,
        });
        if let Some(a) = approved_by {
            obj["approved_by"] = json!(a);
        }
        let hash = weave::compute_audit_entry_hash(obj.as_object().unwrap()).unwrap();
        obj["entry_hash"] = json!(hash);
        (format!("{obj}\n"), hash)
    }

    #[test]
    fn verify_chain_empty_and_valid() {
        let path = temp_path("empty-chain.jsonl");
        fs::write(&path, "").unwrap();
        let summary =
            summarize_audit_log_with_chain(&path, None, true, ChainAnchorOpts::default()).unwrap();
        assert_eq!(summary.total_events, 0);
        assert_eq!(summary.chain_verified, Some(true));
        assert_eq!(summary.chain_entries, Some(0));
        assert_eq!(summary.chain_last_seq, Some(0));
        assert_eq!(
            summary.chain_head.as_deref(),
            Some(AUDIT_CHAIN_GENESIS_HASH)
        );
        let text = render_text(&summary);
        assert!(text.contains("chain: verified (0 entries, empty)"), "{text}");
        let json = render_json(&summary).unwrap();
        assert!(json.contains("\"chain_verified\": true"), "{json}");
        assert!(json.contains("\"chain_last_seq\": 0"), "{json}");

        let path = temp_path("ok-chain.jsonl");
        let (l1, h1) = chained_line(1, AUDIT_CHAIN_GENESIS_HASH, "2024-01-15T12:00:00Z", "allowed", Some("alice"));
        let (l2, h2) = chained_line(2, &h1, "2024-01-15T12:00:01Z", "denied", None);
        fs::write(&path, format!("{l1}{l2}")).unwrap();
        let summary =
            summarize_audit_log_with_chain(&path, None, true, ChainAnchorOpts::default()).unwrap();
        assert_eq!(summary.total_events, 2);
        assert_eq!(summary.chain_verified, Some(true));
        assert_eq!(summary.chain_last_seq, Some(2));
        assert_eq!(summary.chain_head.as_deref(), Some(h2.as_str()));
        assert!(render_text(&summary).contains("chain: verified (2 entries"));
    }

    #[test]
    fn verify_chain_detects_tamper_delete_reorder_unchained() {
        let secret = "PLANTED-CHAIN-SECRET-4242";
        let path = temp_path("tamper.jsonl");
        let (l1, h1) = chained_line(1, AUDIT_CHAIN_GENESIS_HASH, "2024-01-15T12:00:00Z", "denied", None);
        let (l2, h2) = chained_line(2, &h1, "2024-01-15T12:00:01Z", "allowed", Some(secret));
        let (l3, _) = chained_line(3, &h2, "2024-01-15T12:00:02Z", "error", None);
        fs::write(&path, format!("{l1}{l2}{l3}")).unwrap();

        // Field tamper on line 2.
        let mut text = fs::read_to_string(&path).unwrap();
        text = text.replacen("\"allowed\"", "\"denied\"", 1);
        fs::write(&path, &text).unwrap();
        let err =
            summarize_audit_log_with_chain(&path, None, true, ChainAnchorOpts::default())
                .unwrap_err();
        assert!(err.contains("line 2"), "{err}");
        assert!(err.contains("entry_hash") || err.contains("mismatch"), "{err}");
        assert!(!err.contains(secret), "must not echo secret: {err}");

        // Restore, then delete middle line (would be excluded by filter-decision=error).
        fs::write(&path, format!("{l1}{l2}{l3}")).unwrap();
        fs::write(&path, format!("{l1}{l3}")).unwrap();
        let err = summarize_audit_log_with_chain(
            &path,
            Some(DecisionFilter::Error),
            true,
            ChainAnchorOpts::default(),
        )
        .unwrap_err();
        assert!(
            err.contains("line 2")
                && (err.contains("seq") || err.contains("prev_hash") || err.contains("mismatch")),
            "{err}"
        );

        // Reorder.
        fs::write(&path, format!("{l2}{l1}")).unwrap();
        let err =
            summarize_audit_log_with_chain(&path, None, true, ChainAnchorOpts::default())
                .unwrap_err();
        assert!(err.contains("line 1"), "{err}");

        // Unchained append.
        fs::write(
            &path,
            format!(
                "{l1}{l2}{}",
                sample_line("2024-01-15T12:00:09Z", "allowed", None, &[])
            ),
        )
        .unwrap();
        let err =
            summarize_audit_log_with_chain(&path, None, true, ChainAnchorOpts::default())
                .unwrap_err();
        assert!(
            err.contains("line 3")
                && (err.contains("seq") || err.contains("missing") || err.contains("prev_hash")),
            "{err}"
        );

        // Without --verify-chain, chain fields are accepted and JSON omits chain_*.
        fs::write(&path, format!("{l1}{l2}")).unwrap();
        let summary = summarize_audit_log(&path, None).unwrap();
        assert_eq!(summary.total_events, 2);
        assert!(summary.chain_verified.is_none());
        let json = render_json(&summary).unwrap();
        assert!(!json.contains("chain_verified"), "{json}");
    }

    #[test]
    fn verify_chain_rejects_truncated_trailing_line() {
        let path = temp_path("trunc.jsonl");
        let (l1, _) = chained_line(1, AUDIT_CHAIN_GENESIS_HASH, "2024-01-15T12:00:00Z", "allowed", None);
        let truncated = l1.trim_end_matches('\n');
        fs::write(&path, truncated).unwrap();
        let err =
            summarize_audit_log_with_chain(&path, None, true, ChainAnchorOpts::default())
                .unwrap_err();
        assert!(err.contains("truncated") || err.contains("line 1"), "{err}");
    }

    #[test]
    fn verify_chain_rejects_blank_lines() {
        let path = temp_path("blank.jsonl");
        let (l1, h1) =
            chained_line(1, AUDIT_CHAIN_GENESIS_HASH, "2024-01-15T12:00:00Z", "allowed", None);
        let (l2, _) = chained_line(2, &h1, "2024-01-15T12:00:01Z", "denied", None);

        fs::write(&path, format!("{l1}{l2}")).unwrap();
        let ok =
            summarize_audit_log_with_chain(&path, None, true, ChainAnchorOpts::default()).unwrap();
        assert_eq!(ok.chain_entries, Some(2));

        fs::write(&path, format!("{l1}\n{l2}")).unwrap();
        let err =
            summarize_audit_log_with_chain(&path, None, true, ChainAnchorOpts::default())
                .unwrap_err();
        assert!(err.contains("line 2") && err.contains("blank"), "{err}");

        fs::write(&path, format!("{l1}   \n{l2}")).unwrap();
        let err =
            summarize_audit_log_with_chain(&path, None, true, ChainAnchorOpts::default())
                .unwrap_err();
        assert!(err.contains("blank"), "{err}");

        // Unchained still tolerates blank lines between events.
        fs::write(
            &path,
            format!(
                "{}{}{}",
                sample_line("2024-01-15T12:00:00Z", "allowed", None, &[]),
                "\n",
                sample_line("2024-01-15T12:00:01Z", "denied", None, &[])
            ),
        )
        .unwrap();
        let summary = summarize_audit_log(&path, None).unwrap();
        assert_eq!(summary.total_events, 2);
    }

    #[test]
    fn expected_head_and_anchor_verification() {
        let path = temp_path("anchors.jsonl");
        let (l1, h1) =
            chained_line(1, AUDIT_CHAIN_GENESIS_HASH, "2024-01-15T12:00:00Z", "allowed", None);
        let (l2, h2) = chained_line(2, &h1, "2024-01-15T12:00:01Z", "denied", None);
        let (l3, h3) = chained_line(3, &h2, "2024-01-15T12:00:02Z", "error", None);
        fs::write(&path, format!("{l1}{l2}{l3}")).unwrap();

        let summary = summarize_audit_log_with_chain(
            &path,
            None,
            true,
            ChainAnchorOpts {
                expected_head: Some(h3.clone()),
                anchor: Some((1, h1.clone())),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(summary.expected_head_verified, Some(true));
        assert_eq!(summary.anchor_verified, Some(true));
        assert_eq!(summary.chain_last_seq, Some(3));
        let text = render_text(&summary);
        assert!(text.contains("anchor: verified"), "{text}");
        assert!(text.contains("expected_head: verified"), "{text}");
        let json = render_json(&summary).unwrap();
        assert!(json.contains("\"anchor_verified\": true"), "{json}");
        assert!(json.contains("\"expected_head_verified\": true"), "{json}");

        // Mid-chain checkpoint still valid as the log grows past it.
        let summary = summarize_audit_log_with_chain(
            &path,
            None,
            true,
            ChainAnchorOpts {
                expected_head: None,
                anchor: Some((2, h2.clone())),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(summary.anchor_verified, Some(true));

        // Head mismatch.
        let err = summarize_audit_log_with_chain(
            &path,
            None,
            true,
            ChainAnchorOpts {
                expected_head: Some(h1.clone()),
                anchor: None,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("head mismatch"), "{err}");
        assert!(err.contains(&h1) && err.contains(&h3), "{err}");

        // Anchor hash mismatch at seq.
        let err = summarize_audit_log_with_chain(
            &path,
            None,
            true,
            ChainAnchorOpts {
                expected_head: None,
                anchor: Some((2, h1.clone())),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("anchor hash mismatch") && err.contains("seq 2"), "{err}");

        // Truncated below anchor seq.
        fs::write(&path, &l1).unwrap();
        let err = summarize_audit_log_with_chain(
            &path,
            None,
            true,
            ChainAnchorOpts {
                expected_head: None,
                anchor: Some((2, h2.clone())),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("does not reach anchor seq 2"), "{err}");

        // Empty file: genesis expected-head ok; non-genesis fails; anchor fails.
        let empty = temp_path("empty-anchor.jsonl");
        fs::write(&empty, "").unwrap();
        let summary = summarize_audit_log_with_chain(
            &empty,
            None,
            true,
            ChainAnchorOpts {
                expected_head: Some(AUDIT_CHAIN_GENESIS_HASH.to_string()),
                anchor: None,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(summary.expected_head_verified, Some(true));
        let err = summarize_audit_log_with_chain(
            &empty,
            None,
            true,
            ChainAnchorOpts {
                expected_head: Some(h1.clone()),
                anchor: None,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("head mismatch"), "{err}");
        let err = summarize_audit_log_with_chain(
            &empty,
            None,
            true,
            ChainAnchorOpts {
                expected_head: None,
                anchor: Some((1, h1)),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("does not reach anchor seq 1"), "{err}");
    }

    #[test]
    fn parse_anchor_and_expected_head_strict() {
        assert!(parse_expected_head(AUDIT_CHAIN_GENESIS_HASH).is_ok());
        assert!(parse_expected_head("sha256:ABCDEF").is_err());
        assert!(parse_expected_head(&format!(
            "sha256:{}",
            "A".repeat(64)
        ))
        .is_err());
        assert!(parse_anchor(&format!("1:{AUDIT_CHAIN_GENESIS_HASH}")).is_ok());
        assert!(parse_anchor(&format!("0:{AUDIT_CHAIN_GENESIS_HASH}")).is_err());
        assert!(parse_anchor(&format!("01:{AUDIT_CHAIN_GENESIS_HASH}")).is_err());
        assert!(parse_anchor(&format!("abc:{AUDIT_CHAIN_GENESIS_HASH}")).is_err());
        assert!(parse_anchor(&format!(
            "1:sha256:{}",
            "A".repeat(64)
        ))
        .is_err());
        assert!(parse_anchor("1").is_err());
    }
}
