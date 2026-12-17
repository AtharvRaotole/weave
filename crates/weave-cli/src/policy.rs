//! `weave policy check|digest` — fail-closed policy.json validation and content digest.
//!
//! `policy_digest` is `sha256:` + SHA-256 of the exact UTF-8 file bytes (same
//! digest `weave::sha256_hex_prefixed` uses for audit-chain fingerprints). Use
//! it to pin policy file bytes against drift in CI (`--expected-digest`).
//!
//! The optional declared `policy_id` field inside `policy.json` is a separate
//! stable string used by `weave receipt sign --policy-id` / `weave gate` receipt
//! binding — it is **not** the file content digest.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::json;
use weave::{is_audit_chain_hash, parse_policy, sha256_hex_prefixed, Policy};

use crate::audit::escape_text_field;
use crate::fsutil::{self, BoundedReadError, MAX_CONFIG_BYTES};

/// Hard cap for policy.json (alias of [`MAX_CONFIG_BYTES`]).
pub const MAX_POLICY_BYTES: u64 = MAX_CONFIG_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyFormat {
    Text,
    Json,
}

pub enum PolicyOutcome {
    Ok(String),
    /// Structured failure on stdout (`--format json` invalid / mismatch).
    Fail(String),
    Err(String),
}

/// Loaded + validated policy together with its content `policy_digest`.
#[derive(Clone, Debug)]
pub struct LoadedPolicy {
    pub policy: Policy,
    /// `sha256:<64 lowercase hex>` of the exact UTF-8 file bytes.
    pub policy_digest: String,
    pub summary: PolicySummary,
}

#[derive(Clone, Debug)]
pub struct PolicySummary {
    /// Declared `policy_id` field from the JSON document (receipt binding id).
    pub policy_id: Option<String>,
    pub forbid_writes: bool,
    pub deny_effects: usize,
    pub deny_tools: usize,
    pub allow_tools: Option<usize>,
    pub require_approval_for_effects: usize,
    pub max_calls: Option<u64>,
    pub max_fan_out: Option<u64>,
    pub max_stages: Option<usize>,
}

pub fn run(args: &[String]) -> PolicyOutcome {
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        return PolicyOutcome::Ok(POLICY_HELP.to_string());
    }
    match args[0].as_str() {
        "check" => cmd_check(&args[1..]),
        "digest" => cmd_digest(&args[1..]),
        other => PolicyOutcome::Err(format!(
            "unknown policy subcommand `{other}`\n{POLICY_HELP}"
        )),
    }
}

const POLICY_HELP: &str = "\
weave policy check <policy.json | --policy PATH>
            [--format text|json] [--expected-digest sha256:HEX]
weave policy digest <policy.json | --policy PATH>

Validate a fail-closed policy.json (deny_unknown_fields) and print its content
policy_digest (sha256 of the exact UTF-8 file bytes) for CI drift pinning.
Optional declared policy_id inside the JSON is reported separately and is what
weave receipt sign --policy-id / weave gate receipt binding use — not the
digest. Regular files only (max 1 MiB); directories, FIFOs, devices, UTF-8 BOM,
and invalid UTF-8 fail closed without hanging or echoing file contents.
";

struct CheckFlags {
    path: String,
    format: PolicyFormat,
    /// Raw `--expected-digest` value; validated after flag parse so JSON format
    /// can still emit structured errors on malformed digests.
    expected_digest: Option<String>,
}

fn cmd_check(args: &[String]) -> PolicyOutcome {
    let flags = match parse_check_flags(args) {
        Ok(f) => f,
        Err(err) => return PolicyOutcome::Err(err),
    };
    let expected = match flags.expected_digest.as_deref() {
        None => None,
        Some(raw) => match parse_expected_digest(raw) {
            Ok(digest) => Some(digest),
            Err(err) => return fail_closed(flags.format, &err),
        },
    };
    match load_and_validate_policy(Path::new(&flags.path)) {
        Ok(loaded) => {
            if let Some(expected) = expected.as_deref() {
                if expected != loaded.policy_digest {
                    let msg = format!(
                        "policy_digest mismatch: expected {}, got {}",
                        escape_text_field(expected),
                        escape_text_field(&loaded.policy_digest)
                    );
                    return fail_closed(flags.format, &msg);
                }
            }
            match flags.format {
                PolicyFormat::Text => PolicyOutcome::Ok(render_text(&loaded)),
                PolicyFormat::Json => match render_valid_json(&loaded) {
                    Ok(text) => PolicyOutcome::Ok(text),
                    Err(err) => PolicyOutcome::Err(err),
                },
            }
        }
        Err(err) => fail_closed(flags.format, &err),
    }
}

