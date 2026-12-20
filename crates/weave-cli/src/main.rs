//! `weave check|plan|gate|run|replay|trace|diff|audit|receipt|policy` for scripts
//! whose tools are echo or const. Host functions with real bodies are registered
//! from Python. This binary is a standalone Rust pre-execution governance CLI
//! (no Python or Node runtime required).

mod audit;
mod diff;
mod fsutil;
mod gate;
mod policy;
mod receipt;
mod sarif;
mod source;
mod tools;

use std::env;
use std::path::Path;
use std::process::ExitCode;

use tools::{engine_from, load_tools_file, merge_tools, parse_tool, ToolFlag};
use weave::Trace;

fn main() -> ExitCode {
    match run(env::args().skip(1)) {
        Outcome::Ok(text) => {
            emit(&text);
            ExitCode::SUCCESS
        }
        Outcome::Denied(text) => {
            emit(&text);
            ExitCode::from(2)
        }
        Outcome::Fail(text) => {
            emit(&text);
            ExitCode::from(1)
        }
        Outcome::Err(err) => {
            // Escape C0/C1/DEL/ANSI so hostile policy paths / declared ids cannot
            // inject CSI sequences into the terminal (same helper as audit/receipt).
            eprintln!("weave: {}", audit::escape_cli_error(&err));
            ExitCode::from(1)
        }
    }
}

fn emit(text: &str) {
    if text.is_empty() {
        return;
    }
    print!("{text}");
    if !text.ends_with('\n') {
        println!();
    }
}

enum Outcome {
    Ok(String),
    Denied(String),
    /// Structured failure on stdout (check diagnostics with `--format json|sarif`).
    Fail(String),
    Err(String),
}

impl From<Result<String, String>> for Outcome {
    fn from(result: Result<String, String>) -> Self {
        match result {
            Ok(text) => Outcome::Ok(text),
            Err(err) => Outcome::Err(err),
        }
    }
}

fn run(args: impl Iterator<Item = String>) -> Outcome {
    let args: Vec<String> = args.collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        return Outcome::Ok(HELP.to_string());
    }
    if args[0] == "-V" || args[0] == "--version" {
        return Outcome::Ok(format!("weave {}\n", env!("CARGO_PKG_VERSION")));
    }
    let cmd = args[0].as_str();
    let rest = &args[1..];
    match cmd {
        "check" => cmd_check(rest),
        "run" => cmd_run(rest).into(),
        "replay" => cmd_replay(rest).into(),
        "trace" => cmd_trace(rest).into(),
        "plan" => cmd_plan(rest).into(),
        "gate" => cmd_gate(rest),
        "diff" => cmd_diff(rest),
        "audit" => cmd_audit(rest),
        "receipt" => cmd_receipt(rest),
        "policy" => cmd_policy(rest),
        other => Outcome::Err(format!("unknown command `{other}`\n{HELP}")),
    }
}

const HELP: &str = "\
weave check FILE [--tools-file PATH] [--tool name=...,effect=read,arity=1]
             [--format text|json|sarif] [--json] [--sarif-out PATH]
weave plan FILE [--tools-file PATH] [--tool ...] [--json]
weave gate FILE --policy POLICY.json [--tools-file PATH] [--tool ...]
            [--format text|json|sarif] [--json] [--sarif-out PATH]
            [--approval-receipt PATH] [--approval-secret-env VAR]
            [--receipt-max-ttl-secs SECS]
weave run FILE [--tools-file PATH] [--tool name=...,effect=read,behavior=echo] [--trace-out PATH]
weave replay FILE --trace PATH [--tools-file PATH] [--tool ...]
weave trace PATH
weave diff TRACE_A TRACE_B [--json]
weave audit LOG_PATH [--format text|json] [--filter-decision allowed|denied|error]
            [--fail-on-denied] [--verify-chain]
            [--expected-head sha256:HEX] [--anchor SEQ:sha256:HEX]
            [--head-anchor PATH] [--checkpoint PATH]
weave receipt sign <plan.wv | -> | --plan-hash sha256:HEX
            --approved-by APPROVER --secret-env VAR
            [--ttl-secs N | --expires-at RFC3339]
            [--policy-id ID] [--allow-write TOOL]... [--tools-file PATH] [--tool ...]
            [--out PATH]
