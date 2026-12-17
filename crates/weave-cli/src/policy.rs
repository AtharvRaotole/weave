//! `weave policy check|id` — fail-closed policy.json validation and content hash.
//!
//! `policy_id` is `sha256:` + SHA-256 of the exact UTF-8 file bytes (same digest
//! `weave::sha256_hex_prefixed` uses for audit-chain fingerprints). Any tool that
//! reads the same on-disk bytes — `weave gate --policy`, `weave receipt sign
//! --policy-id`, `weave-mcp --policy` — must agree on this id.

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

/// Loaded + validated policy together with its content `policy_id`.
#[derive(Clone, Debug)]
pub struct LoadedPolicy {
    pub policy: Policy,
    /// `sha256:<64 lowercase hex>` of the exact UTF-8 file bytes.
    pub policy_id: String,
    pub summary: PolicySummary,
}

#[derive(Clone, Debug)]
pub struct PolicySummary {
    pub declared_id: Option<String>,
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
        "id" => cmd_id(&args[1..]),
        other => PolicyOutcome::Err(format!(
            "unknown policy subcommand `{other}`\n{POLICY_HELP}"
        )),
    }
}

const POLICY_HELP: &str = "\
weave policy check <policy.json | --policy PATH>
            [--format text|json] [--expected-policy-id sha256:HEX | --expect-id sha256:HEX]
weave policy id <policy.json | --policy PATH>

Validate a fail-closed policy.json (deny_unknown_fields) and print its content
policy_id (sha256 of the exact UTF-8 file bytes). Same digest for weave gate
--policy / weave-mcp --policy / weave receipt --policy-id. Regular files only
(max 1 MiB); directories, FIFOs, devices, UTF-8 BOM, and invalid UTF-8 fail closed
without hanging or echoing file contents.
";

struct CheckFlags {
    path: String,
    format: PolicyFormat,
    expected_policy_id: Option<String>,
}