fn cmd_digest(args: &[String]) -> PolicyOutcome {
    let path = match parse_path_only(args) {
        Ok(p) => p,
        Err(err) => return PolicyOutcome::Err(err),
    };
    match load_and_validate_policy(Path::new(&path)) {
        Ok(loaded) => PolicyOutcome::Ok(format!("{}\n", loaded.policy_digest)),
        Err(err) => PolicyOutcome::Err(err),
    }
}

fn fail_closed(format: PolicyFormat, err: &str) -> PolicyOutcome {
    match format {
        PolicyFormat::Text => PolicyOutcome::Err(err.to_string()),
        PolicyFormat::Json => match render_invalid_json(err) {
            Ok(text) => PolicyOutcome::Fail(text),
            Err(e) => PolicyOutcome::Err(e),
        },
    }
}

fn parse_check_flags(args: &[String]) -> Result<CheckFlags, String> {
    let mut path: Option<String> = None;
    let mut format = PolicyFormat::Text;
    let mut saw_format = false;
    let mut expected_digest: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--policy" => {
                if path.is_some() {
                    return Err("duplicate policy path".into());
                }
                path = Some(
                    args.get(i + 1)
                        .ok_or("--policy needs a path")?
                        .clone(),
                );
                i += 2;
            }
            "--format" => {
                let value = args.get(i + 1).ok_or("--format needs a value")?;
                let parsed = parse_policy_format(value)?;
                if saw_format && parsed != format {
                    return Err("conflicting --format values".into());
                }
                format = parsed;
                saw_format = true;
                i += 2;
            }
            "--json" => {
                if saw_format && format != PolicyFormat::Json {
                    return Err("conflicting --json and --format".into());
                }
                format = PolicyFormat::Json;
                saw_format = true;
                i += 1;
            }
            "--expected-digest" => {
                let value = args
                    .get(i + 1)
                    .ok_or("--expected-digest needs a value")?
                    .clone();
                if expected_digest.is_some() && expected_digest.as_ref() != Some(&value) {
                    return Err("conflicting --expected-digest values".into());
                }
                expected_digest.replace(value);
                i += 2;
            }
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("unknown flag `{other}`"));
            }
            other if path.is_none() => {
                path = Some(other.to_string());
                i += 1;
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }
    let path = path.ok_or("policy check needs a policy.json path")?;
    Ok(CheckFlags {
        path,
        format,
        expected_digest,
    })
}

fn parse_path_only(args: &[String]) -> Result<String, String> {
    let mut path: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--policy" => {
                if path.is_some() {
                    return Err("duplicate policy path".into());
                }
                path = Some(
                    args.get(i + 1)
                        .ok_or("--policy needs a path")?
                        .clone(),
                );
                i += 2;
            }
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("unknown flag `{other}`"));
            }
            other if path.is_none() => {
                path = Some(other.to_string());
                i += 1;
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }
    path.ok_or_else(|| "policy digest needs a policy.json path".into())
}

fn parse_policy_format(value: &str) -> Result<PolicyFormat, String> {
    match value {
        "text" => Ok(PolicyFormat::Text),
        "json" => Ok(PolicyFormat::Json),
        other => Err(format!(
            "unknown --format `{other}` (expected text|json)"
        )),
    }
}

/// Strict `sha256:` + 64 lowercase hex (same grammar as audit-chain digests).
pub fn parse_expected_digest(raw: &str) -> Result<String, String> {
    if !is_audit_chain_hash(raw) {
        return Err(
            "malformed --expected-digest (expected sha256: followed by 64 lowercase hex digits)"
                .into(),
        );
    }
    Ok(raw.to_string())
}

