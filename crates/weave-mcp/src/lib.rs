//! A small Model Context Protocol server for Weave.
//!
//! Tools:
//! - `weave_check` statically checks a script
//! - `weave_plan` shows a script's static plan without running it
//! - `weave_gate` evaluates a script against server and/or inline policy
//! - `weave_run` runs it against scripted echo/const tools (honors `--policy`)
//! - `weave_replay` re-executes a script from a JSON trace

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use std::sync::Arc;

use serde_json::{json, Value as Json};
use weave::{
    evaluate_direct_call_with_approval, evaluate_policies_with_approval, parse_policy,
    parse_policy_value, policy_result_json, ApprovalInput, ApprovalReceipt, Effect, Engine,
    GateResult, Policy, ToolSpec, Value, Violation, RULE_GATE_REQUIRE_APPROVAL,
};

pub mod audit;
pub mod connlimit;
pub mod framing;
pub mod fsutil;
pub mod http;
pub mod ledger;
pub mod metrics;
pub mod policy_holder;
pub mod probe;
pub mod ratelimit;
pub mod schema;
pub mod upstream;
pub use audit::{AuditDecision, AuditEvent, AuditLog, RequestMeta, Transport};
pub use ledger::ReceiptLedger;
pub use metrics::{ApprovalOutcome, Metrics, PolicyDecisionMetric, PolicyReloadMetric};
pub use policy_holder::{apply_policy_reload, digest_prefix, PolicyHolder, PolicyReloadOk};
pub use probe::{
    parse_probe_url, run_probe, validate_probe_bearer_token, ProbeTarget, PROBE_TIMEOUT,
};
pub use connlimit::{ConnPermit, PerIpConnLimiter};
pub use ratelimit::{
    rate_limit_key, RateLimitDecision, RateLimiter, MAX_RATE_LIMIT_BUCKETS,
};
pub use schema::{plan_json_from_tool_text, plan_output_schema, validate_plan_json, PLAN_SCHEMA_URI};
pub use upstream::{Upstream, UpstreamConfig};

/// Tools the server exposes directly, in addition to `weave_check`, `weave_plan`,
/// `weave_run`, and `weave_replay`. Loaded from a JSON config.
#[derive(Clone, Debug)]
pub struct ScriptedTool {
    pub name: String,
    pub description: String,
    pub effect: Effect,
    pub arity: Option<usize>,
    pub behavior: String,
    pub result: Option<Value>,
    pub delay_ms: u64,
    pub reads: Option<weave::Footprint>,
    pub writes: Option<weave::Footprint>,
    /// Optional JSON Schema for the arguments, checked before a script runs.
    pub params: Option<weave::Params>,
}

#[derive(Clone, Debug, Default)]
pub struct ServerConfig {
    pub tools: Vec<ScriptedTool>,
    /// Other MCP servers whose tools Weave scripts can call.
    pub upstreams: Vec<Arc<Upstream>>,
    /// Optional fail-closed server policy from `--policy`. Enforced on
    /// `weave_run` before any tool call, and used as the default for `weave_gate`.
    /// Backed by [`PolicyHolder`] so `SIGHUP` can atomically swap the live policy.
    pub policy: Option<Arc<PolicyHolder>>,
    /// HMAC secret bytes from `--approval-secret-env` (never logged).
    pub approval_secret: Option<Arc<Vec<u8>>>,
    /// Optional append-only JSONL audit log from `--audit-log`.
    pub audit_log: Option<Arc<AuditLog>>,
    /// When true, audit write/flush failures abort the request (no upstream).
    pub audit_fail_closed: bool,
    /// Optional max receipt TTL (`--receipt-max-ttl-secs`).
    pub receipt_max_ttl_secs: Option<u64>,
    /// Optional single-use receipt ledger (`--receipt-ledger`).
    pub receipt_ledger: Option<Arc<ReceiptLedger>>,
    /// Optional Prometheus counters (`--metrics` on `--http`).
    pub metrics: Option<Arc<Metrics>>,
}

impl ServerConfig {
    pub fn from_json(text: &str) -> Result<Self, String> {
        let value: Json = serde_json::from_str(text).map_err(|err| err.to_string())?;
        let empty = Vec::new();
        let tools = match value.get("tools") {
            None => &empty,
            Some(v) => v.as_array().ok_or("tools must be a list")?,
        };
        let upstream_list = match value.get("upstreams") {
            None => &empty,
            Some(v) => v.as_array().ok_or("upstreams must be a list")?,
        };
        if value.get("tools").is_none() && value.get("upstreams").is_none() {
            return Err("config needs a tools list or an upstreams list".into());
        }
        let mut parsed = Vec::with_capacity(tools.len());
        for tool in tools {
            parsed.push(parse_scripted(tool)?);
        }
        let mut upstreams = Vec::new();
        for item in upstream_list {
            upstreams.push(Upstream::connect(UpstreamConfig::parse(item)?)?);
        }
        let config = Self {
            tools: parsed,
            upstreams,
            policy: None,
            approval_secret: None,
            audit_log: None,
            audit_fail_closed: false,
            receipt_max_ttl_secs: None,
            receipt_ledger: None,
            metrics: None,
        };
        config.validate_names()?;
        Ok(config)
    }

    /// Attach a server-side policy (typically loaded via [`load_server_policy`]).
    /// Wraps a static [`PolicyHolder`] (no `SIGHUP` reload path).
    pub fn with_policy(mut self, policy: Policy) -> Self {
        self.policy = Some(PolicyHolder::from_static(policy));
        self
    }

    /// Attach a path-bound [`PolicyHolder`] (production `--policy` + `SIGHUP`).
    pub fn with_policy_holder(mut self, holder: Arc<PolicyHolder>) -> Self {
        self.policy = Some(holder);
        self
    }

    /// Snapshot of the live server policy, if configured.
    pub fn server_policy(&self) -> Option<Policy> {
        self.policy.as_ref().map(|h| h.snapshot())
    }

    /// Attach the HMAC secret used to verify `approval_receipt` arguments.
    pub fn with_approval_secret(mut self, secret: impl Into<Vec<u8>>) -> Self {
        self.approval_secret = Some(Arc::new(secret.into()));
        self
    }

    /// Attach an append-only audit log writer.
    pub fn with_audit_log(mut self, log: Arc<AuditLog>) -> Self {
        self.audit_log = Some(log);
        self
    }

    /// Require durable audit writes (fail closed on write/flush errors).
    pub fn with_audit_fail_closed(mut self, fail_closed: bool) -> Self {
        self.audit_fail_closed = fail_closed;
        self
    }

    /// Cap receipt `expires_at` relative to now (`--receipt-max-ttl-secs`).
    pub fn with_receipt_max_ttl_secs(mut self, secs: u64) -> Self {
        self.receipt_max_ttl_secs = Some(secs);
        self
    }

    /// Attach a single-use receipt ledger (`--receipt-ledger`).
    pub fn with_receipt_ledger(mut self, ledger: Arc<ReceiptLedger>) -> Self {
        self.receipt_ledger = Some(ledger);
        self
    }

    /// Attach Prometheus metrics (enabled via `--metrics` with `--http`).
    pub fn with_metrics(mut self, metrics: Arc<Metrics>) -> Self {
        self.metrics = Some(metrics);
        self
    }

    fn validate_names(&self) -> Result<(), String> {
        let mut owners = BTreeMap::new();
        let mut insert = |name: &str, owner: &str| -> Result<(), String> {
            if reserved_tool_name(name) {
                return Err(format!("tool `{name}` from `{owner}` collides with a reserved runtime name"));
            }
            if let Some(old) = owners.insert(name.to_string(), owner.to_string()) {
                return Err(format!("duplicate tool `{name}` from `{old}` and `{owner}`; use unique prefixes"));
            }
            Ok(())
        };
        for tool in &self.tools { insert(&tool.name, "scripted tools")?; }
        for upstream in &self.upstreams {
            for tool in &upstream.tools { insert(&tool.name, &upstream.config.name)?; }
        }
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        // Fail closed on FIFOs / devices / oversized configs (same O_NONBLOCK
        // + fstat pattern as --policy). Error text stays generic — never echo
        // path bytes that may contain canaries or control characters.
        let bytes = fsutil::read_regular_file_bounded(path, fsutil::MAX_CONFIG_BYTES).map_err(
            |err| match err {
                fsutil::BoundedReadError::Directory => "config path is a directory".to_string(),
                fsutil::BoundedReadError::NotRegular => {
                    "config path is not a regular file".to_string()
                }
                fsutil::BoundedReadError::Unreadable => "config file is unreadable".to_string(),
                fsutil::BoundedReadError::TooLarge => {
                    "config file exceeds 1 MiB limit".to_string()
                }
            },
        )?;
        if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
            return Err("config file must not begin with a UTF-8 BOM".into());
        }
        let text = String::from_utf8(bytes)
            .map_err(|_| "config file is not valid UTF-8".to_string())?;
        Self::from_json(&text)
    }
}

/// Hard cap for `--policy` JSON (1 MiB), matching weave-cli.
pub const MAX_POLICY_BYTES: u64 = fsutil::MAX_CONFIG_BYTES;