weave receipt verify <receipt.json>
            (--plan <plan.wv | -> | --plan-hash sha256:HEX)
            --secret-env VAR [--policy-id ID] [--max-ttl-secs N]
            [--tools-file PATH] [--tool ...] [--format text|json]
weave policy check <policy.json | --policy PATH>
            [--format text|json] [--expected-digest sha256:HEX]
weave policy digest <policy.json | --policy PATH>

FILE may be `-` to read the Weave script from stdin (max 4 MiB).
Script / policy / tools-file / plan / receipt / trace paths use O_NONBLOCK +
fd fstat regular-file checks (max 1 MiB for JSON configs; 4 MiB for scripts
and traces) so FIFOs, devices, and directories fail closed without hanging.
--tools-file is a JSON array or { \"tools\": [...] } with name, effect, and
optional arity, reads, writes, behavior, result.
--tool fields: name, effect (pure|read|reversible|irreversible), arity,
behavior (echo|const), result (a string, required for const),
reads and writes (footprint templates separated by `;`, e.g. writes=ticket:{0}).
echo returns its single positional argument.
--format selects stdout encoding for check/gate/policy (default text). --json is
shorthand for --format json. --sarif-out writes SARIF 2.1.0 to a file while
leaving stdout in the selected format.
--approval-receipt PATH supplies an HMAC ApprovalReceipt JSON file for
`require_approval_for_effects` (max 1 MiB). Requires --approval-secret-env VAR
naming a non-empty environment variable. Receipt signatures are never echoed
in text, JSON, or SARIF output. --receipt-max-ttl-secs SECS (positive u64)
rejects receipts that omit expires_at or expire farther than now+SECS; requires
--approval-receipt.
weave audit validates a weave-mcp JSONL --audit-log (regular files only; max
1 MiB per line). Malformed lines fail closed with the 1-based line number and
never echo raw contents. --fail-on-denied exits 2 when the matching set has
any denied event. --verify-chain checks the full SHA-256 hash chain from
`weave-mcp --audit-chain` across every line (independent of --filter-decision),
rejecting blank lines. --expected-head / --anchor / --head-anchor /
--checkpoint require --verify-chain and pin the final chain head and/or
mid-chain checkpoints (seq, entry_hash) from CLI values or weave-mcp anchor
files.
weave receipt sign|verify mints and verifies canonical HMAC-SHA256
ApprovalReceipt files (same payload as weave-mcp / Python / TypeScript). The
HMAC secret is read only from --secret-env (never as a CLI flag). Secrets and
signatures are never echoed on error or verify-failure paths. verify exits 2
when the receipt parses but checks fail; exit 1 for usage/IO/malformed JSON.
weave policy check|digest validates policy.json (deny_unknown_fields) and
prints policy_digest (sha256 of the exact UTF-8 file bytes) for CI drift
pinning via --expected-digest. Declared policy_id inside the JSON (if any) is
reported separately and is what weave receipt sign --policy-id binds — not the
file digest. Errors never echo file contents, field names, or values; text
stderr escapes control/ANSI bytes.

Exit codes: 0 success / identical / policy allowed / audit clean / receipt
valid / policy check valid; 2 policy denied, traces diverged, audit
--fail-on-denied, or receipt verify failed; 1 usage, IO, parse, or check error.
";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputFormat {
    Text,
    Json,
    Sarif,
}

struct Flags {
    file: String,
    trace: Option<String>,
    trace_out: Option<String>,
    tools: Vec<ToolFlag>,
    format: OutputFormat,
    policy: Option<String>,
    sarif_out: Option<String>,
    approval_receipt: Option<String>,
    approval_secret_env: Option<String>,
    receipt_max_ttl_secs: Option<u64>,
}