/// Load a policy file through the hardened reader, validate, and compute
/// content `policy_digest`. Shared by `weave policy check|digest` and `weave gate`.
pub fn load_and_validate_policy(path: &Path) -> Result<LoadedPolicy, String> {
    let bytes = read_policy_bytes(path)?;
    let text = decode_policy_utf8(&bytes)?;
    let policy = parse_policy(&text).map_err(|err| sanitize_policy_parse_error(&err))?;
    validate_policy_extras(&policy)?;
    let policy_digest = sha256_hex_prefixed(text.as_bytes());
    let summary = summarize(&policy);
    Ok(LoadedPolicy {
        policy,
        policy_digest,
        summary,
    })
}

fn read_policy_bytes(path: &Path) -> Result<Vec<u8>, String> {
    // Never interpolate the path into errors (filenames may contain canaries /
    // control bytes). Callers already know which path they passed.
    fsutil::read_regular_file_bounded(path, MAX_POLICY_BYTES).map_err(|err| match err {
        BoundedReadError::Directory => "policy path is a directory".into(),
        BoundedReadError::NotRegular => "policy path is not a regular file".into(),
        BoundedReadError::Unreadable => "policy file is unreadable".into(),
        BoundedReadError::TooLarge => "policy file exceeds 1 MiB limit".into(),
    })
}

fn decode_policy_utf8(bytes: &[u8]) -> Result<String, String> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Err("policy file must not begin with a UTF-8 BOM".into());
    }
    String::from_utf8(bytes.to_vec()).map_err(|_| "policy file is not valid UTF-8".into())
}

/// Map parse/validate failures to fixed zero-echo messages. Never interpolate
/// field names, effect values, tool names, or other file-derived strings.
fn sanitize_policy_parse_error(err: &str) -> String {
    let msg = err
        .strip_prefix("invalid policy JSON: ")
        .unwrap_or(err);
    if msg.contains("unknown field") {
        return "policy contains an unknown field".into();
    }
    if msg.contains("deny_effects") || msg.contains("require_approval_for_effects") {
        return "policy contains an invalid effect value".into();
    }
    if msg.contains("policy_id") {
        return "policy contains an invalid policy_id".into();
    }
    "invalid policy JSON".into()
}

fn validate_policy_extras(policy: &Policy) -> Result<(), String> {
    if let Some(tools) = &policy.deny_tools {
        validate_tool_name_list(tools)?;
    }
    if let Some(tools) = &policy.allow_tools {
        validate_tool_name_list(tools)?;
    }
    if let Some(effects) = &policy.deny_effects {
        validate_no_duplicate_effects(effects)?;
    }
    if let Some(effects) = &policy.require_approval_for_effects {
        validate_no_duplicate_effects(effects)?;
    }
    Ok(())
}

fn validate_tool_name_list(tools: &[String]) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for name in tools {
        if name.trim().is_empty() {
            return Err("policy contains an empty tool entry".into());
        }
        if !seen.insert(name.as_str()) {
            return Err("policy contains a duplicate tool entry".into());
        }
    }
    Ok(())
}

fn validate_no_duplicate_effects(items: &[String]) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for item in items {
        if !seen.insert(item.as_str()) {
            return Err("policy contains a duplicate effect entry".into());
        }
    }
    Ok(())
}

fn summarize(policy: &Policy) -> PolicySummary {
    PolicySummary {
        policy_id: policy.policy_id.clone(),
        forbid_writes: policy.forbid_writes == Some(true),
        deny_effects: policy
            .deny_effects
            .as_ref()
            .map(Vec::len)
            .unwrap_or(0),
        deny_tools: policy.deny_tools.as_ref().map(Vec::len).unwrap_or(0),
        allow_tools: policy.allow_tools.as_ref().map(Vec::len),
        require_approval_for_effects: policy
            .require_approval_for_effects
            .as_ref()
            .map(Vec::len)
            .unwrap_or(0),
        max_calls: policy.max_calls,
        max_fan_out: policy.max_fan_out,
        max_stages: policy.max_stages,
    }
}