/// Load and strictly validate a server `--policy` file.
///
/// - Regular files only (`O_NONBLOCK` + fd `fstat`); FIFOs / devices / dirs fail
///   closed without hanging.
/// - 1 MiB size cap; UTF-8 BOM and invalid UTF-8 rejected.
/// - Unknown JSON fields, empty/whitespace tool names, and duplicate
///   allow/deny/require_approval/effect entries rejected.
/// - Error messages are strictly zero-echo (never interpolate field names,
///   values, file contents, or path bytes).
pub fn load_server_policy(path: &Path) -> Result<Policy, String> {
    Ok(load_server_policy_with_digest(path)?.0)
}

/// Like [`load_server_policy`], also returning the content `policy_digest`
/// (`sha256:` + SHA-256 of the validated UTF-8 file bytes) matching
/// `weave policy digest`.
pub fn load_server_policy_with_digest(path: &Path) -> Result<(Policy, String), String> {
    let bytes = fsutil::read_regular_file_bounded(path, MAX_POLICY_BYTES).map_err(|err| match err {
        fsutil::BoundedReadError::Directory => "policy path is a directory".to_string(),
        fsutil::BoundedReadError::NotRegular => "policy path is not a regular file".to_string(),
        fsutil::BoundedReadError::Unreadable => "policy file is unreadable".to_string(),
        fsutil::BoundedReadError::TooLarge => "policy file exceeds 1 MiB limit".to_string(),
    })?;
    let text = decode_policy_utf8(&bytes)?;
    let policy = parse_policy(&text).map_err(|err| sanitize_policy_parse_error(&err))?;
    validate_policy_extras(&policy)?;
    let digest = weave::sha256_hex_prefixed(text.as_bytes());
    Ok((policy, digest))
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

/// Escape control/ANSI bytes in a CLI error message printed to stderr.
///
/// Preserves `\n` so multi-line diagnostics stay readable while blocking
/// CSI / NUL / other C0-C1 injection via hostile path or policy bytes.
pub fn escape_cli_error(s: &str) -> String {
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

fn reserved_tool_name(name: &str) -> bool {
    name.starts_with("weave_") || name.starts_with("__weave_") || matches!(name, "print" | "len" | "range" | "sum" | "min" | "max" |
        "sorted" | "reversed" | "enumerate" | "zip" | "any" | "all" | "list" | "str" | "int" | "parse_json" | "round")
}

/// Per-request cancellation. Remote effects may already have happened.
#[derive(Clone, Default)]
pub struct RequestControl(std::sync::Arc<RequestControlInner>);
#[derive(Default)]
struct RequestControlInner {
    cancelled: std::sync::atomic::AtomicBool,
    source: std::sync::Mutex<Option<weave::CancelSource>>,
}
impl RequestControl {
    pub fn cancel(&self) {
        self.0.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(source) = self.0.source.lock().unwrap().as_ref() { source.cancel(); }
    }
    pub fn is_cancelled(&self) -> bool { self.0.cancelled.load(std::sync::atomic::Ordering::SeqCst) }
    fn attach(&self, source: weave::CancelSource) {
        let mut slot = self.0.source.lock().unwrap();
        if self.is_cancelled() { source.cancel(); }
        *slot = Some(source);
    }
}

pub fn handle_message(message: &Json) -> Option<Json> {
    handle_with(message, &ServerConfig::default())
}

pub fn handle_with(message: &Json, config: &ServerConfig) -> Option<Json> {
    handle_with_control(message, config, &RequestControl::default())
}

pub fn handle_with_control(message: &Json, config: &ServerConfig, control: &RequestControl) -> Option<Json> {
    handle_with_meta(message, config, control, &RequestMeta::default())
}

pub fn handle_with_meta(
    message: &Json,
    config: &ServerConfig,
    control: &RequestControl,
    meta: &RequestMeta,
) -> Option<Json> {
    let method = message.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let id = message.get("id").cloned();
    id.as_ref()?;
    let params = message.get("params").cloned().unwrap_or(json!({}));
    let result = if control.is_cancelled() {
        Err((-32800, "request cancelled; completion of already-started effects is uncertain".into()))
    } else if let Err(err) = config.validate_names() {
        Err((-32602, err))
    } else { match method {
        "initialize" => Ok(json!({
            "protocolVersion": negotiated_version(&params),
            "capabilities": {
                "tools": {"listChanged": false},
                "resources": {"listChanged": false, "subscribe": false}
            },
            "serverInfo": {"name": "weave", "version": env!("CARGO_PKG_VERSION")}
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(tools_list(config)),
        "tools/call" => tools_call(&params, config, control, meta),
        "resources/list" => Ok(json!({ "resources": [schema::plan_schema_resource()] })),
        "resources/read" => resources_read(&params),
        other => Err((
            -32601,
            format!("unknown method `{other}`"),
        )),
    }
    };
    let result = if control.is_cancelled() { Err((-32800, "request cancelled; completion of already-started effects is uncertain".into())) } else { result };
    Some(match result {
        Ok(value) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": value
        }),
        Err((code, message)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": code, "message": message}
        }),
    })
}

/// Answer with the client's protocol version when it is one we speak.
fn negotiated_version(params: &Json) -> &'static str {
    const KNOWN: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
    let asked = params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or("");
    KNOWN.iter().copied().find(|v| *v == asked).unwrap_or("2024-11-05")
}

fn tools_list(config: &ServerConfig) -> Json {
    let mut tools = vec![
        json!({
            "name": "weave_check",
            "description": "Statically check a Weave script. Returns one short error per line, or 'ok'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": {"type": "string"},
                    "debug": {"type": "boolean", "description": "Include bindings and full trace (may contain sensitive intermediate data); default false"},
                    "tools": {"type": "array", "items": tool_schema()}
                },
                "required": ["source"]
            }
        }),
        json!({
            "name": "weave_plan",
            "description": "Show a Weave script's static plan without running anything: every tool call with its effect, how many times it can run, where its arguments come from, what it may write, and which calls it waits for. Use it to review writes before weave_run. The final line of the text result is a plan.v1 JSON object; see outputSchema and the weave://schemas/plan.v1.json resource.",
            "annotations": {"readOnlyHint": true},
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": {"type": "string"},
                    "tools": {"type": "array", "items": tool_schema()}
                },
                "required": ["source"]
            },
            "outputSchema": schema::plan_output_schema()
        }),
        json!({
            "name": "weave_gate",
            "description": "Evaluate a Weave script against a fail-closed pre-execution policy without running anything. Uses the server --policy by default; an optional inline policy is also evaluated and cannot weaken or bypass the server policy. Optional approval_receipt is verified when policy.require_approval_for_effects applies. Returns allowed, plan_hash, violations, and plan (plan.v1).",
            "annotations": {"readOnlyHint": true},
            "inputSchema": {
                "type": "object",
                "properties": {
                    "script": {"type": "string", "description": "Weave script source to gate"},
                    "policy": {
                        "type": "object",
                        "description": "Optional inline policy object (deny_unknown_fields). Evaluated in addition to any server --policy."
                    },
                    "approval_receipt": {
                        "type": "object",
                        "description": "Optional HMAC-SHA256 ApprovalReceipt (deny_unknown_fields). Satisfies require_approval_for_effects only; never overrides hard denials."
                    },
                    "tools": {"type": "array", "items": tool_schema()}
                },
                "required": ["script"]
            },
            "outputSchema": {
                "type": "object",
                "required": ["allowed", "plan_hash", "violations", "plan"],
                "properties": {
                    "allowed": {"type": "boolean"},
                    "plan_hash": {"type": "string"},
                    "violations": {"type": "array", "items": {"type": "string"}},
                    "approved_by": {"type": "string"},
                    "plan": schema::plan_output_schema()
                }
            }
        }),
        json!({
            "name": "weave_run",
            "description": "Run a Weave script. A final expression on its own line is printed automatically. Assign private results to variables to keep them out of stdout. Pure and read calls run in parallel; irreversible calls wait until the script is complete. Omit tools to use the server config (scripted tools and upstream MCP tools). When the server was started with --policy, the script is statically gated first (and direct tools/call on upstream/scripted tools is gated the same way); a denial returns isError with structured violations and executes zero tool calls. Pass approval_receipt when the policy lists require_approval_for_effects.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": {"type": "string"},
                    "debug": {"type": "boolean", "description": "Include bindings and full trace (may contain sensitive intermediate data); default false"},
                    "approval_receipt": {
                        "type": "object",
                        "description": "Optional HMAC-SHA256 ApprovalReceipt (deny_unknown_fields). Satisfies require_approval_for_effects only; never overrides hard denials."
                    },
                    "tools": {"type": "array", "items": tool_schema()}
                },
                "required": ["source"]
            }
        }),
        json!({
            "name": "weave_replay",
            "description": "Replay a Weave script from a JSON trace without calling tools. Output matches the recorded run.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": {"type": "string"},
                    "debug": {"type": "boolean", "description": "Include bindings and full trace (may contain sensitive intermediate data); default false"},
                    "trace": {"type": "object"}
                },
                "required": ["source", "trace"]
            }
        }),
    ];
    for tool in &config.tools {
        tools.push(json!({
            "name": tool.name,
            "description": tool.description,
            "annotations": {"readOnlyHint": tool.effect <= Effect::Read},
            "inputSchema": {
                "type": "object",
                "properties": {
                    "args": {"type": "array", "description": "Positional arguments"},
                    "kwargs": {"type": "object", "description": "Keyword arguments"}
                }
            }
        }));
    }
    for upstream in &config.upstreams {
        for tool in &upstream.tools {
            let mut annotations = tool.annotations.clone().unwrap_or_else(|| json!({}));
            annotations["readOnlyHint"] = json!(tool.effect <= Effect::Read);
            let mut entry = json!({
                "name": tool.name,
                "description": tool.description,
                "inputSchema": tool.input_schema,
                "annotations": annotations,
            });
            if let Some(title) = &tool.title {
                entry["title"] = json!(title);
            }
            // Direct calls return the upstream envelope unchanged, so the
            // upstream's outputSchema still describes them. Script-side result
            // shaping is described separately in the weave_run listing.
            if let Some(schema) = &tool.output_schema {
                entry["outputSchema"] = schema.clone();
            }
            tools.push(entry);
        }
    }
    if let Some(run) = tools.iter_mut().find(|t| t["name"] == "weave_run") {
        let listing = script_tool_listing(config);
        if !listing.is_empty() {
            let base = run["description"].as_str().unwrap_or("").to_string();
            run["description"] = json!(format!("{base}\nTools callable from the script:\n{listing}"));
        }
    }
    json!({ "tools": tools })
}