fn parse_flags(args: &[String], need_trace: bool) -> Result<Flags, String> {
    let mut file = None;
    let mut trace = None;
    let mut trace_out = None;
    let mut flag_tools = Vec::new();
    let mut file_tools = Vec::new();
    let mut format: Option<OutputFormat> = None;
    let mut saw_json = false;
    let mut policy = None;
    let mut sarif_out = None;
    let mut approval_receipt = None;
    let mut approval_secret_env = None;
    let mut receipt_max_ttl_secs = None;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--tool" => {
                let spec = args.get(i + 1).ok_or("--tool needs a value")?;
                flag_tools.push(parse_tool(spec)?);
                i += 2;
            }
            "--tools-file" => {
                let path = args.get(i + 1).ok_or("--tools-file needs a path")?;
                file_tools.extend(load_tools_file(path)?);
                i += 2;
            }
            "--trace" => {
                trace = Some(args.get(i + 1).ok_or("--trace needs a path")?.clone());
                i += 2;
            }
            "--policy" => {
                policy = Some(args.get(i + 1).ok_or("--policy needs a path")?.clone());
                i += 2;
            }
            "--approval-receipt" => {
                approval_receipt = Some(
                    args.get(i + 1)
                        .ok_or("--approval-receipt needs a path")?
                        .clone(),
                );
                i += 2;
            }
            "--approval-secret-env" => {
                approval_secret_env = Some(
                    args.get(i + 1)
                        .ok_or("--approval-secret-env needs a variable name")?
                        .clone(),
                );
                i += 2;
            }
            "--receipt-max-ttl-secs" => {
                let raw = args
                    .get(i + 1)
                    .ok_or("--receipt-max-ttl-secs needs a positive integer")?;
                let secs: u64 = raw
                    .parse()
                    .map_err(|_| format!("bad --receipt-max-ttl-secs `{raw}`"))?;
                if secs < 1 {
                    return Err("--receipt-max-ttl-secs must be >= 1".into());
                }
                receipt_max_ttl_secs = Some(secs);
                i += 2;
            }
            "--json" => {
                saw_json = true;
                i += 1;
            }
            "--format" => {
                let value = args.get(i + 1).ok_or("--format needs a value")?;
                let parsed = parse_output_format(value)?;
                if let Some(existing) = format {
                    if existing != parsed {
                        return Err(format!(
                            "conflicting --format values (`{}` vs `{value}`)",
                            format_name(existing)
                        ));
                    }
                }
                format = Some(parsed);
                i += 2;
            }
            "--sarif-out" => {
                sarif_out = Some(args.get(i + 1).ok_or("--sarif-out needs a path")?.clone());
                i += 2;
            }
            "--trace-out" => {
                trace_out = Some(args.get(i + 1).ok_or("--trace-out needs a path")?.clone());
                i += 2;
            }
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("unknown flag `{other}`"));
            }
            other if file.is_none() => {
                file = Some(other.to_string());
                i += 1;
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }
    let mut resolved = format.unwrap_or(OutputFormat::Text);
    if saw_json {
        if format.is_some() && resolved != OutputFormat::Json {
            return Err(format!(
                "conflicting --json and --format {}",
                format_name(resolved)
            ));
        }
        resolved = OutputFormat::Json;
    }
    let file = file.ok_or("expected a script path")?;
    if need_trace && trace.is_none() {
        return Err("--trace is required".into());
    }
    let tools = merge_tools(file_tools, flag_tools)?;
    Ok(Flags {
        file,
        trace,
        trace_out,
        tools,
        format: resolved,
        policy,
        sarif_out,
        approval_receipt,
        approval_secret_env,
        receipt_max_ttl_secs,
    })
}

fn parse_output_format(value: &str) -> Result<OutputFormat, String> {
    match value {
        "text" => Ok(OutputFormat::Text),
        "json" => Ok(OutputFormat::Json),
        "sarif" => Ok(OutputFormat::Sarif),
        other => Err(format!(
            "unknown --format `{other}`; use text, json, or sarif"
        )),
    }
}

fn format_name(format: OutputFormat) -> &'static str {
    match format {
        OutputFormat::Text => "text",
        OutputFormat::Json => "json",
        OutputFormat::Sarif => "sarif",
    }
}

fn maybe_write_sarif(path: Option<&str>, results: &[sarif::SarifResult]) -> Result<(), String> {
    if let Some(path) = path {
        sarif::write_sarif_file(path, results)?;
    }
    Ok(())
}