fn render_text(loaded: &LoadedPolicy) -> String {
    let s = &loaded.summary;
    let mut out = String::new();
    out.push_str("valid: true\n");
    out.push_str(&format!(
        "policy_digest: {}\n",
        escape_text_field(&loaded.policy_digest)
    ));
    if let Some(id) = &s.policy_id {
        out.push_str(&format!("policy_id: {}\n", escape_text_field(id)));
    }
    out.push_str("summary:\n");
    out.push_str(&format!("  forbid_writes: {}\n", s.forbid_writes));
    out.push_str(&format!("  deny_effects: {}\n", s.deny_effects));
    out.push_str(&format!("  deny_tools: {}\n", s.deny_tools));
    match s.allow_tools {
        Some(n) => out.push_str(&format!("  allow_tools: {n}\n")),
        None => out.push_str("  allow_tools: (unset)\n"),
    }
    out.push_str(&format!(
        "  require_approval_for_effects: {}\n",
        s.require_approval_for_effects
    ));
    out.push_str(&format!(
        "  max_calls: {}\n",
        display_opt_u64(s.max_calls)
    ));
    out.push_str(&format!(
        "  max_fan_out: {}\n",
        display_opt_u64(s.max_fan_out)
    ));
    out.push_str(&format!(
        "  max_stages: {}\n",
        display_opt_usize(s.max_stages)
    ));
    out
}

fn display_opt_u64(v: Option<u64>) -> String {
    match v {
        Some(n) => n.to_string(),
        None => "(unset)".into(),
    }
}

fn display_opt_usize(v: Option<usize>) -> String {
    match v {
        Some(n) => n.to_string(),
        None => "(unset)".into(),
    }
}

fn summary_json(s: &PolicySummary) -> serde_json::Value {
    json!({
        "forbid_writes": s.forbid_writes,
        "deny_effects": s.deny_effects,
        "deny_tools": s.deny_tools,
        "allow_tools": s.allow_tools,
        "require_approval_for_effects": s.require_approval_for_effects,
        "max_calls": s.max_calls,
        "max_fan_out": s.max_fan_out,
        "max_stages": s.max_stages,
    })
}

fn render_valid_json(loaded: &LoadedPolicy) -> Result<String, String> {
    let mut value = json!({
        "valid": true,
        "policy_digest": loaded.policy_digest,
        "summary": summary_json(&loaded.summary),
    });
    if let Some(id) = &loaded.summary.policy_id {
        value["policy_id"] = json!(id);
    }
    serde_json::to_string_pretty(&value).map_err(|err| err.to_string())
}