/// One line per tool a script can call, with parameters in positional order.
pub fn script_tool_listing(config: &ServerConfig) -> String {
    let mut lines = Vec::new();
    for upstream in &config.upstreams {
        for tool in &upstream.tools {
            let summary = tool.description.lines().next().unwrap_or("");
            let params: Vec<String> = tool
                .params
                .iter()
                .map(|p| if tool.required.contains(p) { p.clone() } else { format!("{p}=None") })
                .collect();
            lines.push(format!(
                "{}({}), effect {}. {}",
                tool.name,
                params.join(", "),
                tool.effect.as_str(),
                summary
            ));
            // Spell out structured parameters (lists of objects, objects):
            // a script cannot guess their field names the way a native
            // function call reads them from the JSON schema.
            let props = tool.input_schema.get("properties").and_then(|v| v.as_object());
            for param in &tool.params {
                let Some(schema) = props.and_then(|p| p.get(param)) else { continue };
                if is_structured(schema) {
                    lines.push(format!("  {param}: {}", compact_type(schema, 0)));
                }
            }
            if let Some(shape) = tool.shape {
                lines.push(format!("  returns: {}", shape.describe()));
            } else if let Some(schema) = &tool.output_schema {
                lines.push(format!("  returns: {}", compact_type(schema, 0)));
            }
            if let Some((arguments, output)) = &tool.example {
                let output = match tool.shape {
                    Some(shape) => match crate::upstream::shape_result(Some(shape), output.clone()) {
                        Ok(value) => value.to_string(),
                        Err(_) => output.clone(),
                    },
                    None => format!("{output:?}"),
                };
                // Show the sample as a Weave call with keyword arguments.
                let call_args: Vec<String> = arguments
                    .as_object()
                    .map(|map| {
                        map.iter()
                            .map(|(k, v)| format!("{k}={}", crate::upstream::from_plain_json(v)))
                            .collect()
                    })
                    .unwrap_or_default();
                lines.push(format!("  example: {}({}) -> {}", tool.name, call_args.join(", "), output));
            }
        }
    }
    lines.join("\n")
}

fn tool_schema() -> Json {
    json!({
        "type": "object",
        "properties": {
            "name": {"type": "string"},
            "effect": {"type": "string", "enum": ["pure", "read", "reversible", "irreversible"]},
            "arity": {"type": "integer"},
            "behavior": {"type": "string", "enum": ["echo", "const"]},
            "result": {"type": "object", "description": "Tagged Weave value used when behavior is const"},
            "delay_ms": {"type": "integer", "minimum": 0, "maximum": 60_000, "description": "Optional sleep before the scripted tool returns; capped at 60000 ms"},
            "inputSchema": {"type": "object", "description": "JSON Schema for the arguments; calls are checked against it before the script runs"}
        },
        "required": ["name"]
    })
}

/// Scripted-tool sleeps are for demos and tests. Cap them so a model-supplied
/// `delay_ms` cannot hold the write admission lock for an unbounded time.
const MAX_SCRIPTED_DELAY_MS: u64 = 60_000;

/// Turn a direct `tools/call` `arguments` object into Weave kwargs for schema checks.
fn plain_json_object_kwargs(args: &Json) -> Result<BTreeMap<String, Value>, String> {
    let Json::Object(map) = args else {
        return Err("tools/call arguments must be a JSON object".into());
    };
    Ok(map
        .iter()
        .map(|(k, v)| (k.clone(), upstream::from_plain_json(v)))
        .collect())
}

/// Canonical active-map key for a JSON-RPC id / cancel `requestId`.
/// JSON-RPC 2.0 treats string `"1"` and number `1` as distinct ids, so the
/// key preserves that distinction while normalizing within each type.
pub fn request_id_key(id: &Json) -> String {
    match id {
        Json::String(s) => format!("s:{s}"),
        Json::Number(n) => format!("n:{n}"),
        other => format!("o:{other}"),
    }
}

fn resources_read(params: &Json) -> Result<Json, (i32, String)> {
    let uri = params
        .get("uri")
        .and_then(Json::as_str)
        .ok_or((-32602, "resources/read needs a uri".to_string()))?;
    if uri != schema::PLAN_SCHEMA_URI {
        return Err((-32602, format!("unknown resource `{uri}`")));
    }
    Ok(json!({
        "contents": [{
            "uri": schema::PLAN_SCHEMA_URI,
            "mimeType": "application/schema+json",
            "text": schema::PLAN_SCHEMA_TEXT
        }]
    }))
}