fn cmd_check(args: &[String]) -> PolicyOutcome {
    let flags = match parse_check_flags(args) {
        Ok(f) => f,
        Err(err) => return PolicyOutcome::Err(err),
    };
    match load_and_validate_policy(Path::new(&flags.path)) {
        Ok(loaded) => {
            if let Some(expected) = flags.expected_policy_id.as_deref() {
                if expected != loaded.policy_id {
                    let msg = format!(
                        "policy_id mismatch: expected {}, got {}",
                        escape_text_field(expected),
                        escape_text_field(&loaded.policy_id)
                    );
                    return match flags.format {
                        PolicyFormat::Text => PolicyOutcome::Err(msg),
                        PolicyFormat::Json => match render_invalid_json(&msg) {
                            Ok(text) => PolicyOutcome::Fail(text),
                            Err(err) => PolicyOutcome::Err(err),
                        },
                    };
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
        Err(err) => match flags.format {
            PolicyFormat::Text => PolicyOutcome::Err(err),
            PolicyFormat::Json => match render_invalid_json(&err) {
                Ok(text) => PolicyOutcome::Fail(text),
                Err(e) => PolicyOutcome::Err(e),
            },
        },
    }
}

fn cmd_id(args: &[String]) -> PolicyOutcome {
    let path = match parse_path_only(args) {
        Ok(p) => p,
        Err(err) => return PolicyOutcome::Err(err),
    };
    match load_and_validate_policy(Path::new(&path)) {
        Ok(loaded) => PolicyOutcome::Ok(format!("{}\n", loaded.policy_id)),
        Err(err) => PolicyOutcome::Err(err),
    }
}

fn parse_check_flags(args: &[String]) -> Result<CheckFlags, String> {
    let mut path: Option<String> = None;
    let mut format = PolicyFormat::Text;
    let mut saw_format = false;
    let mut expected_policy_id: Option<String> = None;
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
            "--expected-policy-id" | "--expect-id" => {
                let flag = args[i].as_str();
                let value = args
                    .get(i + 1)
                    .ok_or_else(|| format!("{flag} needs a value"))?;
                let parsed = parse_expected_policy_id(value)?;
                if expected_policy_id.is_some() && expected_policy_id.as_ref() != Some(&parsed) {
                    return Err("conflicting --expected-policy-id / --expect-id values".into());
                }
                expected_policy_id.replace(parsed);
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
        expected_policy_id,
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
    path.ok_or_else(|| "policy id needs a policy.json path".into())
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
pub fn parse_expected_policy_id(raw: &str) -> Result<String, String> {
    if !is_audit_chain_hash(raw) {
        return Err(
            "malformed --expected-policy-id (expected sha256: followed by 64 lowercase hex digits)"
                .into(),
        );
    }
    Ok(raw.to_string())
}

/// Load a policy file through the hardened reader, validate, and compute
/// content `policy_id`. Shared by `weave policy check|id` and `weave gate`.
pub fn load_and_validate_policy(path: &Path) -> Result<LoadedPolicy, String> {
    let bytes = read_policy_bytes(path)?;
    let text = decode_policy_utf8(&bytes)?;
    let policy = parse_policy(&text).map_err(|err| sanitize_policy_parse_error(&err))?;
    validate_policy_extras(&policy)?;
    let policy_id = sha256_hex_prefixed(text.as_bytes());
    let summary = summarize(&policy);
    Ok(LoadedPolicy {
        policy,
        policy_id,
        summary,
    })
}

fn read_policy_bytes(path: &Path) -> Result<Vec<u8>, String> {
    fsutil::read_regular_file_bounded(path, MAX_POLICY_BYTES).map_err(|err| match err {
        BoundedReadError::Directory => format!(
            "policy path `{}` is a directory",
            path.display()
        ),
        BoundedReadError::NotRegular => format!(
            "policy path `{}` is not a regular file",
            path.display()
        ),
        BoundedReadError::Unreadable => format!(
            "policy file `{}` is unreadable",
            path.display()
        ),
        BoundedReadError::TooLarge => {
            "policy file exceeds 1 MiB limit".into()
        }
    })
}

fn decode_policy_utf8(bytes: &[u8]) -> Result<String, String> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Err("policy file must not begin with a UTF-8 BOM".into());
    }
    String::from_utf8(bytes.to_vec()).map_err(|_| "policy file is not valid UTF-8".into())
}

/// Strip serde path/byte-offset detail that can leak file fragments; keep the
/// high-level reason (unknown field, type error, EOF).
fn sanitize_policy_parse_error(err: &str) -> String {
    // `parse_policy` prefixes with `invalid policy JSON: `.
    let msg = err
        .strip_prefix("invalid policy JSON: ")
        .unwrap_or(err);
    if msg.contains("unknown field") {
        // Keep the field name (safe) but drop `expected ...` lists that are long.
        if let Some(field) = extract_unknown_field(msg) {
            return format!("invalid policy JSON: unknown field `{field}`");
        }
    }
    // Never include raw JSON excerpts; serde sometimes quotes values.
    if msg.contains("at line") || msg.contains("at column") {
        return "invalid policy JSON".into();
    }
    format!("invalid policy JSON: {msg}")
}

fn extract_unknown_field(msg: &str) -> Option<&str> {
    let start = msg.find('`')? + 1;
    let end = msg[start..].find('`')? + start;
    Some(&msg[start..end])
}

fn validate_policy_extras(policy: &Policy) -> Result<(), String> {
    if let Some(tools) = &policy.deny_tools {
        validate_tool_name_list("deny_tools", tools)?;
    }
    if let Some(tools) = &policy.allow_tools {
        validate_tool_name_list("allow_tools", tools)?;
    }
    if let Some(effects) = &policy.deny_effects {
        validate_no_duplicates("deny_effects", effects)?;
    }
    if let Some(effects) = &policy.require_approval_for_effects {
        validate_no_duplicates("require_approval_for_effects", effects)?;
    }
    Ok(())
}

fn validate_tool_name_list(field: &str, tools: &[String]) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for name in tools {
        if name.trim().is_empty() {
            return Err(format!(
                "{field} entries must not be empty or whitespace-only"
            ));
        }
        if !seen.insert(name.as_str()) {
            return Err(format!("duplicate {field} entry `{name}`"));
        }
    }
    Ok(())
}

fn validate_no_duplicates(field: &str, items: &[String]) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for item in items {
        if !seen.insert(item.as_str()) {
            return Err(format!("duplicate {field} entry `{item}`"));
        }
    }
    Ok(())
}

fn summarize(policy: &Policy) -> PolicySummary {
    PolicySummary {
        declared_id: policy.policy_id.clone(),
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
        "policy_id: {}\n",
        escape_text_field(&loaded.policy_id)
    ));
    if let Some(id) = &s.declared_id {
        out.push_str(&format!("id: {}\n", escape_text_field(id)));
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
        "id": s.declared_id,
    })
}

fn render_valid_json(loaded: &LoadedPolicy) -> Result<String, String> {
    let value = json!({
        "valid": true,
        "policy_id": loaded.policy_id,
        "summary": summary_json(&loaded.summary),
    });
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
    fn content_hash_matches_sha256_hex_prefixed() {
        let path = temp_path("p.json");
        let body = br#"{ "forbid_writes": true, "deny_tools": ["charge"] }"#;
        fs::write(&path, body).unwrap();
        let loaded = load_and_validate_policy(&path).unwrap();
        assert_eq!(loaded.policy_id, sha256_hex_prefixed(body));
        assert!(loaded.summary.forbid_writes);
        assert_eq!(loaded.summary.deny_tools, 1);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn rejects_bom_unknown_field_and_empty_tool() {
        let path = temp_path("bom.json");
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(br#"{"forbid_writes":true}"#);
        fs::write(&path, &bytes).unwrap();
        assert!(load_and_validate_policy(&path)
            .unwrap_err()
            .contains("BOM"));

        fs::write(&path, br#"{ "forbid_write": true }"#).unwrap();
        let err = load_and_validate_policy(&path).unwrap_err();
        assert!(err.contains("unknown field"), "{err}");
        assert!(!err.contains("forbid_write\":"), "{err}");

        fs::write(&path, br#"{ "deny_tools": ["  "] }"#).unwrap();
        assert!(load_and_validate_policy(&path)
            .unwrap_err()
            .contains("whitespace"));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn expected_policy_id_grammar() {
        assert!(parse_expected_policy_id(&format!("sha256:{}", "a".repeat(64))).is_ok());
        assert!(parse_expected_policy_id(&format!("sha256:{}", "A".repeat(64))).is_err());
        assert!(parse_expected_policy_id("sha256:dead").is_err());
    }
}