fn render_invalid_json(error: &str) -> Result<String, String> {
    let value = json!({
        "valid": false,
        "error": error,
        "errors": [error],
    });
    serde_json::to_string_pretty(&value).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "weave-cli-policy-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn content_digest_matches_sha256_hex_prefixed() {
        let path = temp_path("p.json");
        let body = br#"{ "forbid_writes": true, "deny_tools": ["charge"] }"#;
        fs::write(&path, body).unwrap();
        let loaded = load_and_validate_policy(&path).unwrap();
        assert_eq!(loaded.policy_digest, sha256_hex_prefixed(body));
        assert!(loaded.summary.forbid_writes);
        assert_eq!(loaded.summary.deny_tools, 1);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn rejects_bom_unknown_field_and_empty_tool_zero_echo() {
        const CANARY: &str = "SUPER_SECRET_CANARY_999";
        let path = temp_path("bom.json");
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(br#"{"forbid_writes":true}"#);
        fs::write(&path, &bytes).unwrap();
        assert!(load_and_validate_policy(&path)
            .unwrap_err()
            .contains("BOM"));

        fs::write(
            &path,
            format!(r#"{{ "{CANARY}": true }}"#).as_bytes(),
        )
        .unwrap();
        let err = load_and_validate_policy(&path).unwrap_err();
        assert!(err.contains("unknown field"), "{err}");
        assert!(!err.contains(CANARY), "{err}");

        fs::write(
            &path,
            format!(r#"{{ "deny_effects": ["{CANARY}"] }}"#).as_bytes(),
        )
        .unwrap();
        let err = load_and_validate_policy(&path).unwrap_err();
        assert!(err.contains("invalid effect"), "{err}");
        assert!(!err.contains(CANARY), "{err}");

        fs::write(&path, br#"{ "deny_tools": ["  "] }"#).unwrap();
        assert!(load_and_validate_policy(&path)
            .unwrap_err()
            .contains("empty tool"));

        fs::write(
            &path,
            format!(r#"{{ "deny_tools": ["{CANARY}", "{CANARY}"] }}"#).as_bytes(),
        )
        .unwrap();
        let err = load_and_validate_policy(&path).unwrap_err();
        assert!(err.contains("duplicate tool"), "{err}");
        assert!(!err.contains(CANARY), "{err}");

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn expected_digest_grammar() {
        assert!(parse_expected_digest(&format!("sha256:{}", "a".repeat(64))).is_ok());
        assert!(parse_expected_digest(&format!("sha256:{}", "A".repeat(64))).is_err());
        assert!(parse_expected_digest("sha256:dead").is_err());
    }

    fn decode_hex(hex: &str) -> Vec<u8> {
        assert!(hex.len().is_multiple_of(2), "odd hex length");
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
            .collect()
    }

    fn fixture_bytes(case: &serde_json::Value) -> Vec<u8> {
        if let Some(hex) = case.get("input_hex").and_then(|v| v.as_str()) {
            decode_hex(hex)
        } else {
            case.get("input")
                .and_then(|v| v.as_str())
                .expect("input or input_hex")
                .as_bytes()
                .to_vec()
        }
    }

    /// Shared golden vectors consumed by Rust / Python / TypeScript SDKs.
    #[test]
    fn policy_digest_shared_golden_vectors() {
        let raw = include_str!("../../../tests/fixtures/policy_digest_vectors.json");
        let doc: serde_json::Value =
            serde_json::from_str(raw).expect("policy_digest_vectors.json");
        let valid = doc["valid"].as_array().expect("valid array");
        let invalid = doc["invalid"].as_array().expect("invalid array");
        assert!(!valid.is_empty(), "valid vectors must be non-empty");
        assert!(!invalid.is_empty(), "invalid vectors must be non-empty");

        for case in valid {
            let id = case["id"].as_str().unwrap_or("?");
            let bytes = fixture_bytes(case);
            let path = temp_path(&format!("{id}.json"));
            fs::write(&path, &bytes).unwrap();
            let loaded = load_and_validate_policy(&path).unwrap_or_else(|err| {
                panic!("valid case {id} failed validation: {err}");
            });
            let expected = case["policy_digest"].as_str().expect("policy_digest");
            assert_eq!(
                loaded.policy_digest, expected,
                "policy_digest mismatch for {id}"
            );
            assert_eq!(
                loaded.policy_digest,
                sha256_hex_prefixed(String::from_utf8(bytes).unwrap().as_bytes()),
                "digest must be sha256 of exact UTF-8 bytes for {id}"
            );
            let _ = fs::remove_file(&path);
        }

        for case in invalid {
            let id = case["id"].as_str().unwrap_or("?");
            let bytes = fixture_bytes(case);
            let path = temp_path(&format!("bad-{id}.json"));
            fs::write(&path, &bytes).unwrap();
            let err = load_and_validate_policy(&path).expect_err(&format!(
                "invalid case {id} should fail closed"
            ));
            if let Some(subs) = case.get("error_substrings").and_then(|v| v.as_array()) {
                for sub in subs {
                    let s = sub.as_str().unwrap_or("");
                    assert!(
                        err.contains(s),
                        "case {id}: expected {s:?} in {err:?}"
                    );
                }
            }
            if let Some(forbidden) = case.get("must_not_echo").and_then(|v| v.as_array()) {
                for marker in forbidden {
                    let m = marker.as_str().unwrap_or("");
                    assert!(
                        !err.contains(m),
                        "case {id}: zero-echo violated, found {m:?} in {err:?}"
                    );
                }
            }
            let _ = fs::remove_file(&path);
        }

        // Exact-bytes pairs: formatting / key-order changes must change the digest.
        if let Some(pairs) = doc.get("exact_bytes_pairs").and_then(|v| v.as_array()) {
            let by_id: std::collections::BTreeMap<&str, &serde_json::Value> = valid
                .iter()
                .filter_map(|v| v.get("id").and_then(|i| i.as_str()).map(|id| (id, v)))
                .collect();
            for pair in pairs {
                let left = pair["left"].as_str().expect("left");
                let right = pair["right"].as_str().expect("right");
                let same = pair["same_digest"].as_bool().expect("same_digest");
                let a = by_id[left]["policy_digest"].as_str().unwrap();
                let b = by_id[right]["policy_digest"].as_str().unwrap();
                assert_eq!(a == b, same, "exact_bytes_pairs {} vs {}", left, right);
            }
        }
    }
}