fn tools_call(
    params: &Json,
    config: &ServerConfig,
    control: &RequestControl,
    meta: &RequestMeta,
) -> Result<Json, (i32, String)> {
    let name = params
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or((-32602, "tools/call needs a name".to_string()))?;
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    let started = Instant::now();
    if name == "weave_plan" {
        return match weave_plan_parts(&args, config) {
            Ok((text, plan)) => Ok(tool_ok_structured(&text, plan)),
            Err(message) => Ok(tool_err(&message)),
        };
    }
    if name == "weave_gate" {
        return match weave_gate_parts(&args, config) {
            Ok((text, body, gated)) => {
                if let Err(err) = write_audit(
                    config,
                    meta,
                    AuditEvent {
                        transport: meta.transport,
                        session_id: meta.session_id.clone(),
                        event: "weave_gate",
                        tool: None,
                        plan_hash: Some(gated.plan_hash.clone()),
                        decision: if gated.allowed {
                            AuditDecision::Allowed
                        } else {
                            AuditDecision::Denied
                        },
                        approved_by: gated.approved_by.clone(),
                        violations: gated
                            .violations
                            .iter()
                            .map(|v| v.message.clone())
                            .collect(),
                        duration_ms: elapsed_ms(started),
                        reload_outcome: None,
                        previous_policy_digest: None,
                        policy_digest: None,
                    },
                ) {
                    return Ok(tool_err(&err));
                }
                Ok(tool_ok_structured(&text, body))
            }
            Err(message) => {
                if let Err(err) = write_audit(
                    config,
                    meta,
                    AuditEvent {
                        transport: meta.transport,
                        session_id: meta.session_id.clone(),
                        event: "weave_gate",
                        tool: None,
                        plan_hash: None,
                        decision: AuditDecision::Error,
                        approved_by: None,
                        violations: vec![message.clone()],
                        duration_ms: elapsed_ms(started),
                        reload_outcome: None,
                        previous_policy_digest: None,
                        policy_digest: None,
                    },
                ) {
                    return Ok(tool_err(&err));
                }
                Ok(tool_err(&message))
            }
        };
    }
    if name == "weave_run" {
        return match weave_run_result(&args, config, control, meta, started) {
            Ok(RunOutcome::Ok { text, .. }) => Ok(tool_ok(&text)),
            Ok(RunOutcome::Denied { text, body, .. }) => Ok(tool_err_structured(&text, body)),
            Err(message) => Ok(tool_err(&message)),
        };
    }
    let text = match name {
        "weave_check" => weave_check(&args, config),
        "weave_replay" => weave_replay(&args, config),
        other => match config.tools.iter().find(|tool| tool.name == other) {
            Some(tool) => {
                // Server --policy gates direct scripted tools/call the same as weave_run.
                if let Err(denied) = enforce_direct_call_policy(config, &tool.name, tool.effect, meta, started)
                {
                    return Ok(denied);
                }
                // Fail-closed audit durability: record the allow decision before invocation.
                if config.audit_fail_closed {
                    if let Err(err) = write_audit(
                        config,
                        meta,
                        AuditEvent {
                            transport: meta.transport,
                            session_id: meta.session_id.clone(),
                            event: "direct_tool_call",
                            tool: Some(tool.name.clone()),
                            plan_hash: None,
                            decision: AuditDecision::Allowed,
                            approved_by: None,
                            violations: Vec::new(),
                            duration_ms: elapsed_ms(started),
                            reload_outcome: None,
                            previous_policy_digest: None,
                            policy_digest: None,
                        },
                    ) {
                        return Ok(tool_err(&err));
                    }
                }
                let result = call_configured(tool, &args);
                if !config.audit_fail_closed {
                    if let Err(err) = audit_direct_call(config, meta, &tool.name, started, &result) {
                        return Ok(tool_err(&err));
                    }
                } else if result.is_err() {
                    // Intent was already audited; still record the execution error when possible.
                    let _ = audit_direct_call(config, meta, &tool.name, started, &result);
                }
                result
            }
            None => match config
                .upstreams
                .iter()
                .find_map(|u| u.tools.iter().find(|t| t.name == other).map(|t| (u, t)))
            {
                Some((upstream, tool)) => {
                    // Fail closed: never forward a denied direct upstream call.
                    if let Err(denied) =
                        enforce_direct_call_policy(config, &tool.name, tool.effect, meta, started)
                    {
                        return Ok(denied);
                    }
                    // Same inputSchema checks scripts get, when check_args is on.
                    if let Some(params) = &tool.arg_check {
                        let kwargs = plain_json_object_kwargs(&args).map_err(|err| (-32602, err))?;
                        params
                            .validate_call(&tool.name, &[], &kwargs)
                            .map_err(|err| (-32602, err))?;
                    }
                    if config.audit_fail_closed {
                        if let Err(err) = write_audit(
                            config,
                            meta,
                            AuditEvent {
                                transport: meta.transport,
                                session_id: meta.session_id.clone(),
                                event: "direct_tool_call",
                                tool: Some(tool.name.clone()),
                                plan_hash: None,
                                decision: AuditDecision::Allowed,
                                approved_by: None,
                                violations: Vec::new(),
                                duration_ms: elapsed_ms(started),
                                reload_outcome: None,
                                previous_policy_digest: None,
                                policy_digest: None,
                            },
                        ) {
                            return Ok(tool_err(&err));
                        }
                    }
                    let upstream_result = upstream.request_interruptible(
                        "tools/call",
                        json!({"name": tool.upstream_name, "arguments": args}),
                        || control.is_cancelled(),
                    );
                    if !config.audit_fail_closed {
                        match &upstream_result {
                            Ok(_) => {
                                let _ = write_audit(
                                    config,
                                    meta,
                                    AuditEvent {
                                        transport: meta.transport,
                                        session_id: meta.session_id.clone(),
                                        event: "direct_tool_call",
                                        tool: Some(tool.name.clone()),
                                        plan_hash: None,
                                        decision: AuditDecision::Allowed,
                                        approved_by: None,
                                        violations: Vec::new(),
                                        duration_ms: elapsed_ms(started),
                                        reload_outcome: None,
                                        previous_policy_digest: None,
                                        policy_digest: None,
                                    },
                                );
                            }
                            Err(err) => {
                                let _ = write_audit(
                                    config,
                                    meta,
                                    AuditEvent {
                                        transport: meta.transport,
                                        session_id: meta.session_id.clone(),
                                        event: "direct_tool_call",
                                        tool: Some(tool.name.clone()),
                                        plan_hash: None,
                                        decision: AuditDecision::Error,
                                        approved_by: None,
                                        violations: vec![err.clone()],
                                        duration_ms: elapsed_ms(started),
                                        reload_outcome: None,
                                        previous_policy_digest: None,
                                        policy_digest: None,
                                    },
                                );
                            }
                        }
                    }
                    return upstream_result.map_err(|err| (-32603, err));
                }
                None => return Err((-32602, format!("unknown tool `{other}`"))),
            },
        },
    };
    match text {
        Ok(body) => Ok(tool_ok(&body)),
        Err(message) => Ok(tool_err(&message)),
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis() as u64
}

/// Append an audit event. When `--audit-fail-closed` is set, write failures
/// abort the request. Error messages never echo secrets, bearer tokens, or
/// receipt signatures.
fn write_audit(config: &ServerConfig, _meta: &RequestMeta, event: AuditEvent) -> Result<(), String> {
    // Policy-gate decision counters; `policy_reload` has its own reload metrics.
    if event.event != "policy_reload" {
        if let Some(metrics) = &config.metrics {
            let decision = match event.decision {
                AuditDecision::Allowed => PolicyDecisionMetric::Allowed,
                AuditDecision::Denied => PolicyDecisionMetric::Denied,
                AuditDecision::Error => PolicyDecisionMetric::Error,
            };
            metrics.record_policy_decision(decision);
        }
    }
    if let Some(log) = &config.audit_log {
        if let Err(err) = log.write(&event) {
            if let Some(metrics) = &config.metrics {
                metrics.record_audit_write_error();
            }
            let safe = sanitize_audit_error(&err);
            if config.audit_fail_closed {
                return Err(format!("audit log write failed: {safe}"));
            }
            eprintln!("weave-mcp: audit log write failed: {safe}");
        }
    } else if config.audit_fail_closed {
        if let Some(metrics) = &config.metrics {
            metrics.record_audit_write_error();
        }
        return Err("audit fail-closed requires --audit-log".into());
    }
    Ok(())
}

fn record_approval(config: &ServerConfig, outcome: ApprovalOutcome) {
    if let Some(metrics) = &config.metrics {
        metrics.record_approval(outcome);
    }
}

/// True when a ledger `consume`/`is_consumed` error is a clean single-use replay
/// denial (already consumed). Integrity / I/O failures are not replays.
fn is_receipt_replay_error(err: &str) -> bool {
    err == "approval receipt has already been used"
}

fn sanitize_audit_error(err: &str) -> String {
    // Keep structural IO context; never forward raw caller-controlled blobs.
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

fn audit_direct_call(
    config: &ServerConfig,
    meta: &RequestMeta,
    tool_name: &str,
    started: Instant,
    result: &Result<String, String>,
) -> Result<(), String> {
    let (decision, violations) = match result {
        Ok(_) => (AuditDecision::Allowed, Vec::new()),
        Err(err) => (AuditDecision::Error, vec![err.clone()]),
    };
    write_audit(
        config,
        meta,
        AuditEvent {
            transport: meta.transport,
            session_id: meta.session_id.clone(),
            event: "direct_tool_call",
            tool: Some(tool_name.to_string()),
            plan_hash: None,
            decision,
            approved_by: None,
            violations,
            duration_ms: elapsed_ms(started),
            reload_outcome: None,
            previous_policy_digest: None,
            policy_digest: None,
        },
    )
}

/// Apply server `--policy` to a direct MCP `tools/call` before any invocation.
fn enforce_direct_call_policy(
    config: &ServerConfig,
    tool_name: &str,
    effect: Effect,
    meta: &RequestMeta,
    started: Instant,
) -> Result<(), Json> {
    let Some(policy) = config.server_policy() else {
        return Ok(());
    };
    let approval = ApprovalInput {
        secret: config.approval_secret.as_ref().map(|s| s.as_slice()),
        receipt: None,
        max_ttl_secs: config.receipt_max_ttl_secs,
    };
    match evaluate_direct_call_with_approval(tool_name, effect, &policy, &approval) {
        Ok(gated) if gated.allowed => Ok(()),
        Ok(gated) => {
            if let Err(err) = write_audit(
                config,
                meta,
                AuditEvent {
                    transport: meta.transport,
                    session_id: meta.session_id.clone(),
                    event: "direct_tool_call",
                    tool: Some(tool_name.to_string()),
                    plan_hash: Some(gated.plan_hash.clone()),
                    decision: AuditDecision::Denied,
                    approved_by: gated.approved_by.clone(),
                    violations: gated.violations.iter().map(|v| v.message.clone()).collect(),
                    duration_ms: elapsed_ms(started),
                    reload_outcome: None,
                    previous_policy_digest: None,
                    policy_digest: None,
                },
            ) {
                return Err(tool_err(&err));
            }
            let body = policy_result_json(&gated);
            let text = serde_json::to_string_pretty(&body).unwrap_or_else(|_| body.to_string());
            Err(tool_err_structured(&text, body))
        }
        Err(err) => {
            if let Err(audit_err) = write_audit(
                config,
                meta,
                AuditEvent {
                    transport: meta.transport,
                    session_id: meta.session_id.clone(),
                    event: "direct_tool_call",
                    tool: Some(tool_name.to_string()),
                    plan_hash: None,
                    decision: AuditDecision::Error,
                    approved_by: None,
                    violations: vec![err.clone()],
                    duration_ms: elapsed_ms(started),
                    reload_outcome: None,
                    previous_policy_digest: None,
                    policy_digest: None,
                },
            ) {
                return Err(tool_err(&audit_err));
            }
            Err(tool_err(&err))
        }
    }
}

fn tool_ok(text: &str) -> Json {
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": false
    })
}

fn tool_ok_structured(text: &str, structured: Json) -> Json {
    json!({
        "content": [{"type": "text", "text": text}],
        "structuredContent": structured,
        "isError": false
    })
}

fn tool_err(text: &str) -> Json {
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": true
    })
}

fn tool_err_structured(text: &str, structured: Json) -> Json {
    json!({
        "content": [{"type": "text", "text": text}],
        "structuredContent": structured,
        "isError": true
    })
}

enum RunOutcome {
    Ok { text: String },
    Denied { text: String, body: Json },
}

fn source_of(args: &Json) -> Result<&str, String> {
    args.get("source")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "source must be a string".to_string())
}

fn weave_check(args: &Json, config: &ServerConfig) -> Result<String, String> {
    let source = weave::echo_last_expression(source_of(args)?);
    let engine = engine_from_args(args, config)?;
    let diags = engine.check(&source);
    if diags.is_empty() {
        Ok("ok".to_string())
    } else {
        Err(diags.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("\n"))
    }
}

