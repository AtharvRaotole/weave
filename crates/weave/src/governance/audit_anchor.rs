//! External audit-chain head / checkpoint anchor file format.
//!
//! Shared by `weave-mcp` (writers), `weave audit` (verifiers), and the Python /
//! TypeScript SDKs. File formats:
//!
//! - **Head anchor** (single JSON object, max [`MAX_HEAD_ANCHOR_BYTES`]):
//!   `{"seq":<u64>,"hash":"sha256:<64 lowercase hex>"}`
//!   `seq == 0` pins an empty log to the genesis head; `seq >= 1` pins the tip.
//! - **Checkpoint anchors** (JSONL, streamed with a per-line cap of
//!   [`MAX_CHECKPOINT_LINE_BYTES`]): one object per line with the same schema,
//!   but `seq >= 1`, strictly increasing, no blank lines, no duplicate `seq`.
//!   There is **no** whole-file size cap — large checkpoint logs verify in O(N).
//!
//! Parsing is iterative / fail-closed: UTF-8 BOM, unknown fields, duplicate
//! keys, non-strict `u64` tokens (`-0`, `1.0`, `1e2`, leading zeros), lone
//! UTF-8 that would decode to surrogates (impossible in valid UTF-8), and
//! oversized inputs are rejected with structural messages that never echo
//! raw file bytes.

use std::io::{BufRead, Read};

use crate::governance::is_audit_chain_hash;

/// Max bytes for a head-anchor file (exclusive of any unread overflow byte).
pub const MAX_HEAD_ANCHOR_BYTES: usize = 4096;

/// Max bytes per checkpoint JSONL line (exclusive of trailing newline).
///
/// Checkpoint files are streamed with this per-line bound only — there is no
/// whole-file size cap (a tip pin is ~90 bytes; tens of thousands of pins must
/// verify cleanly).
pub const MAX_CHECKPOINT_LINE_BYTES: usize = 64 * 1024;

/// One external anchor pin: chain `seq` + verified `entry_hash` / `chain_head`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditAnchor {
    pub seq: u64,
    pub hash: String,
}

/// Why an anchor file / record failed. Display text never includes raw bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuditAnchorError {
    Empty,
    TooLarge,
    Bom,
    NotUtf8,
    MalformedJson,
    UnknownField,
    DuplicateField,
    MissingSeq,
    MissingHash,
    TrailingGarbage,
    MalformedSeq,
    MalformedHash,
    /// Checkpoint-only: `seq` must be `>= 1`.
    SeqMustBePositive,
    /// Checkpoint JSONL: blank / whitespace-only line.
    BlankLine { line_no: u64 },
    /// Checkpoint JSONL: non-monotonic or duplicate `seq`.
    NonMonotonic { line_no: u64 },
    /// Checkpoint JSONL: line exceeds size cap.
    LineTooLarge { line_no: u64 },
    /// Checkpoint JSONL: truncated final line (no trailing newline with content).
    TruncatedLine { line_no: u64 },
    /// Wrap a line-scoped parse failure for JSONL.
    Line { line_no: u64, reason: Box<AuditAnchorError> },
}

impl std::fmt::Display for AuditAnchorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "anchor file is empty"),
            Self::TooLarge => write!(f, "anchor file exceeds size limit"),
            Self::Bom => write!(f, "anchor file must not begin with a UTF-8 BOM"),
            Self::NotUtf8 => write!(f, "anchor file is not valid UTF-8"),
            Self::MalformedJson => write!(f, "malformed anchor JSON"),
            Self::UnknownField => write!(f, "anchor has unknown field"),
            Self::DuplicateField => write!(f, "anchor has duplicate field"),
            Self::MissingSeq => write!(f, "anchor missing seq"),
            Self::MissingHash => write!(f, "anchor missing hash"),
            Self::TrailingGarbage => write!(f, "anchor has trailing garbage"),
            Self::MalformedSeq => write!(
                f,
                "malformed anchor seq (expected unsigned decimal integer with no leading zeros)"
            ),
            Self::MalformedHash => write!(
                f,
                "malformed anchor hash (expected sha256: followed by 64 lowercase hex digits)"
            ),
            Self::SeqMustBePositive => write!(
                f,
                "malformed anchor seq (checkpoint seq must be >= 1)"
            ),
            Self::BlankLine { line_no } => {
                write!(f, "checkpoint line {line_no}: blank line")
            }
            Self::NonMonotonic { line_no } => {
                write!(f, "checkpoint line {line_no}: seq not strictly increasing")
            }
            Self::LineTooLarge { line_no } => {
                write!(f, "checkpoint line {line_no}: line exceeds size limit")
            }
            Self::TruncatedLine { line_no } => {
                write!(f, "checkpoint line {line_no}: truncated line")
            }
            Self::Line { line_no, reason } => {
                // Flatten nested Display without leaking nested "checkpoint line".
                let inner = reason.to_string();
                write!(f, "checkpoint line {line_no}: {inner}")
            }
        }
    }
}

