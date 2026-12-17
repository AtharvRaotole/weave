//! `weave receipt sign|verify` — mint and verify canonical HMAC ApprovalReceipts.

use std::env;
use std::io::Read;
use std::path::Path;

use weave::governance::{
    check_receipt_allowed_writes, check_receipt_max_ttl, check_receipt_policy_id,
    expires_at_from_ttl_secs, is_audit_chain_hash, plan_hash, receipt_now_utc,
    sign_approval_receipt, verify_receipt, ApprovalReceipt, ReceiptError, SignApprovalReceipt,
    MAX_RECEIPT_TTL_SECS,
};

use crate::audit::escape_text_field;
use crate::fsutil::{self, RegularFileError};
use crate::source;
use crate::tools::{engine_from, load_tools_file, merge_tools, parse_tool, ToolFlag};

const MAX_RECEIPT_BYTES: u64 = 1024 * 1024;

/// CLI outcome for receipt subcommands (mapped by `main`).
pub enum ReceiptOutcome {
    Ok(String),
    /// Cryptographic / policy verification failed (exit 2).
    Denied(String),
    /// Usage / IO / malformed input (exit 1).
    Err(String),
}

pub fn run(args: &[String]) -> ReceiptOutcome {
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        return ReceiptOutcome::Ok(RECEIPT_HELP.to_string());
    }
    match args[0].as_str() {
        "sign" => cmd_sign(&args[1..]),
        "verify" => cmd_verify(&args[1..]),
        other => ReceiptOutcome::Err(format!(
            "unknown receipt subcommand `{other}`\n{RECEIPT_HELP}"
        )),
    }
}

const RECEIPT_HELP: &str = "\
weave receipt sign <plan.wv | -> | --plan-hash sha256:HEX
            --approved-by APPROVER --secret-env VAR
            [--ttl-secs N | --expires-at RFC3339]
            [--policy-id ID] [--allow-write TOOL]...
            [--tools-file PATH] [--tool name=...,effect=...,arity=N]
            [--out PATH]
weave receipt verify <receipt.json>
            (--plan <plan.wv | -> | --plan-hash sha256:HEX)
            --secret-env VAR
            [--policy-id ID] [--max-ttl-secs N]
            [--tools-file PATH] [--tool ...]
            [--format text|json]

Mint or verify canonical HMAC-SHA256 ApprovalReceipt JSON (same payload as
weave-mcp / Python weave.governance / @weave-lang/sdk). The HMAC secret is
read only from --secret-env (never as a CLI flag). Secrets and receipt
signatures are never echoed on error paths.
";

struct SignFlags {
    plan: Option<String>,
    plan_hash: Option<String>,
    approved_by: Option<String>,
    secret_env: Option<String>,
    ttl_secs: Option<u64>,
    expires_at: Option<String>,
    policy_id: Option<String>,
    allow_writes: Vec<String>,
    tools: Vec<ToolFlag>,
    out: Option<String>,
}