/// Rendered summary plus plan.v1 JSON (also returned as `structuredContent`).
fn weave_plan_parts(args: &Json, config: &ServerConfig) -> Result<(String, Json), String> {
    let source = weave::echo_last_expression(source_of(args)?);
    let engine = engine_from_args(args, config)?;
    let plan = engine.plan(&source).map_err(|err| err.to_string())?;
    let plan_json: Json = serde_json::from_str(&plan.to_json()).map_err(|err| err.to_string())?;
    let text = format!("{}\n{}", plan.render().trim_end(), plan.to_json());
    Ok((text, plan_json))
}

fn script_of(args: &Json) -> Result<&str, String> {
    args.get("script")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "script must be a string".to_string())
}

/// Gate result as JSON text + structured body + raw gate result (for audit).
fn weave_gate_parts(
    args: &Json,
    config: &ServerConfig,
) -> Result<(String, Json, GateResult), String> {
    let source = weave::echo_last_expression(script_of(args)?);
    let inline = match args.get("policy") {
        None => None,
        Some(value) => Some(parse_policy_value(value)?),
    };
    let receipt = parse_approval_receipt(args)?;
    let engine = engine_from_args(args, config)?;
    let diagnostics = engine.check(&source);
    if !diagnostics.is_empty() {
        return Err(diagnostics.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n"));
    }
    let plan = engine.plan(&source).map_err(|err| err.to_string())?;
    let server_policy = config.server_policy();
    let mut result = gate_plan_with_approval(
        &plan,
        server_policy.as_ref(),
        inline.as_ref(),
        config.approval_secret.as_ref().map(|s| s.as_slice()),
        receipt.as_ref(),
        config.receipt_max_ttl_secs,
    )?;
    // Read-only ledger check: never consume on weave_gate. An unused valid
    // receipt stays allowed so gate() -> run() still works once; an already
    // consumed receipt is denied honestly. Ledger I/O / integrity failures
    // record outcome=error (not replayed) and fail closed.
    let mut replayed = false;
    if result.allowed && result.receipt_verified {
        if let (Some(ledger), Some(receipt)) = (&config.receipt_ledger, receipt.as_ref()) {
            if let Some(signature) = receipt.signature.as_deref() {
                match ledger.is_consumed(signature) {
                    Ok(true) => {
                        result.allowed = false;
                        result.approved_by = None;
                        result.violations.push(Violation {
                            rule_id: RULE_GATE_REQUIRE_APPROVAL,
                            message: "approval receipt has already been used".into(),
                        });
                        replayed = true;
                    }
                    Ok(false) => {}
                    Err(err) => {
                        record_approval(config, ApprovalOutcome::Error);
                        return Err(err);
                    }
                }
            }
        }
    }
    if receipt.is_some() {
        if replayed {
            record_approval(config, ApprovalOutcome::Replayed);
        } else if result.receipt_verified {
            // HMAC verified (even if a hard policy denial remains).
            record_approval(config, ApprovalOutcome::Accepted);
        } else {
            record_approval(config, ApprovalOutcome::Rejected);
        }
    }
    let body = policy_result_json(&result);
    let text = serde_json::to_string_pretty(&body).map_err(|err| err.to_string())?;
    Ok((text, body, result))
}

fn parse_approval_receipt(args: &Json) -> Result<Option<ApprovalReceipt>, String> {
    match args.get("approval_receipt") {
        None => Ok(None),
        Some(value) => ApprovalReceipt::from_value(value)
            .map(Some)
            .map_err(|err| err.to_string()),
    }
}

/// Evaluate server policy and optional inline policy. Inline never weakens server.
pub fn gate_plan(
    plan: &weave::Plan,
    server: Option<&Policy>,
    inline: Option<&Policy>,
) -> Result<GateResult, String> {
    gate_plan_with_approval(plan, server, inline, None, None, None)
}

/// Like [`gate_plan`] with an optional HMAC secret and approval receipt.
pub fn gate_plan_with_approval(
    plan: &weave::Plan,
    server: Option<&Policy>,
    inline: Option<&Policy>,
    secret: Option<&[u8]>,
    receipt: Option<&ApprovalReceipt>,
    max_ttl_secs: Option<u64>,
) -> Result<GateResult, String> {
    let mut policies: Vec<&Policy> = Vec::new();
    if let Some(policy) = server {
        policies.push(policy);
    }
    if let Some(policy) = inline {
        policies.push(policy);
    }
    let approval = ApprovalInput {
        secret,
        receipt,
        max_ttl_secs,
    };
    evaluate_policies_with_approval(plan, &policies, &approval)
}

#[cfg(test)]
fn weave_run(args: &Json, config: &ServerConfig, control: &RequestControl) -> Result<String, String> {
    let meta = RequestMeta::default();
    match weave_run_result(args, config, control, &meta, Instant::now())? {
        RunOutcome::Ok { text, .. } => Ok(text),
        RunOutcome::Denied { text, .. } => Err(text),
    }
}

fn weave_run_result(
    args: &Json,
    config: &ServerConfig,
    control: &RequestControl,
    meta: &RequestMeta,
    started: Instant,
) -> Result<RunOutcome, String> {
    let source = weave::echo_last_expression(source_of(args)?);
    let engine = engine_from_args(args, config)?;
    // Preserve Engine::run full-source preflight before opening an executable
    // streaming session: an incomplete final statement must not follow a write.
    let diagnostics = engine.check(&source);
    if !diagnostics.is_empty() {
        let message = diagnostics.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n");
        write_audit(
            config,
            meta,
            AuditEvent {
                transport: meta.transport,
                session_id: meta.session_id.clone(),
                event: "weave_run",
                tool: None,
                plan_hash: None,
                decision: AuditDecision::Error,
                approved_by: None,
                violations: vec![message.clone()],
                duration_ms: elapsed_ms(started),
                reload_outcome: None,
                previous_policy_digest: None,
                policy_digest: None,
            },
        )?;
        return Err(message);
    }
    let receipt = match parse_approval_receipt(args) {
        Ok(receipt) => receipt,
        Err(message) => {
            write_audit(
                config,
                meta,
                AuditEvent {
                    transport: meta.transport,
                    session_id: meta.session_id.clone(),
                    event: "weave_run",
                    tool: None,
                    plan_hash: None,
                    decision: AuditDecision::Error,
                    approved_by: None,
                    violations: vec![message.clone()],
                    duration_ms: elapsed_ms(started),
                    reload_outcome: None,
                    previous_policy_digest: None,
                    policy_digest: None,
                },
            )?;
            return Err(message);
        }
    };
    let mut plan_hash = None;
    let mut approved_by = None;
    // Server-side --policy: fail closed before any tool call.
    if let Some(policy) = config.server_policy() {
        let plan = match engine.plan(&source) {
            Ok(plan) => plan,
            Err(err) => {
                let message = err.to_string();
                write_audit(
                    config,
                    meta,
                    AuditEvent {
                        transport: meta.transport,
                        session_id: meta.session_id.clone(),
                        event: "weave_run",
                        tool: None,
                        plan_hash: None,
                        decision: AuditDecision::Error,
                        approved_by: None,
                        violations: vec![message.clone()],
                        duration_ms: elapsed_ms(started),
                        reload_outcome: None,
                        previous_policy_digest: None,
                        policy_digest: None,
                    },
                )?;
                return Err(message);
            }
        };
        let gated = match gate_plan_with_approval(
            &plan,
            Some(&policy),
            None,
            config.approval_secret.as_ref().map(|s| s.as_slice()),
            receipt.as_ref(),
            config.receipt_max_ttl_secs,
        ) {
            Ok(gated) => gated,
            Err(message) => {
                write_audit(
                    config,
                    meta,
                    AuditEvent {
                        transport: meta.transport,
                        session_id: meta.session_id.clone(),
                        event: "weave_run",
                        tool: None,
                        plan_hash: None,
                        decision: AuditDecision::Error,
                        approved_by: None,
                        violations: vec![message.clone()],
                        duration_ms: elapsed_ms(started),
                        reload_outcome: None,
                        previous_policy_digest: None,
                        policy_digest: None,
                    },
                )?;
                return Err(message);
            }
        };
        plan_hash = Some(gated.plan_hash.clone());
        approved_by = gated.approved_by.clone();
        if !gated.allowed {
            if receipt.is_some() {
                if gated.receipt_verified {
                    record_approval(config, ApprovalOutcome::Accepted);
                } else {
                    record_approval(config, ApprovalOutcome::Rejected);
                }
            }
            let body = policy_result_json(&gated);
            let text = serde_json::to_string_pretty(&body).unwrap_or_else(|_| body.to_string());
            write_audit(
                config,
                meta,
                AuditEvent {
                    transport: meta.transport,
                    session_id: meta.session_id.clone(),
                    event: "weave_run",
                    tool: None,
                    plan_hash: Some(gated.plan_hash.clone()),
                    decision: AuditDecision::Denied,
                    approved_by: gated.approved_by.clone(),
                    violations: gated.violations.iter().map(|v| v.message.clone()).collect(),
                    duration_ms: elapsed_ms(started),
                    reload_outcome: None,
                    previous_policy_digest: None,
                    policy_digest: None,
                },
            )?;
            return Ok(RunOutcome::Denied { text, body });
        }

        // Single-use ledger: consume only on weave_run after a verified receipt,
        // never on weave_gate dry-run (so gate() -> run() still works once).
        // Fail closed before any upstream call; do this before the allow audit
        // so a replay does not leave a false "allowed" line.
        if let Some(ledger) = &config.receipt_ledger {
            if gated.receipt_verified {
                let Some(receipt) = receipt.as_ref() else {
                    return Err("approval receipt required for ledger consumption".into());
                };
                let Some(signature) = receipt.signature.as_deref() else {
                    return Err("approval receipt is missing a signature".into());
                };
                if let Err(err) = ledger.consume(signature) {
                    let outcome = if is_receipt_replay_error(&err) {
                        ApprovalOutcome::Replayed
                    } else {
                        ApprovalOutcome::Error
                    };
                    record_approval(config, outcome);
                    write_audit(
                        config,
                        meta,
                        AuditEvent {
                            transport: meta.transport,
                            session_id: meta.session_id.clone(),
                            event: "weave_run",
                            tool: None,
                            plan_hash: plan_hash.clone(),
                            decision: AuditDecision::Denied,
                            approved_by: None,
                            violations: vec![err.clone()],
                            duration_ms: elapsed_ms(started),
                            reload_outcome: None,
                            previous_policy_digest: None,
                            policy_digest: None,
                        },
                    )?;
                    return Err(err);
                }
            }
        }
        if receipt.is_some() && gated.receipt_verified {
            record_approval(config, ApprovalOutcome::Accepted);
        } else if receipt.is_some() {
            record_approval(config, ApprovalOutcome::Rejected);
        }
    } else if receipt.is_some() {
        // Receipt supplied without a server policy: still compute plan_hash for audit.
        let plan = engine.plan(&source).map_err(|err| err.to_string())?;
        plan_hash = Some(weave::plan_hash(&plan)?);
    }

    // Fail-closed audit durability: write+flush the allow decision BEFORE any
    // tool invocation. Best-effort mode keeps the historical post-run write.
    if config.audit_fail_closed {
        write_audit(
            config,
            meta,
            AuditEvent {
                transport: meta.transport,
                session_id: meta.session_id.clone(),
                event: "weave_run",
                tool: None,
                plan_hash: plan_hash.clone(),
                decision: AuditDecision::Allowed,
                approved_by: approved_by.clone(),
                violations: Vec::new(),
                duration_ms: elapsed_ms(started),
                reload_outcome: None,
                previous_policy_digest: None,
                policy_digest: None,
            },
        )?;
    }

    let mut session = engine.session();
    control.attach(session.cancel_source());
    session.push(&source).map_err(|err| err.to_string())?;
    let result = match session.finish() {
        Ok(result) => result,
        Err(err) => {
            let message = err.to_string();
            write_audit(
                config,
                meta,
                AuditEvent {
                    transport: meta.transport,
                    session_id: meta.session_id.clone(),
                    event: "weave_run",
                    tool: None,
                    plan_hash: plan_hash.clone(),
                    decision: AuditDecision::Error,
                    approved_by: approved_by.clone(),
                    violations: vec![message.clone()],
                    duration_ms: elapsed_ms(started),
                    reload_outcome: None,
                    previous_policy_digest: None,
                    policy_digest: None,
                },
            )?;
            return Err(message);
        }
    };

    if !config.audit_fail_closed {
        write_audit(
            config,
            meta,
            AuditEvent {
                transport: meta.transport,
                session_id: meta.session_id.clone(),
                event: "weave_run",
                tool: None,
                plan_hash: plan_hash.clone(),
                decision: AuditDecision::Allowed,
                approved_by: approved_by.clone(),
                violations: Vec::new(),
                duration_ms: elapsed_ms(started),
                reload_outcome: None,
                previous_policy_digest: None,
                policy_digest: None,
            },
        )?;
    }

    Ok(RunOutcome::Ok {
        text: if args.get("debug").and_then(Json::as_bool) == Some(true) {
            render_result(&result)
        } else {
            json!({"stdout": result.stdout(), "status": "ok"}).to_string()
        },
    })
}

fn weave_replay(args: &Json, config: &ServerConfig) -> Result<String, String> {
    let source = source_of(args)?;
    let trace_json = match args.get("trace") {
        Some(Json::String(text)) => text.clone(),
        Some(value) => serde_json::to_string(value).map_err(|err| err.to_string())?,
        None => return Err("trace is required".into()),
    };
    let trace = weave::Trace::from_json(&trace_json).map_err(|err| err.to_string())?;
    let engine = engine_from_args(args, config)?;
    // Traces from before implicit output recorded the original, silent script.
    // Keep exact replay checks in Engine for both forms.
    let source = if trace.source.trim_end() == source.trim_end() {
        std::borrow::Cow::Borrowed(source)
    } else {
        weave::echo_last_expression(source)
    };
    let result = engine.replay(&source, &trace).map_err(|err| err.to_string())?;
    Ok(if args.get("debug").and_then(Json::as_bool) == Some(true) { render_result(&result) }
       else { json!({"stdout": result.stdout(), "status": "ok"}).to_string() })
}

fn render_result(result: &weave::RunResult) -> String {
    let mut bindings = serde_json::Map::new();
    for (name, value) in &result.bindings {
        bindings.insert(name.clone(), value.to_json());
    }
    serde_json::to_string_pretty(&json!({
        "stdout": result.stdout(),
        "prints": result.prints,
        "bindings": bindings,
        "trace": result.trace
    }))
    .unwrap_or_else(|_| "{}".into())
}

fn engine_from_args(args: &Json, config: &ServerConfig) -> Result<Engine, String> {
    config.validate_names()?;
    let mut engine = Engine::new();
    for upstream in &config.upstreams {
        upstream.register_all(&mut engine);
    }
    if let Some(tools) = args.get("tools") {
        let tools = tools.as_array().ok_or("tools must be a list")?;
        let parsed = tools.iter().map(parse_scripted).collect::<Result<Vec<_>, _>>()?;
        let request_config = ServerConfig {
            tools: parsed,
            upstreams: config.upstreams.clone(),
            policy: config.policy.clone(),
            approval_secret: config.approval_secret.clone(),
            audit_log: config.audit_log.clone(),
            audit_fail_closed: config.audit_fail_closed,
            receipt_max_ttl_secs: config.receipt_max_ttl_secs,
            receipt_ledger: config.receipt_ledger.clone(),
            metrics: config.metrics.clone(),
        };
        request_config.validate_names()?;
        for tool in &request_config.tools {
            register_parsed(&mut engine, tool)?;
        }
        return Ok(engine);
    }
    for tool in &config.tools {
        register_parsed(&mut engine, tool)?;
    }
    Ok(engine)
}

fn call_configured(tool: &ScriptedTool, args: &Json) -> Result<String, String> {
    let positional = match args.get("args") {
        None => Vec::new(),
        Some(value) => value
            .as_array()
            .ok_or("args must be a list")?
            .iter()
            .map(arg_value)
            .collect::<Result<Vec<_>, _>>()?,
    };
    let mut kwargs = BTreeMap::new();
    if let Some(raw) = args.get("kwargs") {
        let obj = raw.as_object().ok_or("kwargs must be an object")?;
        for (key, value) in obj {
            kwargs.insert(key.clone(), arg_value(value)?);
        }
    }
    if let Some(arity) = tool.arity {
        if positional.len() != arity {
            return Err(format!(
                "tool `{}` expects {arity} argument(s), got {}",
                tool.name,
                positional.len()
            ));
        }
    }
    let value = run_behavior(&tool.behavior, tool.result.clone(), tool.delay_ms, &positional, &kwargs)?;
    Ok(serde_json::to_string_pretty(&value.to_json()).unwrap_or_else(|_| "{}".into()))
}

fn arg_value(value: &Json) -> Result<Value, String> {
    if value.as_object().and_then(|obj| obj.get("t")).is_some() {
        return Value::from_json(value);
    }
    match value {
        Json::Null => Ok(Value::Null),
        Json::Bool(flag) => Ok(Value::Bool(*flag)),
        Json::Number(number) => {
            if let Some(int) = number.as_i64() {
                Ok(Value::Int(int))
            } else if let Some(float) = number.as_f64() {
                Ok(Value::Float(float))
            } else {
                Err("number is out of range".into())
            }
        }
        Json::String(text) => Ok(Value::Str(text.clone())),
        Json::Array(items) => items.iter().map(arg_value).collect::<Result<Vec<_>, _>>().map(Value::List),
        Json::Object(_) => Err("keyword values must be plain JSON or a tagged Weave value".into()),
    }
}

fn parse_scripted(tool: &Json) -> Result<ScriptedTool, String> {
    let name = tool
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or("tool name must be a string")?
        .to_string();
    let effect = match tool.get("effect").and_then(|v| v.as_str()) {
        None => Effect::Irreversible,
        Some(text) => Effect::parse(text).ok_or_else(|| {
            format!("unknown effect `{text}`; use pure, read, reversible, or irreversible")
        })?,
    };
    let behavior = tool
        .get("behavior")
        .and_then(|v| v.as_str())
        .unwrap_or("echo")
        .to_string();
    let result = match tool.get("result") {
        Some(value) => Some(Value::from_json(value).map_err(|err| format!("tool `{name}` result: {err}"))?),
        None => None,
    };
    if behavior == "const" && result.is_none() {
        return Err(format!("tool `{name}` behavior const needs result"));
    }
    if behavior != "echo" && behavior != "const" {
        return Err(format!("unknown tool behavior `{behavior}`; use echo or const"));
    }
    let params = match tool.get("inputSchema") {
        None => None,
        Some(schema) => Some(
            weave::Params::from_json_schema(schema)
                .ok_or_else(|| format!("tool `{name}` inputSchema needs a properties object"))?,
        ),
    };
    let reads = footprint_field(tool, "reads").map_err(|err| format!("tool `{name}`: {err}"))?;
    let writes = footprint_field(tool, "writes").map_err(|err| format!("tool `{name}`: {err}"))?;
    Ok(ScriptedTool {
        name,
        description: tool
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("Scripted Weave tool")
            .to_string(),
        effect,
        arity: tool.get("arity").and_then(|v| v.as_u64()).map(|n| n as usize),
        behavior,
        result,
        delay_ms: tool
            .get("delay_ms")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            .min(MAX_SCRIPTED_DELAY_MS),
        reads,
        writes,
        params,
    })
}

fn register_parsed(engine: &mut Engine, tool: &ScriptedTool) -> Result<(), String> {
    let mut spec = ToolSpec::effect(tool.effect);
    if let Some(arity) = tool.arity {
        spec = spec.with_arity(arity);
    }
    if let Some(reads) = &tool.reads {
        spec = spec.with_reads(reads.clone());
    }
    if let Some(writes) = &tool.writes {
        spec = spec.with_writes(writes.clone());
    }
    if let Some(params) = &tool.params {
        spec = spec.with_params(params.clone());
    }
    let behavior = tool.behavior.clone();
    let delay_ms = tool.delay_ms;
    let constant = tool.result.clone();
    engine.register(&tool.name, spec, move |args, kwargs| {
        run_behavior(&behavior, constant.clone(), delay_ms, &args, &kwargs)
    });
    Ok(())
}

fn run_behavior(
    behavior: &str,
    constant: Option<Value>,
    delay_ms: u64,
    args: &[Value],
    kwargs: &BTreeMap<String, Value>,
) -> Result<Value, String> {
    if delay_ms > 0 {
        thread::sleep(Duration::from_millis(delay_ms));
    }
    match behavior {
        "const" => Ok(constant.unwrap_or(Value::Null)),
        "echo" => Ok(echo_value(args, kwargs)),
        other => Err(format!("unknown tool behavior `{other}`; use echo or const")),
    }
}

fn echo_value(args: &[Value], kwargs: &BTreeMap<String, Value>) -> Value {
    if kwargs.is_empty() && args.len() == 1 {
        args[0].clone()
    } else if kwargs.is_empty() {
        Value::List(args.to_vec())
    } else {
        let mut items = Vec::new();
        for (key, value) in kwargs {
            items.push((Value::str(key), value.clone()));
        }
        Value::Dict(items)
    }
}

/// `"reads"` / `"writes"`: `"*"` or a list of resource names.
fn footprint_field(tool: &Json, key: &str) -> Result<Option<weave::Footprint>, String> {
    match tool.get(key) {
        None => Ok(None),
        Some(Json::String(text)) => Ok(Some(weave::Footprint::parse(text))),
        Some(Json::Array(items)) => {
            let mut names = Vec::new();
            for item in items {
                names.push(
                    item.as_str()
                        .ok_or_else(|| format!("`{key}` entries must be strings"))?
                        .to_string(),
                );
            }
            Ok(Some(weave::Footprint::parse(&names.join(","))))
        }
        Some(_) => Err(format!("`{key}` must be \"*\" or a list of strings")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn final_expression_is_visible_once_and_replays() {
        let config = ServerConfig::default();
        for (source, expected) in [
            ("fetch('Ada')", "Ada\n"),
            ("c = fetch({'name': 'Ada'})\nc['name']", "Ada\n"),
            ("print('first')\nfetch(\n  'Zoë'\n)\n# end\n", "first\nZoë\n"),
            ("print(fetch('Ada'))", "Ada\n"),
            ("c = fetch('private')", ""),
            ("x = 1; x", ""),
            ("'a literal'", ""),
            ("for i in [1]:\n    i\n", ""),
        ] {
            let mut args = json!({"source": source, "debug": true, "tools": [
                {"name": "fetch", "effect": "read", "arity": 1, "behavior": "echo"}
            ]});
            let text = weave_run(&args, &config, &RequestControl::default()).unwrap();
            let run: Json = serde_json::from_str(&text).unwrap();
            assert_eq!(run["stdout"], expected, "{source}");
            args["trace"] = run["trace"].clone();
            args["debug"] = json!(false);
            let replay: Json = serde_json::from_str(&weave_replay(&args, &config).unwrap()).unwrap();
            assert_eq!(replay, json!({"stdout": expected, "status": "ok"}));
        }
    }

    #[test]
    fn scripted_delay_ms_is_capped() {
        let tool = parse_scripted(&json!({
            "name": "slow",
            "behavior": "const",
            "result": {"t": "int", "v": 1},
            "delay_ms": u64::MAX
        }))
        .unwrap();
        assert_eq!(tool.delay_ms, MAX_SCRIPTED_DELAY_MS);
    }

    #[test]
    fn echo_respects_source_boundaries_and_diagnostics() {
        for source in [
            "fetch(",
            "x = 1; x",
            "fetch(1) # trailing comment",
            "reply(fetch(1))",
            "print(1)",
            "True",
            "# empty",
        ] {
            assert_eq!(weave::echo_last_expression(source), source);
        }
        assert_eq!(
            weave::echo_last_expression("x = 'Å'\r\n(x)\r\n# end\r\n"),
            "x = 'Å'\r\nprint((x))\n# end\r\n"
        );
        let config = ServerConfig::default();
        let mut args = json!({"source": "fetch(1)", "tools": [
            {"name": "fetch", "effect": "read", "arity": 1, "behavior": "echo"}
        ]});
        let plan = weave_plan_parts(&args, &config).unwrap().0;
        args["source"] = json!("print(fetch(1))\n");
        assert_eq!(plan, weave_plan_parts(&args, &config).unwrap().0);
        args["source"] = json!("unknown(1)");
        let diagnostic = weave_check(&args, &config).unwrap_err();
        let error = weave_run(&args, &config, &RequestControl::default()).unwrap_err();
        assert_eq!(diagnostic, error);
    }

    #[test]
    fn replay_preserves_old_silent_traces_and_rejects_different_source() {
        let config = ServerConfig::default();
        let source = "x = 1\nx";
        let trace = Engine::new().run(source).unwrap().trace;
        let mut args = json!({"source": source, "trace": trace});
        let replay: Json = serde_json::from_str(&weave_replay(&args, &config).unwrap()).unwrap();
        assert_eq!(replay["stdout"], "");
        args["source"] = json!("x = 2\nx");
        assert!(weave_replay(&args, &config).unwrap_err().contains("replay diverged"));
    }

    #[test]
    fn scripted_tools_take_an_input_schema() {
        let tools = json!([{"name": "lookup", "effect": "read", "behavior": "echo",
            "inputSchema": {"type": "object", "properties": {"sku": {"type": "string"}, "qty": {"type": "integer"}}, "required": ["sku"]}}]);
        let check = |source: &str| weave_check(&json!({"source": source, "tools": tools}), &ServerConfig::default());
        assert_eq!(check("x = lookup(\"a1\", qty=2)").unwrap(), "ok");
        let err = check("x = lookup(qyt=2)").unwrap_err();
        assert!(err.contains("tool `lookup` has no parameter `qyt` hint: did you mean `qty`?"), "{err}");
        assert!(err.contains("tool `lookup` is missing required argument(s): sku"), "{err}");
        let bad = parse_scripted(&json!({"name": "t", "inputSchema": {"type": "object"}})).unwrap_err();
        assert_eq!(bad, "tool `t` inputSchema needs a properties object");
    }

    #[test]
    fn parsed_config_reads_footprints() {
        let tool = parse_scripted(&json!({
            "name": "get_user", "effect": "read",
            "reads": ["user:{0}"], "writes": "*"
        }))
        .unwrap();
        assert_eq!(tool.reads, Some(weave::Footprint::parse("user:{0}")));
        assert_eq!(tool.writes, Some(weave::Footprint::All));
        let bad = parse_scripted(&json!({"name": "x", "reads": 3})).unwrap_err();
        assert!(bad.contains("`reads` must be"), "{bad}");
    }

    #[test]
    fn lists_and_runs_an_echo_tool() {
        let init = handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        }))
        .unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "weave");

        let listed = handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list"
        }))
        .unwrap();
        let names: Vec<&str> = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            ["weave_check", "weave_plan", "weave_gate", "weave_run", "weave_replay"]
        );

        let ran = handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "weave_run",
                "arguments": {"debug": true,
                    "source": "a = fetch(\"x\")\nb = fetch(\"y\")\nprint(a)\nprint(b)\n",
                    "tools": [{"name": "fetch", "effect": "read", "arity": 1, "behavior": "echo"}]
                }
            }
        }))
        .unwrap();
        let text = ran["result"]["content"][0]["text"].as_str().unwrap();
        assert!(ran["result"]["isError"] == false, "{text}");
        let body: Json = serde_json::from_str(text).unwrap_or_else(|err| panic!("{err}\nTEXT:\n{text}"));
        assert_eq!(body["stdout"], "x\ny\n");

        let trace = body["trace"].clone();
        let replayed = handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "weave_replay",
                "arguments": {"debug": true,
                    "source": "a = fetch(\"x\")\nb = fetch(\"y\")\nprint(a)\nprint(b)\n",
                    "trace": trace,
                    "tools": [{"name": "fetch", "effect": "read", "arity": 1, "behavior": "echo"}]
                }
            }
        }))
        .unwrap();
        let replay_text = replayed["result"]["content"][0]["text"].as_str().unwrap();
        assert!(replayed["result"]["isError"] == false, "{replay_text}");
        let replay_body: Json = serde_json::from_str(replay_text).unwrap();
        assert_eq!(replay_body["stdout"], body["stdout"]);
        assert_eq!(replay_body["bindings"], body["bindings"]);
    }

    #[test]
    fn plan_lists_calls_without_running_them() {
        let response = handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "weave_plan",
                "arguments": {
                    "source": "for t in [\"T-1\", \"T-2\"]:\n    close(t)\n",
                    "tools": [{"name": "close", "effect": "reversible", "arity": 1, "behavior": "const",
                               "result": {"t": "str", "v": "closed"}, "writes": ["ticket:{0}"], "delay_ms": 60000}]
                }
            }
        }))
        .unwrap();
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(response["result"]["isError"], false, "{text}");
        assert!(text.starts_with("plan: 2 tool calls, 1 dependent stage, strongest effect reversible"), "{text}");
        assert!(text.contains("close('T-1' | 'T-2') reversible x2 stage 1, writes ticket:T-1, ticket:T-2"), "{text}");
        let plan = plan_json_from_tool_text(text).unwrap();
        assert_eq!(plan["may_write"], true);
        validate_plan_json(&plan).unwrap();
        assert_eq!(response["result"]["structuredContent"], plan);

        let bad = handle_message(&json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "weave_plan", "arguments": {"source": "nope(1)\n"}}
        }))
        .unwrap();
        assert_eq!(bad["result"]["isError"], true);
    }

    #[test]
    fn plan_schema_is_listed_and_readable() {
        let listed = handle_message(&json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/list"
        }))
        .unwrap();
        let plan_tool = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "weave_plan")
            .unwrap();
        assert_eq!(plan_tool["outputSchema"]["$id"], PLAN_SCHEMA_URI);

        let init = handle_message(&json!({
            "jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {}
        }))
        .unwrap();
        assert!(init["result"]["capabilities"]["resources"].is_object());

        let resources = handle_message(&json!({
            "jsonrpc": "2.0", "id": 3, "method": "resources/list"
        }))
        .unwrap();
        assert_eq!(resources["result"]["resources"][0]["uri"], PLAN_SCHEMA_URI);

        let read = handle_message(&json!({
            "jsonrpc": "2.0", "id": 4, "method": "resources/read",
            "params": {"uri": PLAN_SCHEMA_URI}
        }))
        .unwrap();
        let text = read["result"]["contents"][0]["text"].as_str().unwrap();
        let schema: Json = serde_json::from_str(text).unwrap();
        assert_eq!(schema, plan_output_schema());
    }

    #[test]
    fn check_reports_a_short_error() {
        let response = handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "weave_check",
                "arguments": {"source": "import os\n"}
            }
        }))
        .unwrap();
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("`import` is not supported"), "{text}");
        assert_eq!(response["result"]["isError"], true);
    }

    #[test]
    fn config_tools_are_listed_and_callable() {
        let config = ServerConfig::from_json(
            r#"{"tools":[{"name":"weather","description":"City weather","effect":"read","arity":1,"behavior":"echo"}]}"#,
        )
        .unwrap();
        let listed = handle_with(
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            &config,
        )
        .unwrap();
        let names: Vec<&str> = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "weave_check",
                "weave_plan",
                "weave_gate",
                "weave_run",
                "weave_replay",
                "weather"
            ]
        );
        let called = handle_with(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {"name": "weather", "arguments": {"args": ["Paris"]}}
            }),
            &config,
        )
        .unwrap();
        let text = called["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(called["result"]["isError"], false);
        assert!(text.contains("Paris"), "{text}");

        let ran = handle_with(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "weave_run",
                    "arguments": {"source": "print(weather(\"Paris\"))\n"}
                }
            }),
            &config,
        )
        .unwrap();
        let body = ran["result"]["content"][0]["text"].as_str().unwrap();
        assert!(ran["result"]["isError"] == false, "{body}");
        assert!(body.contains("Paris"), "{body}");
    }
}