fn cmd_check(args: &[String]) -> Outcome {
    let flags = match parse_flags(args, false) {
        Ok(flags) => flags,
        Err(err) => return Outcome::Err(err),
    };
    let source = match source::read_script(&flags.file) {
        Ok(source) => source,
        Err(err) => return Outcome::Err(err),
    };
    let diags = engine_from(&flags.tools).check(&source);
    let uri = sarif::artifact_uri(&flags.file);
    let sarif_results = sarif::from_diagnostics(&uri, &diags);

    if let Err(err) = maybe_write_sarif(flags.sarif_out.as_deref(), &sarif_results) {
        return Outcome::Err(err);
    }

    if diags.is_empty() {
        match flags.format {
            OutputFormat::Text => Outcome::Ok("ok\n".into()),
            OutputFormat::Json => Outcome::Ok(
                serde_json::to_string_pretty(&serde_json::json!({
                    "ok": true,
                    "diagnostics": []
                }))
                .unwrap_or_else(|_| "{\"ok\":true,\"diagnostics\":[]}".into()),
            ),
            OutputFormat::Sarif => match sarif::render(&sarif_results) {
                Ok(text) => Outcome::Ok(text),
                Err(err) => Outcome::Err(err),
            },
        }
    } else {
        match flags.format {
            OutputFormat::Text => Outcome::Err(
                diags
                    .iter()
                    .map(|d| d.to_string())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            OutputFormat::Json => {
                let diagnostics: Vec<_> = diags
                    .iter()
                    .map(|d| {
                        serde_json::json!({
                            "line": d.line,
                            "col": d.col,
                            "message": d.to_string(),
                        })
                    })
                    .collect();
                match serde_json::to_string_pretty(&serde_json::json!({
                    "ok": false,
                    "diagnostics": diagnostics,
                })) {
                    Ok(text) => Outcome::Fail(text),
                    Err(err) => Outcome::Err(err.to_string()),
                }
            }
            OutputFormat::Sarif => match sarif::render(&sarif_results) {
                Ok(text) => Outcome::Fail(text),
                Err(err) => Outcome::Err(err),
            },
        }
    }
}

fn cmd_run(args: &[String]) -> Result<String, String> {
    let flags = parse_flags(args, false)?;
    let source = source::read_script(&flags.file)?;
    let result = engine_from(&flags.tools)
        .run(&source)
        .map_err(|err| err.to_string())?;
    if let Some(path) = &flags.trace_out {
        let json = result.trace.to_json().map_err(|err| err.to_string())?;
        // Traces can include tool args/outputs — owner-only + fail-closed I/O.
        match fsutil::write_regular_file_0600(Path::new(path), json.as_bytes()) {
            Ok(()) => {}
            Err(fsutil::RegularFileError::Directory) => {
                return Err("--trace-out path is a directory".into());
            }
            Err(fsutil::RegularFileError::NotRegular) => {
                return Err("--trace-out path is not a regular file".into());
            }
            Err(fsutil::RegularFileError::Unreadable) => {
                return Err(format!("--trace-out path is unwritable: {path}"));
            }
        }
    }
    Ok(result.stdout())
}

fn cmd_replay(args: &[String]) -> Result<String, String> {
    let flags = parse_flags(args, true)?;
    let source = source::read_script(&flags.file)?;
    let trace_path = flags.trace.as_deref().unwrap();
    let trace = diff::load_trace(trace_path)?;
    let result = engine_from(&flags.tools)
        .replay(&source, &trace)
        .map_err(|err| err.to_string())?;
    Ok(result.stdout())
}

fn cmd_plan(args: &[String]) -> Result<String, String> {
    let flags = parse_flags(args, false)?;
    let source = source::read_script(&flags.file)?;
    let plan = engine_from(&flags.tools)
        .plan(&source)
        .map_err(|err| err.to_string())?;
    if flags.format == OutputFormat::Json {
        // Exact plan.v1 object (Engine::plan / weave_plan serde form).
        Ok(plan.to_json())
    } else {
        Ok(plan.render())
    }
}

fn cmd_gate(args: &[String]) -> Outcome {
    let flags = match parse_flags(args, false) {
        Ok(flags) => flags,
        Err(err) => return Outcome::Err(err),
    };
    let policy_path = match flags.policy.as_deref() {
        Some(path) => path,
        None => return Outcome::Err("--policy is required".into()),
    };
    let loaded = match policy::load_and_validate_policy(Path::new(policy_path)) {
        Ok(loaded) => loaded,
        Err(err) => return Outcome::Err(err),
    };
    let approval = match load_gate_approval(&flags) {
        Ok(approval) => approval,
        Err(err) => return Outcome::Err(err),
    };
    let source = match source::read_script(&flags.file) {
        Ok(source) => source,
        Err(err) => return Outcome::Err(err),
    };
    let engine = engine_from(&flags.tools);
    let diags = engine.check(&source);
    if !diags.is_empty() {
        return Outcome::Err(
            diags
                .iter()
                .map(|d| d.to_string())
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    let plan = match engine.plan(&source) {
        Ok(plan) => plan,
        Err(err) => return Outcome::Err(err.to_string()),
    };
    if flags.receipt_max_ttl_secs.is_some() && flags.approval_receipt.is_none() {
        return Outcome::Err(
            "--receipt-max-ttl-secs requires --approval-receipt".into(),
        );
    }
    let approval_input = gate::ApprovalInput {
        secret: approval.secret.as_deref(),
        receipt: approval.receipt.as_ref(),
        max_ttl_secs: flags.receipt_max_ttl_secs,
    };
    let result = match gate::evaluate_with_approval(&plan, &loaded.policy, &approval_input) {
        Ok(result) => result,
        Err(err) => return Outcome::Err(err),
    };

    let uri = sarif::artifact_uri(&flags.file);
    let sarif_results = gate::to_sarif_results(&uri, &result);
    if let Err(err) = maybe_write_sarif(flags.sarif_out.as_deref(), &sarif_results) {
        return Outcome::Err(err);
    }

    let text = match flags.format {
        OutputFormat::Text => gate::render_human(&result),
        OutputFormat::Json => match gate::render_json(&result) {
            Ok(text) => text,
            Err(err) => return Outcome::Err(err),
        },
        OutputFormat::Sarif => match sarif::render(&sarif_results) {
            Ok(text) => text,
            Err(err) => return Outcome::Err(err),
        },
    };
    // Never echo receipt signatures or secrets in any output format.
    if let Some(sig) = approval
        .receipt
        .as_ref()
        .and_then(|r| r.signature.as_deref())
    {
        if text.contains(sig) {
            return Outcome::Err("internal error: approval signature leaked into gate output".into());
        }
    }
    if result.allowed {
        Outcome::Ok(text)
    } else {
        Outcome::Denied(text)
    }
}

struct LoadedApproval {
    secret: Option<Vec<u8>>,
    receipt: Option<gate::ApprovalReceipt>,
}

/// Load optional `--approval-receipt` + `--approval-secret-env`.
/// Fail closed without echoing receipt contents or the secret value.
fn load_gate_approval(flags: &Flags) -> Result<LoadedApproval, String> {
    match (
        flags.approval_receipt.as_deref(),
        flags.approval_secret_env.as_deref(),
    ) {
        (None, None) => Ok(LoadedApproval {
            secret: None,
            receipt: None,
        }),
        (None, Some(_)) => Err(
            "--approval-secret-env requires --approval-receipt (pass both or neither)".into(),
        ),
        (Some(_), None) => Err(
            "--approval-receipt requires --approval-secret-env naming a non-empty secret".into(),
        ),
        (Some(path), Some(var)) => {
            let secret = load_approval_secret(var)?;
            let receipt = load_approval_receipt(path)?;
            Ok(LoadedApproval {
                secret: Some(secret),
                receipt: Some(receipt),
            })
        }
    }
}

fn load_approval_secret(var: &str) -> Result<Vec<u8>, String> {
    if var.is_empty() {
        return Err("--approval-secret-env needs a variable name".into());
    }
    match env::var(var) {
        Ok(value) if !value.is_empty() => Ok(value.into_bytes()),
        Ok(_) => Err(format!(
            "environment variable `{var}` for --approval-secret-env is empty"
        )),
        Err(_) => Err(format!(
            "environment variable `{var}` for --approval-secret-env is unset"
        )),
    }
}

fn load_approval_receipt(path: &str) -> Result<gate::ApprovalReceipt, String> {
    // Open with O_NONBLOCK on Unix and fstat the fd so a FIFO/symlink TOCTOU
    // swap cannot hang open(2). See `fsutil::read_regular_file_bounded`.
    let bytes = fsutil::read_regular_file_bounded(
        Path::new(path),
        fsutil::MAX_CONFIG_BYTES,
    )
    .map_err(|err| match err {
        fsutil::BoundedReadError::Directory => {
            "approval receipt path is a directory".to_string()
        }
        fsutil::BoundedReadError::NotRegular => {
            "approval receipt path is not a regular file".to_string()
        }
        fsutil::BoundedReadError::Unreadable => {
            "approval receipt file is unreadable".to_string()
        }
        fsutil::BoundedReadError::TooLarge => {
            "approval receipt file exceeds 1 MiB limit".to_string()
        }
    })?;
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| "approval receipt is not valid JSON".to_string())?;
    // from_value messages are structural only (never echo signature / fields).
    gate::ApprovalReceipt::from_value(&value).map_err(|err| err.to_string())
}

fn cmd_diff(args: &[String]) -> Outcome {
    let mut paths = Vec::new();
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => {
                json = true;
                i += 1;
            }
            other if other.starts_with('-') && other != "-" => {
                return Outcome::Err(format!("unknown flag `{other}`"));
            }
            other => {
                paths.push(other.to_string());
                i += 1;
            }
        }
    }
    if paths.len() != 2 {
        return Outcome::Err("diff needs TRACE_A and TRACE_B".into());
    }
    let a = match diff::load_trace(&paths[0]) {
        Ok(trace) => trace,
        Err(err) => return Outcome::Err(err),
    };
    let b = match diff::load_trace(&paths[1]) {
        Ok(trace) => trace,
        Err(err) => return Outcome::Err(err),
    };
    let compared = diff::compare(&a, &b);
    let text = if json {
        match diff::render_json(&compared) {
            Ok(text) => text,
            Err(err) => return Outcome::Err(err),
        }
    } else {
        diff::render_human(&compared)
    };
    if compared.identical {
        Outcome::Ok(text)
    } else {
        Outcome::Denied(text)
    }
}