impl std::error::Error for AuditAnchorError {}

/// Serialize one anchor record as compact JSON (canonical writer form).
pub fn format_audit_anchor(seq: u64, hash: &str) -> String {
    format!("{{\"seq\":{seq},\"hash\":\"{hash}\"}}")
}

/// Parse a head-anchor file body (single JSON object). Empty input fails.
///
/// `seq` may be `0` (empty-log / genesis pin).
pub fn parse_head_anchor_bytes(data: &[u8]) -> Result<AuditAnchor, AuditAnchorError> {
    if data.len() > MAX_HEAD_ANCHOR_BYTES {
        return Err(AuditAnchorError::TooLarge);
    }
    if data.is_empty() {
        return Err(AuditAnchorError::Empty);
    }
    if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Err(AuditAnchorError::Bom);
    }
    let text = std::str::from_utf8(data).map_err(|_| AuditAnchorError::NotUtf8)?;
    let anchor = parse_anchor_object(text)?;
    Ok(anchor)
}

/// Parse a checkpoint-anchor JSONL body into ordered pins (`seq >= 1`, strict ↑).
///
/// An empty file yields an empty list (no checkpoints to enforce). No whole-file
/// size cap — only [`MAX_CHECKPOINT_LINE_BYTES`] per line.
pub fn parse_checkpoint_anchor_bytes(data: &[u8]) -> Result<Vec<AuditAnchor>, AuditAnchorError> {
    parse_checkpoint_anchor_reader(&mut std::io::Cursor::new(data))
}

/// Stream-parse a checkpoint-anchor JSONL reader (constant memory per line).
///
/// Rejects a leading UTF-8 BOM, blank lines, truncated final lines, and lines
/// exceeding [`MAX_CHECKPOINT_LINE_BYTES`]. Empty input yields `[]`.
pub fn parse_checkpoint_anchor_reader<R: Read>(
    reader: &mut R,
) -> Result<Vec<AuditAnchor>, AuditAnchorError> {
    let mut buffered = std::io::BufReader::new(reader);
    {
        let available = buffered.fill_buf().map_err(|_| AuditAnchorError::NotUtf8)?;
        if available.starts_with(&[0xEF, 0xBB, 0xBF]) {
            return Err(AuditAnchorError::Bom);
        }
    }

    let mut out = Vec::new();
    let mut last_seq: Option<u64> = None;
    let mut line_no: u64 = 0;
    let mut saw_content = false;
    let mut last_byte_was_newline = true;

    loop {
        let next = line_no + 1;
        // Allow one extra byte so a trailing CR in CRLF is not charged against
        // the per-line content cap before stripping (LF / CRLF parity).
        let Some((raw, terminated)) =
            read_checkpoint_line_buf(&mut buffered, MAX_CHECKPOINT_LINE_BYTES.saturating_add(1))
                .map_err(|err| match err {
                    LineReadError::TooLarge => AuditAnchorError::LineTooLarge { line_no: next },
                    LineReadError::Io => AuditAnchorError::NotUtf8,
                })?
        else {
            break;
        };
        line_no = next;
        saw_content = true;
        last_byte_was_newline = terminated;
        let mut bytes = raw;
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        if bytes.len() > MAX_CHECKPOINT_LINE_BYTES {
            return Err(AuditAnchorError::LineTooLarge { line_no });
        }
        if bytes.iter().all(|b| b.is_ascii_whitespace()) {
            return Err(AuditAnchorError::BlankLine { line_no });
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| AuditAnchorError::Line {
            line_no,
            reason: Box::new(AuditAnchorError::NotUtf8),
        })?;
        let anchor = parse_anchor_object(text).map_err(|err| AuditAnchorError::Line {
            line_no,
            reason: Box::new(err),
        })?;
        if anchor.seq < 1 {
            return Err(AuditAnchorError::Line {
                line_no,
                reason: Box::new(AuditAnchorError::SeqMustBePositive),
            });
        }
        if let Some(prev) = last_seq {
            if anchor.seq <= prev {
                return Err(AuditAnchorError::NonMonotonic { line_no });
            }
        }
        last_seq = Some(anchor.seq);
        out.push(anchor);
    }

    if saw_content && !last_byte_was_newline {
        return Err(AuditAnchorError::TruncatedLine { line_no });
    }
    Ok(out)
}