fn is_structured(schema: &Json) -> bool {
    match schema.get("type").and_then(|t| t.as_str()) {
        Some("object") => true,
        Some("array") => schema.get("items").is_some_and(|items| items.get("type").and_then(|t| t.as_str()) != Some("string") || is_structured(items)),
        _ => false,
    }
}

/// A short Python-like type for a JSON schema, e.g.
/// `list[{name: str, entityType: str, observations: list[str]}]`.
/// Optional object fields end in `?`.
pub fn compact_type(schema: &Json, depth: usize) -> String {
    if depth > 4 {
        return "...".into();
    }
    if let Some(options) = schema.get("anyOf").or_else(|| schema.get("oneOf")).and_then(|v| v.as_array()) {
        return options.iter().map(|o| compact_type(o, depth + 1)).collect::<Vec<_>>().join(" | ");
    }
    if let Some(values) = schema.get("enum").and_then(|v| v.as_array()) {
        return values.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(" | ");
    }
    match schema.get("type").and_then(|t| t.as_str()) {
        Some("string") => "str".into(),
        Some("integer") => "int".into(),
        Some("number") => "float".into(),
        Some("boolean") => "bool".into(),
        Some("null") => "None".into(),
        Some("array") => match schema.get("items") {
            Some(items) => format!("list[{}]", compact_type(items, depth + 1)),
            None => "list".into(),
        },
        Some("object") => {
            let Some(props) = schema.get("properties").and_then(|v| v.as_object()) else { return "dict".into() };
            let required: Vec<&str> = schema
                .get("required")
                .and_then(|v| v.as_array())
                .map(|r| r.iter().filter_map(|v| v.as_str()).collect())
                .unwrap_or_default();
            let fields: Vec<String> = props
                .iter()
                .map(|(name, sub)| {
                    let mark = if required.contains(&name.as_str()) { "" } else { "?" };
                    format!("{name}{mark}: {}", compact_type(sub, depth + 1))
                })
                .collect();
            format!("{{{}}}", fields.join(", "))
        }
        _ => "any".into(),
    }
}