struct VerifyFlags {
    receipt: Option<String>,
    plan: Option<String>,
    plan_hash: Option<String>,
    secret_env: Option<String>,
    policy_id: Option<String>,
    max_ttl_secs: Option<u64>,
    tools: Vec<ToolFlag>,
    format: VerifyFormat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VerifyFormat {
    Text,
    Json,
}

fn cmd_sign(args: &[String]) -> ReceiptOutcome {
    let flags = match parse_sign_flags(args) {
        Ok(f) => f,
        Err(err) => return ReceiptOutcome::Err(err),
    };
    let approved_by = match flags.approved_by.as_deref() {
        Some(v) => v,
        None => return ReceiptOutcome::Err("--approved-by is required".into()),
    };
    let secret_env = match flags.secret_env.as_deref() {
        Some(v) => v,
        None => return ReceiptOutcome::Err("--secret-env is required".into()),
    };
    let secret = match load_secret_env(secret_env, "--secret-env") {
        Ok(s) => s,
        Err(err) => return ReceiptOutcome::Err(err),
    };

    let digest = match resolve_plan_hash(flags.plan.as_deref(), flags.plan_hash.as_deref(), &flags.tools)
    {
        Ok(d) => d,
        Err(err) => return ReceiptOutcome::Err(err),
    };

    if flags.ttl_secs.is_some() && flags.expires_at.is_some() {
        return ReceiptOutcome::Err("--ttl-secs and --expires-at are mutually exclusive".into());
    }
    let expires_at = match (flags.ttl_secs, flags.expires_at.as_deref()) {
        (Some(secs), None) => match expires_at_from_ttl_secs(secs) {
            Ok(s) => Some(s),
            Err(err) => return ReceiptOutcome::Err(err.to_string()),
        },
        (None, Some(raw)) => Some(raw.to_string()),
        (None, None) => None,
        (Some(_), Some(_)) => unreachable!(),
    };

    let receipt = match sign_approval_receipt(SignApprovalReceipt {
        plan_hash: &digest,
        approved_by,
        secret: &secret,
        expires_at: expires_at.as_deref(),
        policy_id: flags.policy_id.as_deref(),
        allowed_writes: &flags.allow_writes,
        approved_at: None,
    }) {
        Ok(r) => r,
        Err(err) => return ReceiptOutcome::Err(err.to_string()),
    };

    let json = match render_receipt_json(&receipt) {
        Ok(t) => t,
        Err(err) => return ReceiptOutcome::Err(err),
    };

    // Defense-in-depth: never leak the HMAC secret into the receipt JSON path.
    if json_contains_secret(&json, &secret) {
        return ReceiptOutcome::Err("internal error: secret leaked into receipt output".into());
    }

    if let Some(path) = flags.out.as_deref() {
        match fsutil::write_regular_file_0600(Path::new(path), json.as_bytes()) {
            Ok(()) => ReceiptOutcome::Ok(String::new()),
            Err(RegularFileError::Directory) => {
                ReceiptOutcome::Err("--out path is a directory".into())
            }
            Err(RegularFileError::NotRegular) => {
                ReceiptOutcome::Err("--out path is not a regular file".into())
            }
            Err(RegularFileError::Unreadable) => {
                ReceiptOutcome::Err(format!("--out path is unwritable: {path}"))
            }
        }
    } else {
        ReceiptOutcome::Ok(json)
    }
}

fn cmd_verify(args: &[String]) -> ReceiptOutcome {
    let flags = match parse_verify_flags(args) {
        Ok(f) => f,
        Err(err) => return ReceiptOutcome::Err(err),
    };
    let receipt_path = match flags.receipt.as_deref() {
        Some(p) => p,
        None => return ReceiptOutcome::Err("receipt verify needs a <receipt.json> path".into()),
    };
    let secret_env = match flags.secret_env.as_deref() {
        Some(v) => v,
        None => return ReceiptOutcome::Err("--secret-env is required".into()),
    };
    let secret = match load_secret_env(secret_env, "--secret-env") {
        Ok(s) => s,
        Err(err) => return ReceiptOutcome::Err(err),
    };

    let receipt = match load_receipt_file(receipt_path) {
        Ok(r) => r,
        Err(err) => return ReceiptOutcome::Err(err),
    };
    let signature = receipt.signature.clone();

    let (digest, plan_write_tools) =
        match resolve_plan_for_verify(flags.plan.as_deref(), flags.plan_hash.as_deref(), &flags.tools)
        {
            Ok(v) => v,
            Err(err) => return ReceiptOutcome::Err(err),
        };

    // Cryptographic verification first.
    if let Err(err) = verify_receipt(&receipt, &digest, Some(secret.as_slice())) {
        return verification_failed(&flags, &receipt, &err, &secret, signature.as_deref());
    }

    if let Some(policy_id) = flags.policy_id.as_deref() {
        if let Err(err) = check_receipt_policy_id(&receipt, policy_id) {
            return verification_failed(&flags, &receipt, &err, &secret, signature.as_deref());
        }
    }

    if let Some(max_ttl) = flags.max_ttl_secs {
        if let Err(err) = check_receipt_max_ttl(&receipt, max_ttl, &receipt_now_utc()) {
            return verification_failed(&flags, &receipt, &err, &secret, signature.as_deref());
        }
    }

    // When verifying against a live plan, enforce allowed_writes subset.
    if flags.plan.is_some() {
        if let Err(err) = check_receipt_allowed_writes(&receipt, &plan_write_tools) {
            return verification_failed(&flags, &receipt, &err, &secret, signature.as_deref());
        }
    }

    let text = match flags.format {
        VerifyFormat::Text => render_verify_text(&receipt, true, None),
        VerifyFormat::Json => match render_verify_json(&receipt, true, None) {
            Ok(t) => t,
            Err(err) => return ReceiptOutcome::Err(err),
        },
    };
    if let Some(sig) = signature.as_deref() {
        if text.contains(sig) {
            return ReceiptOutcome::Err(
                "internal error: approval signature leaked into verify output".into(),
            );
        }
    }
    if text_contains_secret(&text, &secret) {
        return ReceiptOutcome::Err("internal error: secret leaked into verify output".into());
    }
    ReceiptOutcome::Ok(text)
}

fn verification_failed(
    flags: &VerifyFlags,
    receipt: &ApprovalReceipt,
    err: &ReceiptError,
    secret: &[u8],
    signature: Option<&str>,
) -> ReceiptOutcome {
    let reason = err.to_string();
    let text = match flags.format {
        VerifyFormat::Text => render_verify_text(receipt, false, Some(&reason)),
        VerifyFormat::Json => match render_verify_json(receipt, false, Some(&reason)) {
            Ok(t) => t,
            Err(e) => return ReceiptOutcome::Err(e),
        },
    };
    if let Some(sig) = signature {
        if text.contains(sig) {
            return ReceiptOutcome::Err(
                "internal error: approval signature leaked into verify output".into(),
            );
        }
    }
    if text_contains_secret(&text, secret) {
        return ReceiptOutcome::Err("internal error: secret leaked into verify output".into());
    }
    // Also ensure the reason itself never carried the secret/signature.
    if let Some(sig) = signature {
        if reason.contains(sig) {
            return ReceiptOutcome::Err(
                "internal error: approval signature leaked into verify error".into(),
            );
        }
    }
    if text_contains_secret(&reason, secret) {
        return ReceiptOutcome::Err("internal error: secret leaked into verify error".into());
    }
    ReceiptOutcome::Denied(text)
}

fn render_verify_text(receipt: &ApprovalReceipt, ok: bool, reason: Option<&str>) -> String {
    let mut out = String::new();
    if ok {
        out.push_str("valid\n");
    } else {
        out.push_str("invalid\n");
        if let Some(reason) = reason {
            out.push_str(&format!("reason: {}\n", escape_text_field(reason)));
        }
    }
    out.push_str(&format!("plan_hash {}\n", escape_text_field(&receipt.plan_hash)));
    if let Some(approver) = &receipt.approver {
        out.push_str(&format!(
            "approved_by {}\n",
            escape_text_field(approver)
        ));
    }
    if let Some(policy_id) = &receipt.policy_id {
        out.push_str(&format!("policy_id {}\n", escape_text_field(policy_id)));
    }
    if let Some(expires_at) = &receipt.expires_at {
        out.push_str(&format!("expires_at {}\n", escape_text_field(expires_at)));
    }
    out
}

fn render_verify_json(
    receipt: &ApprovalReceipt,
    ok: bool,
    reason: Option<&str>,
) -> Result<String, String> {
    let mut value = serde_json::json!({
        "valid": ok,
        "plan_hash": receipt.plan_hash,
    });
    if let Some(reason) = reason {
        value["reason"] = serde_json::Value::String(reason.to_string());
    }
    if let Some(approver) = &receipt.approver {
        value["approved_by"] = serde_json::Value::String(approver.clone());
    }
    if let Some(policy_id) = &receipt.policy_id {
        value["policy_id"] = serde_json::Value::String(policy_id.clone());
    }
    if let Some(expires_at) = &receipt.expires_at {
        value["expires_at"] = serde_json::Value::String(expires_at.clone());
    }
    // Never include signature.
    serde_json::to_string_pretty(&value).map_err(|err| err.to_string())
}

fn render_receipt_json(receipt: &ApprovalReceipt) -> Result<String, String> {
    let value = serde_json::json!({
        "plan_hash": receipt.plan_hash,
        "approved_at": receipt.approved_at,
        "approver": receipt.approver,
        "policy_id": receipt.policy_id,
        "allowed_writes": receipt.allowed_writes,
        "signature": receipt.signature,
        "expires_at": receipt.expires_at,
    });
    serde_json::to_string_pretty(&value).map_err(|err| err.to_string())
}

fn resolve_plan_hash(
    plan: Option<&str>,
    plan_hash_flag: Option<&str>,
    tools: &[ToolFlag],
) -> Result<String, String> {
    match (plan, plan_hash_flag) {
        (Some(_), Some(_)) => Err(
            "provide exactly one of <plan.wv> or --plan-hash (not both)".into(),
        ),
        (None, None) => Err(
            "provide exactly one of <plan.wv> or --plan-hash".into(),
        ),
        (None, Some(raw)) => parse_plan_hash_flag(raw),
        (Some(path), None) => {
            let (digest, _) = compile_plan_hash(path, tools)?;
            Ok(digest)
        }
    }
}

fn resolve_plan_for_verify(
    plan: Option<&str>,
    plan_hash_flag: Option<&str>,
    tools: &[ToolFlag],
) -> Result<(String, Vec<String>), String> {
    match (plan, plan_hash_flag) {
        (Some(_), Some(_)) => Err(
            "provide exactly one of --plan or --plan-hash (not both)".into(),
        ),
        (None, None) => Err(
            "provide exactly one of --plan or --plan-hash".into(),
        ),
        (None, Some(raw)) => Ok((parse_plan_hash_flag(raw)?, Vec::new())),
        (Some(path), None) => compile_plan_hash(path, tools),
    }
}

fn parse_plan_hash_flag(raw: &str) -> Result<String, String> {
    if !is_audit_chain_hash(raw) {
        return Err(
            "malformed --plan-hash (expected sha256: followed by 64 lowercase hex digits)".into(),
        );
    }
    Ok(raw[7..].to_string()) // strip "sha256:"
}

fn compile_plan_hash(path: &str, tools: &[ToolFlag]) -> Result<(String, Vec<String>), String> {
    let source = read_plan_source(path)?;
    let engine = engine_from(tools);
    let diags = engine.check(&source);
    if !diags.is_empty() {
        return Err(diags
            .iter()
            .map(|d| d.to_string())
            .collect::<Vec<_>>()
            .join("\n"));
    }
    let plan = engine.plan(&source).map_err(|err| err.to_string())?;
    let digest = plan_hash(&plan)?;
    let mut writes: Vec<String> = plan
        .calls
        .iter()
        .filter(|c| c.effect == "reversible" || c.effect == "irreversible")
        .map(|c| c.tool.clone())
        .collect();
    writes.sort();
    writes.dedup();
    Ok((digest, writes))
}

fn read_plan_source(path: &str) -> Result<String, String> {
    if path == "-" {
        return source::read_script("-");
    }
    use std::io::Read as _;
    let file = fsutil::open_regular_file(Path::new(path)).map_err(|err| match err {
        RegularFileError::Directory => format!("{path}: plan path is a directory"),
        RegularFileError::NotRegular => format!("{path}: plan path is not a regular file"),
        RegularFileError::Unreadable => format!("{path}: plan file is unreadable"),
    })?;
    let mut limited = file.take(source::MAX_SCRIPT_BYTES + 1);
    let mut bytes = Vec::new();
    limited
        .read_to_end(&mut bytes)
        .map_err(|_| format!("{path}: plan file is unreadable"))?;
    if bytes.len() as u64 > source::MAX_SCRIPT_BYTES {
        return Err(format!(
            "{path}: script exceeds {} byte limit",
            source::MAX_SCRIPT_BYTES
        ));
    }
    String::from_utf8(bytes).map_err(|err| format!("{path}: {err}"))
}

fn load_receipt_file(path: &str) -> Result<ApprovalReceipt, String> {
    let file = fsutil::open_regular_file(Path::new(path)).map_err(|err| match err {
        RegularFileError::Directory => "receipt path is a directory".to_string(),
        RegularFileError::NotRegular => "receipt path is not a regular file".to_string(),
        RegularFileError::Unreadable => "receipt file is unreadable".to_string(),
    })?;
    let mut limited = file.take(MAX_RECEIPT_BYTES + 1);
    let mut bytes = Vec::new();
    limited
        .read_to_end(&mut bytes)
        .map_err(|_| "receipt file is unreadable".to_string())?;
    if bytes.len() as u64 > MAX_RECEIPT_BYTES {
        return Err("receipt file exceeds 1 MiB limit".into());
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| "receipt is not valid JSON".to_string())?;
    ApprovalReceipt::from_value(&value).map_err(|err| err.to_string())
}

fn load_secret_env(var: &str, flag: &str) -> Result<Vec<u8>, String> {
    if var.is_empty() {
        return Err(format!("{flag} needs a variable name"));
    }
    match env::var(var) {
        Ok(value) if !value.is_empty() => Ok(value.into_bytes()),
        Ok(_) => Err(format!(
            "environment variable `{var}` for {flag} is empty"
        )),
        Err(_) => Err(format!(
            "environment variable `{var}` for {flag} is unset"
        )),
    }
}

fn json_contains_secret(json: &str, secret: &[u8]) -> bool {
    text_contains_secret(json, secret)
}

fn text_contains_secret(text: &str, secret: &[u8]) -> bool {
    if secret.is_empty() {
        return false;
    }
    let Ok(secret_str) = std::str::from_utf8(secret) else {
        // Non-UTF8 secrets cannot appear in UTF-8 text output as-is.
        return false;
    };
    text.contains(secret_str)
}

fn parse_sign_flags(args: &[String]) -> Result<SignFlags, String> {
    let mut plan = None;
    let mut plan_hash = None;
    let mut approved_by = None;
    let mut secret_env = None;
    let mut ttl_secs = None;
    let mut expires_at = None;
    let mut policy_id = None;
    let mut allow_writes = Vec::new();
    let mut flag_tools = Vec::new();
    let mut file_tools = Vec::new();
    let mut out = None;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--plan-hash" => {
                if plan_hash.is_some() {
                    return Err("duplicate --plan-hash".into());
                }
                plan_hash = Some(
                    args.get(i + 1)
                        .ok_or("--plan-hash needs a value")?
                        .clone(),
                );
                i += 2;
            }
            "--approved-by" => {
                if approved_by.is_some() {
                    return Err("duplicate --approved-by".into());
                }
                approved_by = Some(
                    args.get(i + 1)
                        .ok_or("--approved-by needs a value")?
                        .clone(),
                );
                i += 2;
            }
            "--secret-env" => {
                if secret_env.is_some() {
                    return Err("duplicate --secret-env".into());
                }
                secret_env = Some(
                    args.get(i + 1)
                        .ok_or("--secret-env needs a variable name")?
                        .clone(),
                );
                i += 2;
            }
            "--ttl-secs" => {
                if ttl_secs.is_some() {
                    return Err("duplicate --ttl-secs".into());
                }
                let raw = args
                    .get(i + 1)
                    .ok_or("--ttl-secs needs a positive integer")?;
                let secs: u64 = raw
                    .parse()
                    .map_err(|_| format!("bad --ttl-secs `{raw}`"))?;
                if !(1..=MAX_RECEIPT_TTL_SECS).contains(&secs) {
                    return Err(format!(
                        "--ttl-secs must be in 1..={MAX_RECEIPT_TTL_SECS}"
                    ));
                }
                ttl_secs = Some(secs);
                i += 2;
            }
            "--expires-at" => {
                if expires_at.is_some() {
                    return Err("duplicate --expires-at".into());
                }
                expires_at = Some(
                    args.get(i + 1)
                        .ok_or("--expires-at needs a value")?
                        .clone(),
                );
                i += 2;
            }
            "--policy-id" => {
                if policy_id.is_some() {
                    return Err("duplicate --policy-id".into());
                }
                policy_id = Some(
                    args.get(i + 1)
                        .ok_or("--policy-id needs a value")?
                        .clone(),
                );
                i += 2;
            }
            "--allow-write" => {
                let tool = args
                    .get(i + 1)
                    .ok_or("--allow-write needs a tool name")?
                    .clone();
                if tool.is_empty() {
                    return Err("--allow-write tool name must not be empty".into());
                }
                allow_writes.push(tool);
                i += 2;
            }
            "--tools-file" => {
                let path = args.get(i + 1).ok_or("--tools-file needs a path")?;
                file_tools.extend(load_tools_file(path)?);
                i += 2;
            }
            "--tool" => {
                let spec = args.get(i + 1).ok_or("--tool needs a value")?;
                flag_tools.push(parse_tool(spec)?);
                i += 2;
            }
            "--out" => {
                if out.is_some() {
                    return Err("duplicate --out".into());
                }
                out = Some(args.get(i + 1).ok_or("--out needs a path")?.clone());
                i += 2;
            }
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("unknown flag `{other}`"));
            }
            other if plan.is_none() => {
                plan = Some(other.to_string());
                i += 1;
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }
    let tools = merge_tools(file_tools, flag_tools)?;
    Ok(SignFlags {
        plan,
        plan_hash,
        approved_by,
        secret_env,
        ttl_secs,
        expires_at,
        policy_id,
        allow_writes,
        tools,
        out,
    })
}