fn cmd_receipt(args: &[String]) -> Outcome {
    match receipt::run(args) {
        receipt::ReceiptOutcome::Ok(text) => Outcome::Ok(text),
        receipt::ReceiptOutcome::Denied(text) => Outcome::Denied(text),
        receipt::ReceiptOutcome::Err(err) => Outcome::Err(err),
    }
}

fn cmd_policy(args: &[String]) -> Outcome {
    match policy::run(args) {
        policy::PolicyOutcome::Ok(text) => Outcome::Ok(text),
        policy::PolicyOutcome::Fail(text) => Outcome::Fail(text),
        policy::PolicyOutcome::Err(err) => Outcome::Err(err),
    }
}

fn cmd_audit(args: &[String]) -> Outcome {
    let mut path: Option<String> = None;
    let mut format = audit::AuditFormat::Text;
    let mut saw_format = false;
    let mut filter: Option<audit::DecisionFilter> = None;
    let mut fail_on_denied = false;
    let mut verify_chain = false;
    let mut expected_head: Option<String> = None;
    let mut anchor: Option<(u64, String)> = None;
    let mut head_anchor: Option<(u64, String)> = None;
    let mut checkpoints: Vec<(u64, String)> = Vec::new();
    let mut saw_checkpoint = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--format" => {
                let value = match args.get(i + 1) {
                    Some(v) => v,
                    None => return Outcome::Err("--format needs a value".into()),
                };
                let parsed = match audit::parse_audit_format(value) {
                    Ok(f) => f,
                    Err(err) => return Outcome::Err(err),
                };
                if saw_format && parsed != format {
                    return Outcome::Err("conflicting --format values".into());
                }
                format = parsed;
                saw_format = true;
                i += 2;
            }
            "--filter-decision" => {
                let value = match args.get(i + 1) {
                    Some(v) => v,
                    None => return Outcome::Err("--filter-decision needs a value".into()),
                };
                let parsed = match audit::DecisionFilter::parse(value) {
                    Ok(f) => f,
                    Err(err) => return Outcome::Err(err),
                };
                if filter.is_some() && filter != Some(parsed) {
                    return Outcome::Err("conflicting --filter-decision values".into());
                }
                filter = Some(parsed);
                i += 2;
            }
            "--fail-on-denied" => {
                fail_on_denied = true;
                i += 1;
            }
            "--verify-chain" => {
                verify_chain = true;
                i += 1;
            }
            "--expected-head" => {
                let value = match args.get(i + 1) {
                    Some(v) => v,
                    None => return Outcome::Err("--expected-head needs a value".into()),
                };
                let parsed = match audit::parse_expected_head(value) {
                    Ok(v) => v,
                    Err(err) => return Outcome::Err(err),
                };
                if expected_head.is_some() && expected_head.as_ref() != Some(&parsed) {
                    return Outcome::Err("conflicting --expected-head values".into());
                }
                expected_head = Some(parsed);
                i += 2;
            }
            "--anchor" => {
                let value = match args.get(i + 1) {
                    Some(v) => v,
                    None => return Outcome::Err("--anchor needs a value".into()),
                };
                let parsed = match audit::parse_anchor(value) {
                    Ok(v) => v,
                    Err(err) => return Outcome::Err(err),
                };
                if anchor.is_some() && anchor.as_ref() != Some(&parsed) {
                    return Outcome::Err("conflicting --anchor values".into());
                }
                anchor = Some(parsed);
                i += 2;
            }
            "--head-anchor" => {
                let value = match args.get(i + 1) {
                    Some(v) => v,
                    None => return Outcome::Err("--head-anchor needs a PATH".into()),
                };
                let parsed = match audit::load_head_anchor_file(Path::new(value)) {
                    Ok(v) => (v.seq, v.hash),
                    Err(err) => return Outcome::Err(err),
                };
                if head_anchor.is_some() && head_anchor.as_ref() != Some(&parsed) {
                    return Outcome::Err("conflicting --head-anchor values".into());
                }
                head_anchor = Some(parsed);
                i += 2;
            }
            "--checkpoint" => {
                let value = match args.get(i + 1) {
                    Some(v) => v,
                    None => return Outcome::Err("--checkpoint needs a PATH".into()),
                };
                let parsed = match audit::load_checkpoint_anchor_file(Path::new(value)) {
                    Ok(v) => v
                        .into_iter()
                        .map(|a| (a.seq, a.hash))
                        .collect::<Vec<_>>(),
                    Err(err) => return Outcome::Err(err),
                };
                if saw_checkpoint && checkpoints != parsed {
                    return Outcome::Err("conflicting --checkpoint values".into());
                }
                checkpoints = parsed;
                saw_checkpoint = true;
                i += 2;
            }
            "--json" => {
                // Shorthand for --format json (same convention as check/gate).
                if saw_format && format != audit::AuditFormat::Json {
                    return Outcome::Err("conflicting --json and --format".into());
                }
                format = audit::AuditFormat::Json;
                saw_format = true;
                i += 1;
            }
            other if other.starts_with('-') && other != "-" => {
                return Outcome::Err(format!("unknown flag `{other}`"));
            }
            other if path.is_none() => {
                path = Some(other.to_string());
                i += 1;
            }
            other => return Outcome::Err(format!("unexpected argument `{other}`")),
        }
    }
    let Some(path) = path else {
        return Outcome::Err("audit needs a LOG_PATH".into());
    };

    if (expected_head.is_some()
        || anchor.is_some()
        || head_anchor.is_some()
        || saw_checkpoint)
        && !verify_chain
    {
        return Outcome::Err(
            "--expected-head / --anchor / --head-anchor / --checkpoint require --verify-chain"
                .into(),
        );
    }
    if let (Some(expected), Some((_, head_hash))) = (&expected_head, &head_anchor) {
        if expected != head_hash {
            return Outcome::Err("conflicting --expected-head and --head-anchor hash".into());
        }
    }

    let anchors = audit::ChainAnchorOpts {
        expected_head,
        head_anchor,
        anchor,
        checkpoints,
    };
    let summary = if verify_chain {
        audit::summarize_audit_log_with_chain(Path::new(&path), filter, true, anchors)
    } else {
        audit::summarize_audit_log(Path::new(&path), filter)
    };
    let summary = match summary {
        Ok(s) => s,
        Err(err) => return Outcome::Err(err),
    };
    let text = match format {
        audit::AuditFormat::Text => audit::render_text(&summary),
        audit::AuditFormat::Json => match audit::render_json(&summary) {
            Ok(t) => t,
            Err(err) => return Outcome::Err(err),
        },
    };
    if fail_on_denied && summary.has_denied {
        Outcome::Denied(text)
    } else {
        Outcome::Ok(text)
    }
}

fn cmd_trace(args: &[String]) -> Result<String, String> {
    let path = args.first().ok_or("trace needs a path")?;
    if args.len() != 1 {
        return Err("trace takes one path".into());
    }
    let trace = diff::load_trace(path)?;
    Ok(render_trace(&trace))
}

fn render_trace(trace: &Trace) -> String {
    let mut out = String::from("seq\tline\ttool\teffect\targs\tresult\terror\n");
    for event in &trace.events {
        let args = serde_json::to_string(&event.args).unwrap_or_else(|_| "[]".into());
        let result = event
            .error
            .as_ref()
            .map(|_| String::new())
            .unwrap_or_else(|| serde_json::to_string(&event.result).unwrap_or_default());
        let error = event.error.clone().unwrap_or_default();
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            event.seq, event.line, event.tool, event.effect, args, result, error
        ));
    }
    out
}