#[cfg(test)]
mod compact_type_tests {
    use super::*;

    #[test]
    fn nested_schema_renders_as_a_python_like_type() {
        let schema = json!({"type": "array", "items": {"type": "object",
            "properties": {"name": {"type": "string"}, "observations": {"type": "array", "items": {"type": "string"}},
                           "weight": {"type": "number"}},
            "required": ["name", "observations"]}});
        assert!(is_structured(&schema));
        assert_eq!(compact_type(&schema, 0), "list[{name: str, observations: list[str], weight?: float}]");
        assert!(!is_structured(&json!({"type": "array", "items": {"type": "string"}})));
        assert!(!is_structured(&json!({"type": "string"})));
        assert_eq!(compact_type(&json!({"enum": ["a", "b"]}), 0), "\"a\" | \"b\"");
    }
}

#[cfg(test)]
mod policy_load_tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "weave-mcp-policy-load-{}-{}",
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
    fn loads_valid_policy() {
        let path = temp_path("ok.json");
        fs::write(&path, br#"{ "forbid_writes": true, "deny_tools": ["charge"] }"#).unwrap();
        let policy = load_server_policy(&path).unwrap();
        assert_eq!(policy.forbid_writes, Some(true));
        assert_eq!(policy.deny_tools.as_ref().unwrap(), &vec!["charge".to_string()]);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn rejects_bom_unknown_field_empty_and_duplicate_zero_echo() {
        const CANARY: &str = "SUPER_SECRET_CANARY_UNIT_777";
        let path = temp_path("bad.json");

        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(br#"{"forbid_writes":true}"#);
        fs::write(&path, &bytes).unwrap();
        assert!(load_server_policy(&path).unwrap_err().contains("BOM"));

        fs::write(&path, format!(r#"{{ "{CANARY}": true }}"#).as_bytes()).unwrap();
        let err = load_server_policy(&path).unwrap_err();
        assert!(err.contains("unknown field"), "{err}");
        assert!(!err.contains(CANARY), "{err}");

        fs::write(&path, br#"{ "deny_tools": ["  "] }"#).unwrap();
        assert!(load_server_policy(&path).unwrap_err().contains("empty tool"));

        fs::write(
            &path,
            format!(r#"{{ "allow_tools": ["{CANARY}", "{CANARY}"] }}"#).as_bytes(),
        )
        .unwrap();
        let err = load_server_policy(&path).unwrap_err();
        assert!(err.contains("duplicate tool"), "{err}");
        assert!(!err.contains(CANARY), "{err}");

        fs::write(
            &path,
            br#"{ "require_approval_for_effects": ["irreversible", "irreversible"] }"#,
        )
        .unwrap();
        assert!(load_server_policy(&path)
            .unwrap_err()
            .contains("duplicate effect"));

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn escape_cli_error_preserves_newline_escapes_controls() {
        let escaped = escape_cli_error("line1\n\x1b[31mred\x07\nline2");
        assert!(escaped.contains('\n'));
        assert!(!escaped.contains('\u{001b}'));
        assert!(!escaped.contains('\u{0007}'));
        assert!(escaped.contains("\\u{1b}") || escaped.contains("\\x1b") || escaped.contains("\\u{1B}"));
    }
}