fn parse_verify_flags(args: &[String]) -> Result<VerifyFlags, String> {
    let mut receipt = None;
    let mut plan = None;
    let mut plan_hash = None;
    let mut secret_env = None;
    let mut policy_id = None;
    let mut max_ttl_secs = None;
    let mut flag_tools = Vec::new();
    let mut file_tools = Vec::new();
    let mut format = VerifyFormat::Text;
    let mut saw_format = false;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--plan" => {
                if plan.is_some() {
                    return Err("duplicate --plan".into());
                }
                plan = Some(args.get(i + 1).ok_or("--plan needs a path")?.clone());
                i += 2;
            }
            "--plan-hash" => {
                if plan_hash.is_some() {
                    return Err("duplicate --plan-hash".into());
                }
                plan_hash = Some(
                    args.get(i + 1)
                        .ok_or("--plan-hash needs a value")?
                        .clone(),
                );
                i += 2;
            }
            "--secret-env" => {
                if secret_env.is_some() {
                    return Err("duplicate --secret-env".into());
                }
                secret_env = Some(
                    args.get(i + 1)
                        .ok_or("--secret-env needs a variable name")?
                        .clone(),
                );
                i += 2;
            }
            "--policy-id" => {
                if policy_id.is_some() {
                    return Err("duplicate --policy-id".into());
                }
                policy_id = Some(
                    args.get(i + 1)
                        .ok_or("--policy-id needs a value")?
                        .clone(),
                );
                i += 2;
            }
            "--max-ttl-secs" => {
                if max_ttl_secs.is_some() {
                    return Err("duplicate --max-ttl-secs".into());
                }
                let raw = args
                    .get(i + 1)
                    .ok_or("--max-ttl-secs needs a positive integer")?;
                let secs: u64 = raw
                    .parse()
                    .map_err(|_| format!("bad --max-ttl-secs `{raw}`"))?;
                if secs < 1 {
                    return Err("--max-ttl-secs must be >= 1".into());
                }
                max_ttl_secs = Some(secs);
                i += 2;
            }
            "--tools-file" => {
                let path = args.get(i + 1).ok_or("--tools-file needs a path")?;
                file_tools.extend(load_tools_file(path)?);
                i += 2;
            }
            "--tool" => {
                let spec = args.get(i + 1).ok_or("--tool needs a value")?;
                flag_tools.push(parse_tool(spec)?);
                i += 2;
            }
            "--format" => {
                let value = args.get(i + 1).ok_or("--format needs a value")?;
                let parsed = match value.as_str() {
                    "text" => VerifyFormat::Text,
                    "json" => VerifyFormat::Json,
                    other => {
                        return Err(format!(
                            "unknown --format `{other}`; use text or json"
                        ));
                    }
                };
                if saw_format && parsed != format {
                    return Err("conflicting --format values".into());
                }
                format = parsed;
                saw_format = true;
                i += 2;
            }
            "--json" => {
                if saw_format && format != VerifyFormat::Json {
                    return Err("conflicting --json and --format".into());
                }
                format = VerifyFormat::Json;
                saw_format = true;
                i += 1;
            }
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("unknown flag `{other}`"));
            }
            other if receipt.is_none() => {
                receipt = Some(other.to_string());
                i += 1;
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }
    let tools = merge_tools(file_tools, flag_tools)?;
    Ok(VerifyFlags {
        receipt,
        plan,
        plan_hash,
        secret_env,
        policy_id,
        max_ttl_secs,
        tools,
        format,
    })
}