enum LineReadError {
    TooLarge,
    Io,
}

/// Read one JSONL line via `BufRead::fill_buf` so lookahead bytes are never lost.
fn read_checkpoint_line_buf<R: BufRead>(
    reader: &mut R,
    max: usize,
) -> Result<Option<(Vec<u8>, bool)>, LineReadError> {
    let mut out = Vec::new();
    loop {
        let available = reader.fill_buf().map_err(|_| LineReadError::Io)?;
        if available.is_empty() {
            if out.is_empty() {
                return Ok(None);
            }
            return Ok(Some((out, false)));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if out.len() + pos > max {
                return Err(LineReadError::TooLarge);
            }
            out.extend_from_slice(&available[..pos]);
            reader.consume(take);
            return Ok(Some((out, true)));
        }
        if out.len() + available.len() > max {
            return Err(LineReadError::TooLarge);
        }
        out.extend_from_slice(available);
        let n = available.len();
        reader.consume(n);
    }
}

/// Parse one `{"seq":…,"hash":…}` object from `text` (optional surrounding WS).
pub fn parse_anchor_object(text: &str) -> Result<AuditAnchor, AuditAnchorError> {
    let bytes = text.as_bytes();
    let mut i = skip_ws(bytes, 0);
    if i >= bytes.len() || bytes[i] != b'{' {
        return Err(AuditAnchorError::MalformedJson);
    }
    i += 1;

    let mut seq: Option<u64> = None;
    let mut hash: Option<String> = None;

    i = skip_ws(bytes, i);
    if i < bytes.len() && bytes[i] == b'}' {
        return Err(AuditAnchorError::MissingSeq);
    }

    loop {
        i = skip_ws(bytes, i);
        let (key, next) = read_json_string(bytes, i)?;
        i = skip_ws(bytes, next);
        if i >= bytes.len() || bytes[i] != b':' {
            return Err(AuditAnchorError::MalformedJson);
        }
        i = skip_ws(bytes, i + 1);

        match key.as_str() {
            "seq" => {
                if seq.is_some() {
                    return Err(AuditAnchorError::DuplicateField);
                }
                let (value, next) = read_u64_token(bytes, i)?;
                seq = Some(value);
                i = next;
            }
            "hash" => {
                if hash.is_some() {
                    return Err(AuditAnchorError::DuplicateField);
                }
                let (value, next) = read_json_string(bytes, i)?;
                if !is_audit_chain_hash(&value) {
                    return Err(AuditAnchorError::MalformedHash);
                }
                hash = Some(value);
                i = next;
            }
            _ => return Err(AuditAnchorError::UnknownField),
        }

        i = skip_ws(bytes, i);
        if i >= bytes.len() {
            return Err(AuditAnchorError::MalformedJson);
        }
        if bytes[i] == b'}' {
            i += 1;
            break;
        }
        if bytes[i] != b',' {
            return Err(AuditAnchorError::MalformedJson);
        }
        i += 1;
    }

    i = skip_ws(bytes, i);
    if i != bytes.len() {
        return Err(AuditAnchorError::TrailingGarbage);
    }

    let seq = seq.ok_or(AuditAnchorError::MissingSeq)?;
    let hash = hash.ok_or(AuditAnchorError::MissingHash)?;
    Ok(AuditAnchor { seq, hash })
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\n' | b'\r' => i += 1,
            _ => break,
        }
    }
    i
}

fn read_json_string(bytes: &[u8], i: usize) -> Result<(String, usize), AuditAnchorError> {
    if i >= bytes.len() || bytes[i] != b'"' {
        return Err(AuditAnchorError::MalformedJson);
    }
    let mut j = i + 1;
    let mut out = String::new();
    while j < bytes.len() {
        let b = bytes[j];
        if b == b'\\' {
            j += 1;
            if j >= bytes.len() {
                return Err(AuditAnchorError::MalformedJson);
            }
            let esc = bytes[j];
            match esc {
                b'"' | b'\\' | b'/' => out.push(esc as char),
                b'b' => out.push('\u{0008}'),
                b'f' => out.push('\u{000c}'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    if j + 4 >= bytes.len() {
                        return Err(AuditAnchorError::MalformedJson);
                    }
                    // Strict ASCII hex only — reject `+`, whitespace, `_`, etc.
                    // that `from_str_radix` / language `int(..., 16)` may accept.
                    let hex_bytes = &bytes[j + 1..j + 5];
                    if !hex_bytes.iter().all(|b| b.is_ascii_hexdigit()) {
                        return Err(AuditAnchorError::MalformedJson);
                    }
                    let hex = std::str::from_utf8(hex_bytes)
                        .map_err(|_| AuditAnchorError::MalformedJson)?;
                    let code = u16::from_str_radix(hex, 16)
                        .map_err(|_| AuditAnchorError::MalformedJson)?;
                    // Reject lone surrogates; require valid Unicode scalar via char::from_u32.
                    let ch = char::from_u32(code as u32)
                        .ok_or(AuditAnchorError::MalformedJson)?;
                    out.push(ch);
                    j += 4;
                }
                _ => return Err(AuditAnchorError::MalformedJson),
            }
            j += 1;
            continue;
        }
        if b == b'"' {
            return Ok((out, j + 1));
        }
        if b < 0x20 {
            return Err(AuditAnchorError::MalformedJson);
        }
        // Consume one UTF-8 scalar from the remaining bytes.
        let rest = &bytes[j..];
        let ch = std::str::from_utf8(rest)
            .ok()
            .and_then(|s| s.chars().next())
            .ok_or(AuditAnchorError::NotUtf8)?;
        let len = ch.len_utf8();
        out.push(ch);
        j += len;
    }
    Err(AuditAnchorError::MalformedJson)
}

fn read_u64_token(bytes: &[u8], i: usize) -> Result<(u64, usize), AuditAnchorError> {
    if i >= bytes.len() {
        return Err(AuditAnchorError::MalformedSeq);
    }
    let start = i;
    let mut j = i;
    while j < bytes.len() && bytes[j].is_ascii_digit() {
        j += 1;
    }
    if j == start {
        return Err(AuditAnchorError::MalformedSeq);
    }
    // Reject anything that continues a non-integer JSON number token.
    if j < bytes.len() {
        match bytes[j] {
            b'.' | b'e' | b'E' | b'+' | b'-' => return Err(AuditAnchorError::MalformedSeq),
            _ => {}
        }
    }
    let token = std::str::from_utf8(&bytes[start..j]).map_err(|_| AuditAnchorError::MalformedSeq)?;
    // Strict `^(0|[1-9][0-9]*)$`.
    if token.is_empty()
        || (token.starts_with('0') && token.len() > 1)
        || !token.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(AuditAnchorError::MalformedSeq);
    }
    let value: u64 = token.parse().map_err(|_| AuditAnchorError::MalformedSeq)?;
    Ok((value, j))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::governance::AUDIT_CHAIN_GENESIS_HASH;

    // Minimal hex decode for fixture bytes_hex (avoid adding a hex crate dep).
    mod hex {
        pub fn decode(s: &str) -> Result<Vec<u8>, ()> {
            if !s.len().is_multiple_of(2) {
                return Err(());
            }
            let mut out = Vec::with_capacity(s.len() / 2);
            let bytes = s.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                let hi = from_hex(bytes[i])?;
                let lo = from_hex(bytes[i + 1])?;
                out.push((hi << 4) | lo);
                i += 2;
            }
            Ok(out)
        }

        fn from_hex(b: u8) -> Result<u8, ()> {
            match b {
                b'0'..=b'9' => Ok(b - b'0'),
                b'a'..=b'f' => Ok(b - b'a' + 10),
                b'A'..=b'F' => Ok(b - b'A' + 10),
                _ => Err(()),
            }
        }
    }

    #[test]
    fn parse_head_roundtrip() {
        let body = format_audit_anchor(3, AUDIT_CHAIN_GENESIS_HASH);
        let a = parse_head_anchor_bytes(body.as_bytes()).unwrap();
        assert_eq!(a.seq, 3);
        assert_eq!(a.hash, AUDIT_CHAIN_GENESIS_HASH);
    }

    #[test]
    fn parse_head_seq_zero_ok() {
        let body = format_audit_anchor(0, AUDIT_CHAIN_GENESIS_HASH);
        let a = parse_head_anchor_bytes(body.as_bytes()).unwrap();
        assert_eq!(a.seq, 0);
    }

    #[test]
    fn reject_bom_and_bad_u64() {
        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice(br#"{"seq":1,"hash":"sha256:0000000000000000000000000000000000000000000000000000000000000000"}"#);
        assert!(matches!(
            parse_head_anchor_bytes(&bom),
            Err(AuditAnchorError::Bom)
        ));
        assert!(matches!(
            parse_anchor_object(r#"{"seq":01,"hash":"sha256:0000000000000000000000000000000000000000000000000000000000000000"}"#),
            Err(AuditAnchorError::MalformedSeq)
        ));
        assert!(matches!(
            parse_anchor_object(r#"{"seq":1.0,"hash":"sha256:0000000000000000000000000000000000000000000000000000000000000000"}"#),
            Err(AuditAnchorError::MalformedSeq)
        ));
        assert!(matches!(
            parse_anchor_object(r#"{"seq":-1,"hash":"sha256:0000000000000000000000000000000000000000000000000000000000000000"}"#),
            Err(AuditAnchorError::MalformedSeq)
        ));
    }

    #[test]
    fn checkpoint_monotonic_and_empty() {
        assert!(parse_checkpoint_anchor_bytes(b"").unwrap().is_empty());
        let h = AUDIT_CHAIN_GENESIS_HASH;
        let body = format!(
            "{}\n{}\n",
            format_audit_anchor(1, h),
            format_audit_anchor(3, h)
        );
        let pins = parse_checkpoint_anchor_bytes(body.as_bytes()).unwrap();
        assert_eq!(pins.len(), 2);
        assert_eq!(pins[0].seq, 1);
        assert_eq!(pins[1].seq, 3);

        let bad = format!(
            "{}\n{}\n",
            format_audit_anchor(2, h),
            format_audit_anchor(2, h)
        );
        assert!(matches!(
            parse_checkpoint_anchor_bytes(bad.as_bytes()),
            Err(AuditAnchorError::NonMonotonic { line_no: 2 })
        ));
    }

    #[test]
    fn reject_unknown_and_duplicate() {
        let h = AUDIT_CHAIN_GENESIS_HASH;
        assert!(matches!(
            parse_anchor_object(&format!(r#"{{"seq":1,"hash":"{h}","x":1}}"#)),
            Err(AuditAnchorError::UnknownField)
        ));
        assert!(matches!(
            parse_anchor_object(&format!(r#"{{"seq":1,"seq":2,"hash":"{h}"}}"#)),
            Err(AuditAnchorError::DuplicateField)
        ));
    }

    /// Shared fixture consumed by Rust / Python / TypeScript.
    #[test]
    fn audit_anchor_shared_golden_vectors() {
        let raw = include_str!("../../../../tests/fixtures/audit_anchor_vectors.json");
        let doc: serde_json::Value =
            serde_json::from_str(raw).expect("audit_anchor_vectors.json");
        assert_eq!(
            doc["genesis"].as_str().unwrap(),
            AUDIT_CHAIN_GENESIS_HASH
        );

        for case in doc["parse_cases"].as_array().unwrap() {
            let id = case["id"].as_str().unwrap();
            let kind = case["kind"].as_str().unwrap();
            let bytes = decode_fixture_bytes(case);
            match kind {
                "head" => {
                    let result = parse_head_anchor_bytes(&bytes);
                    assert_parse_case(id, case, result.map(|a| vec![a]));
                }
                "checkpoint" => {
                    let result = parse_checkpoint_anchor_bytes(&bytes);
                    assert_parse_case(id, case, result);
                }
                other => panic!("unknown kind {other} in {id}"),
            }
        }
    }

    fn decode_fixture_bytes(case: &serde_json::Value) -> Vec<u8> {
        if let Some(n) = case
            .get("synthesize_exact_line_bytes")
            .and_then(|v| v.as_u64())
        {
            let ending = case
                .get("line_ending")
                .and_then(|v| v.as_str())
                .unwrap_or("lf");
            let mut out = format_audit_anchor(1, AUDIT_CHAIN_GENESIS_HASH).into_bytes();
            while out.len() < n as usize {
                out.push(b' ');
            }
            out.truncate(n as usize);
            match ending {
                "crlf" => {
                    out.push(b'\r');
                    out.push(b'\n');
                }
                _ => out.push(b'\n'),
            }
            return out;
        }
        if let Some(n) = case
            .get("synthesize_oversize_line")
            .and_then(|v| v.as_u64())
        {
            // One JSONL line longer than MAX_CHECKPOINT_LINE_BYTES, newline-terminated.
            let mut out = br#"{"seq":1,"hash":"sha256:0000000000000000000000000000000000000000000000000000000000000000","pad":""#
                .to_vec();
            while out.len() < n as usize {
                out.push(b'a');
            }
            out.push(b'"');
            out.push(b'}');
            out.push(b'\n');
            return out;
        }
        if let Some(n) = case.get("synthesize_oversize").and_then(|v| v.as_u64()) {
            let mut out = br#"{"seq":1,"hash":"sha256:0000000000000000000000000000000000000000000000000000000000000000","pad":""#
                .to_vec();
            while out.len() < n as usize {
                out.push(b'a');
            }
            out.push(b'"');
            out.push(b'}');
            return out;
        }
        if let Some(hex) = case.get("bytes_hex").and_then(|v| v.as_str()) {
            return hex::decode(hex).expect("bytes_hex");
        }
        if let Some(text) = case.get("text").and_then(|v| v.as_str()) {
            return text.as_bytes().to_vec();
        }
        if let Some(lines) = case.get("lines").and_then(|v| v.as_array()) {
            let mut out = Vec::new();
            for (i, line) in lines.iter().enumerate() {
                if i > 0 {
                    out.push(b'\n');
                }
                out.extend_from_slice(line.as_str().unwrap().as_bytes());
            }
            if case.get("trailing_newline").and_then(|v| v.as_bool()) != Some(false) {
                out.push(b'\n');
            }
            return out;
        }
        panic!(
            "case needs text, bytes_hex, lines, synthesize_oversize, synthesize_oversize_line, or synthesize_exact_line_bytes"
        );
    }

    #[test]
    fn checkpoint_line_over_per_line_cap() {
        let mut line = format!(
            "{{\"seq\":1,\"hash\":\"{AUDIT_CHAIN_GENESIS_HASH}\",\"pad\":\""
        )
        .into_bytes();
        while line.len() <= MAX_CHECKPOINT_LINE_BYTES {
            line.push(b'a');
        }
        line.extend_from_slice(b"\"}\n");
        assert!(matches!(
            parse_checkpoint_anchor_bytes(&line),
            Err(AuditAnchorError::LineTooLarge { line_no: 1 })
        ));
    }

    #[test]
    fn checkpoint_exact_max_line_accepts_lf_and_crlf() {
        let mut content = format_audit_anchor(1, AUDIT_CHAIN_GENESIS_HASH).into_bytes();
        while content.len() < MAX_CHECKPOINT_LINE_BYTES {
            content.push(b' ');
        }
        content.truncate(MAX_CHECKPOINT_LINE_BYTES);
        let mut lf = content.clone();
        lf.push(b'\n');
        let mut crlf = content;
        crlf.extend_from_slice(b"\r\n");
        let lf_pins = parse_checkpoint_anchor_bytes(&lf).unwrap();
        let crlf_pins = parse_checkpoint_anchor_bytes(&crlf).unwrap();
        assert_eq!(lf_pins.len(), 1);
        assert_eq!(crlf_pins, lf_pins);

        let mut over = format_audit_anchor(1, AUDIT_CHAIN_GENESIS_HASH).into_bytes();
        while over.len() < MAX_CHECKPOINT_LINE_BYTES + 1 {
            over.push(b' ');
        }
        over.truncate(MAX_CHECKPOINT_LINE_BYTES + 1);
        over.extend_from_slice(b"\r\n");
        assert!(matches!(
            parse_checkpoint_anchor_bytes(&over),
            Err(AuditAnchorError::LineTooLarge { line_no: 1 })
        ));
    }

    #[test]
    fn checkpoint_many_lines_over_former_whole_file_cap() {
        // Former whole-file cap was 1 MiB; ~12k tip pins exceed that.
        let h = AUDIT_CHAIN_GENESIS_HASH;
        let mut body = Vec::new();
        for seq in 1u64..=12_500 {
            body.extend_from_slice(format_audit_anchor(seq, h).as_bytes());
            body.push(b'\n');
        }
        assert!(body.len() > 1024 * 1024, "fixture must exceed former 1 MiB cap");
        let pins = parse_checkpoint_anchor_bytes(&body).unwrap();
        assert_eq!(pins.len(), 12_500);
        assert_eq!(pins[0].seq, 1);
        assert_eq!(pins[12_499].seq, 12_500);
    }

    fn assert_parse_case(
        id: &str,
        case: &serde_json::Value,
        result: Result<Vec<AuditAnchor>, AuditAnchorError>,
    ) {
        if case.get("valid").and_then(|v| v.as_bool()) == Some(true) {
            let got = result.unwrap_or_else(|e| panic!("{id} should parse: {e}"));
            if let Some(expected) = case.get("expected") {
                if let Some(arr) = expected.as_array() {
                    assert_eq!(got.len(), arr.len(), "{id} len");
                    for (a, e) in got.iter().zip(arr) {
                        assert_eq!(a.seq, e["seq"].as_u64().unwrap(), "{id} seq");
                        assert_eq!(a.hash, e["hash"].as_str().unwrap(), "{id} hash");
                    }
                } else {
                    assert_eq!(got.len(), 1, "{id}");
                    assert_eq!(got[0].seq, expected["seq"].as_u64().unwrap(), "{id}");
                    assert_eq!(got[0].hash, expected["hash"].as_str().unwrap(), "{id}");
                }
            }
            return;
        }
        let err = result.expect_err(&format!("{id} should fail"));
        let msg = err.to_string();
        for sub in case["expect"]["reason_substrings"].as_array().unwrap() {
            let s = sub.as_str().unwrap();
            assert!(msg.contains(s), "{id}: missing {s:?} in {msg:?}");
        }
        if let Some(forbidden) = case.get("must_not_echo").and_then(|v| v.as_array()) {
            for item in forbidden {
                let s = item.as_str().unwrap();
                assert!(!msg.contains(s), "{id} leaked {s:?}: {msg}");
            }
        }
    }

    #[test]
    fn checkpoint_fifty_thousand_pins_linear_time() {
        use std::time::Instant;
        let h = AUDIT_CHAIN_GENESIS_HASH;
        let mut body = Vec::new();
        for seq in 1u64..=50_000 {
            body.extend_from_slice(format_audit_anchor(seq, h).as_bytes());
            body.push(b'\n');
        }
        let t0 = Instant::now();
        let pins = parse_checkpoint_anchor_bytes(&body).unwrap();
        let elapsed = t0.elapsed();
        assert_eq!(pins.len(), 50_000);
        assert!(
            elapsed.as_secs_f64() < 1.0,
            "parse 50k pins took {elapsed:?} (expected O(N) < 1s)"
        );
        eprintln!("RUST parse_50k={:.4}s", elapsed.as_secs_f64());
    }
}
