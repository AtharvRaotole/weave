//! Fail-closed static pre-execution policy evaluation.
//!
//! Shared by `weave-cli` (`weave gate`) and `weave-mcp` (`--policy`, `weave_gate`)
//! so there is a single implementation for parsing, validation, `plan_hash`, and
//! evaluation. Mirrors `sdk/typescript/src/policy.ts` and the Python
//! `plan_hash` surface used by approval receipts.

use serde::Deserialize;

use crate::effect::Effect;
use crate::plan::{Plan, PlannedCall, PlannedFootprint};
use crate::plan_hash::{plan_hash, plan_v1_json};
use crate::receipt::{
    check_receipt_max_ttl, receipt_now_utc, verify_receipt, ApprovalReceipt, ReceiptError,
};

/// SARIF / structured rule ids for gate violations.
pub const RULE_GATE_FORBID_WRITES: &str = "weave/gate/forbid-writes";
pub const RULE_GATE_DENY_EFFECT: &str = "weave/gate/deny-effect";
pub const RULE_GATE_DENY_TOOL: &str = "weave/gate/deny-tool";
pub const RULE_GATE_ALLOW_TOOLS: &str = "weave/gate/allow-tools";
pub const RULE_GATE_MAX_CALLS: &str = "weave/gate/max-calls";
pub const RULE_GATE_MAX_WRITES: &str = "weave/gate/max-writes";
pub const RULE_GATE_RUNTIME_WRITE_TARGET: &str = "weave/gate/runtime-write-target";
pub const RULE_GATE_MAX_FAN_OUT: &str = "weave/gate/max-fan-out";
pub const RULE_GATE_MAX_STAGES: &str = "weave/gate/max-stages";
pub const RULE_GATE_REQUIRE_APPROVAL: &str = "weave/gate/require-approval";

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// Optional stable policy identifier. When set, verified receipts must
    /// carry the same `policy_id` (fail closed on omit/mismatch).
    pub policy_id: Option<String>,
    pub forbid_writes: Option<bool>,
    pub deny_effects: Option<Vec<String>>,
    pub deny_tools: Option<Vec<String>>,
    pub allow_tools: Option<Vec<String>>,
    pub max_calls: Option<u64>,
    pub max_writes: Option<u64>,
    pub max_fan_out: Option<u64>,
    pub max_stages: Option<usize>,
    /// When false or absent, a write whose target is only known at run time
    /// is denied. Set true to permit those writes.
    pub allow_runtime_write_targets: Option<bool>,
    /// When a plan includes any tool with one of these effects, a valid
    /// HMAC `ApprovalReceipt` is required. Receipts never override hard denials.
    pub require_approval_for_effects: Option<Vec<String>>,
}

/// Optional HMAC secret + receipt supplied alongside a plan evaluation.
#[derive(Clone, Debug, Default)]
pub struct ApprovalInput<'a> {
    pub secret: Option<&'a [u8]>,
    pub receipt: Option<&'a ApprovalReceipt>,
    /// When set (`>= 1`), receipts must include `expires_at` within this TTL.
    pub max_ttl_secs: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    pub rule_id: &'static str,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct GateResult {
    pub allowed: bool,
    pub plan_hash: String,
    pub violations: Vec<Violation>,
    pub plan: serde_json::Value,
    /// Approver from a verified receipt that satisfied `require_approval_for_effects`.
    /// Never contains the HMAC secret or signature.
    pub approved_by: Option<String>,
    /// True when an approval receipt was HMAC-verified for this evaluation
    /// (even if `approver` was omitted). Used for single-use ledger consumption.
    pub receipt_verified: bool,
}

const KNOWN_EFFECTS: &[&str] = &["pure", "read", "reversible", "irreversible"];

/// Parse and validate a policy JSON document (fail-closed on typos / unknown effects).
pub fn parse_policy(text: &str) -> Result<Policy, String> {
    let policy: Policy =
        serde_json::from_str(text).map_err(|err| format!("invalid policy JSON: {err}"))?;
    validate_policy(&policy)?;
    Ok(policy)
}

/// Parse and validate a policy from a JSON value (e.g. MCP `arguments.policy`).
pub fn parse_policy_value(value: &serde_json::Value) -> Result<Policy, String> {
    let policy: Policy = serde_json::from_value(value.clone())
        .map_err(|err| format!("invalid policy JSON: {err}"))?;
    validate_policy(&policy)?;
    Ok(policy)
}

/// Load a policy file from disk. Missing / unreadable / malformed → error.
pub fn load_policy_file(path: &std::path::Path) -> Result<Policy, String> {
    let text = std::fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))?;
    parse_policy(&text)
}

fn validate_effect_list(field: &str, effects: &[String]) -> Result<(), String> {
    for effect in effects {
        if !KNOWN_EFFECTS.contains(&effect.as_str()) {
            return Err(format!(
                "unknown {field} entry `{effect}`; use pure, read, reversible, or irreversible"
            ));
        }
    }
    Ok(())
}

fn validate_policy(policy: &Policy) -> Result<(), String> {
    if let Some(id) = &policy.policy_id {
        if id.trim().is_empty() {
            return Err("policy_id must not be empty or whitespace-only".into());
        }
    }
    if let Some(effects) = &policy.deny_effects {
        validate_effect_list("deny_effects", effects)?;
    }
    if let Some(effects) = &policy.require_approval_for_effects {
        validate_effect_list("require_approval_for_effects", effects)?;
    }
    Ok(())
}

fn violation(rule_id: &'static str, message: impl Into<String>) -> Violation {
    Violation {
        rule_id,
        message: message.into(),
    }
}

/// Evaluate one policy against a static plan (no approval receipt).
pub fn evaluate(plan: &Plan, policy: &Policy) -> Result<GateResult, String> {
    evaluate_with_approval(plan, policy, &ApprovalInput::default())
}

/// Evaluate a policy, optionally verifying an [`ApprovalReceipt`] for
/// `require_approval_for_effects`. A valid receipt never clears hard denials
/// (`forbid_writes`, `deny_effects`, `deny_tools`, `allow_tools`, bounds).
pub fn evaluate_with_approval(
    plan: &Plan,
    policy: &Policy,
    approval: &ApprovalInput<'_>,
) -> Result<GateResult, String> {
    let plan_json = plan_v1_json(plan)?;
    let digest = plan_hash(plan)?;
    let mut violations = Vec::new();

    if policy.forbid_writes == Some(true) && plan.may_write {
        violations.push(violation(
            RULE_GATE_FORBID_WRITES,
            "plan may_write is true (writes forbidden)",
        ));
    }

    if plan.runtime_write_targets && policy.allow_runtime_write_targets != Some(true) {
        violations.push(violation(
            RULE_GATE_RUNTIME_WRITE_TARGET,
            "plan has a write whose target is only known at run time",
        ));
    }

    if let Some(denied) = &policy.deny_effects {
        if !denied.is_empty() {
            let denied_set: std::collections::BTreeSet<&str> =
                denied.iter().map(String::as_str).collect();
            if denied_set.contains(plan.max_effect) {
                violations.push(violation(
                    RULE_GATE_DENY_EFFECT,
                    format!("max_effect `{}` is denied", plan.max_effect),
                ));
            }
            for call in &plan.calls {
                if denied_set.contains(call.effect) {
                    violations.push(violation(
                        RULE_GATE_DENY_EFFECT,
                        format!(
                            "call #{} tool `{}` has denied effect `{}`",
                            call.id, call.tool, call.effect
                        ),
                    ));
                }
            }
        }
    }

    if let Some(denied) = &policy.deny_tools {
        if !denied.is_empty() {
            let denied_set: std::collections::BTreeSet<&str> =
                denied.iter().map(String::as_str).collect();
            for call in &plan.calls {
                if denied_set.contains(call.tool.as_str()) {
                    violations.push(violation(
                        RULE_GATE_DENY_TOOL,
                        format!("tool `{}` is denied", call.tool),
                    ));
                }
            }
        }
    }

    if let Some(allowed) = &policy.allow_tools {
        let allowed_set: std::collections::BTreeSet<&str> =
            allowed.iter().map(String::as_str).collect();
        for call in &plan.calls {
            if !allowed_set.contains(call.tool.as_str()) {
                violations.push(violation(
                    RULE_GATE_ALLOW_TOOLS,
                    format!("tool `{}` is not in the allow-list", call.tool),
                ));
            }
        }
    }

    if let Some(limit) = policy.max_calls {
        match plan.max_calls {
            None => violations.push(violation(
                RULE_GATE_MAX_CALLS,
                "plan call count is unbounded",
            )),
            Some(max) if max > limit => {
                violations.push(violation(
                    RULE_GATE_MAX_CALLS,
                    format!("plan may perform up to {max} calls (limit {limit})"),
                ));
            }
            Some(_) if plan.min_calls > limit => {
                violations.push(violation(
                    RULE_GATE_MAX_CALLS,
                    format!(
                        "plan requires at least {} calls (limit {limit})",
                        plan.min_calls
                    ),
                ));
            }
            _ => {}
        }
    }

    if let Some(limit) = policy.max_writes {
        let mut total = Some(0u64);
        for call in &plan.calls {
            if call.effect == "reversible" || call.effect == "irreversible" {
                total = match (total, call.max_count) {
                    (Some(sum), Some(count)) => sum.checked_add(count),
                    _ => None,
                };
            }
        }
        match total {
            None => violations.push(violation(
                RULE_GATE_MAX_WRITES,
                "plan write count is unbounded",
            )),
            Some(max) if max > limit => violations.push(violation(
                RULE_GATE_MAX_WRITES,
                format!("plan may perform up to {max} writes (limit {limit})"),
            )),
            _ => {}
        }
    }

    if let Some(limit) = policy.max_fan_out {
        for call in &plan.calls {
            match call.max_count {
                None => violations.push(violation(
                    RULE_GATE_MAX_FAN_OUT,
                    format!("tool `{}` fan-out is unbounded", call.tool),
                )),
                Some(max) if max > limit => violations.push(violation(
                    RULE_GATE_MAX_FAN_OUT,
                    format!(
                        "call #{} tool `{}` fan-out {max} exceeds limit {limit}",
                        call.id, call.tool
                    ),
                )),
                _ => {}
            }
        }
    }

    if let Some(limit) = policy.max_stages {
        match plan.stages {
            None => violations.push(violation(
                RULE_GATE_MAX_STAGES,
                "plan stage depth is unbounded",
            )),
            Some(stages) if stages > limit => {
                violations.push(violation(
                    RULE_GATE_MAX_STAGES,
                    format!("plan has {stages} stages (limit {limit})"),
                ));
            }
            _ => {}
        }
    }

    // Approval is evaluated after hard denials. A valid receipt never clears them.
    let mut approved_by = None;
    let mut receipt_verified = false;
    if needs_approval(plan, policy) {
        match satisfy_approval(plan, policy, &digest, approval) {
            Ok(who) => {
                approved_by = who;
                receipt_verified = true;
            }
            Err(message) => {
                violations.push(violation(RULE_GATE_REQUIRE_APPROVAL, message));
            }
        }
    }

    Ok(GateResult {
        allowed: violations.is_empty(),
        plan_hash: digest,
        violations,
        plan: plan_json,
        approved_by,
        receipt_verified,
    })
}

fn needs_approval(plan: &Plan, policy: &Policy) -> bool {
    let Some(required) = &policy.require_approval_for_effects else {
        return false;
    };
    if required.is_empty() {
        return false;
    }
    let required: std::collections::BTreeSet<&str> = required.iter().map(String::as_str).collect();
    plan.calls.iter().any(|call| required.contains(call.effect))
}

fn satisfy_approval(
    plan: &Plan,
    policy: &Policy,
    plan_hash_value: &str,
    approval: &ApprovalInput<'_>,
) -> Result<Option<String>, String> {
    let Some(receipt) = approval.receipt else {
        return Err("plan requires an approval receipt for one or more effects".into());
    };
    match verify_receipt(receipt, plan_hash_value, approval.secret) {
        Ok(()) => {}
        Err(ReceiptError::MissingSecret) | Err(ReceiptError::EmptySecret) => {
            return Err(
                "plan requires approval but no verification secret is configured".into(),
            );
        }
        Err(err) => return Err(err.to_string()),
    }

    if let Some(max_ttl) = approval.max_ttl_secs {
        if let Err(err) = check_receipt_max_ttl(receipt, max_ttl, &receipt_now_utc()) {
            return Err(err.to_string());
        }
    }

    // Policy binding: when the active policy sets policy_id, the receipt must match.
    if let Some(expected) = &policy.policy_id {
        match receipt.policy_id.as_deref() {
            Some(id) if id == expected.as_str() => {}
            _ => return Err(ReceiptError::PolicyIdMismatch.to_string()),
        }
    }

    // Non-empty allowed_writes: every reversible/irreversible call must be listed.
    // Empty allowed_writes preserves backward compatibility (no extra restriction).
    if !receipt.allowed_writes.is_empty() {
        let allowed: std::collections::BTreeSet<&str> =
            receipt.allowed_writes.iter().map(String::as_str).collect();
        for call in &plan.calls {
            if (call.effect == "reversible" || call.effect == "irreversible")
                && !allowed.contains(call.tool.as_str())
            {
                return Err(ReceiptError::WriteNotAllowed(call.tool.clone()).to_string());
            }
        }
    }

    Ok(receipt.approver.clone())
}

/// Build the static plan for a single direct MCP `tools/call` (one invocation).
///
/// Used so server `--policy` applies the same `forbid_writes` / `deny_effects` /
/// `deny_tools` / `allow_tools` / `max_calls` / `max_fan_out` / `max_stages`
/// rules to proxied upstream (and scripted) tools as to `weave_run` scripts.
pub fn single_call_plan(tool_name: &str, effect: Effect) -> Plan {
    let may_write = effect >= Effect::Reversible;
    Plan {
        calls: vec![PlannedCall {
            id: 0,
            line: 1,
            col: 0,
            tool: tool_name.to_string(),
            effect: effect.as_str(),
            min_count: 1,
            max_count: Some(1),
            args: Vec::new(),
            data_from: Vec::new(),
            control_from: Vec::new(),
            reads: PlannedFootprint::Names { names: Vec::new() },
            writes: if may_write {
                Some(PlannedFootprint::All)
            } else {
                None
            },
            stage: Some(1),
            runtime_target: false,
            compensate: None,
        }],
        min_calls: 1,
        max_calls: Some(1),
        stages: Some(1),
        max_effect: effect.as_str(),
        may_write,
        runtime_write_targets: false,
        uncompensated_writes: if may_write {
            vec![tool_name.to_string()]
        } else {
            Vec::new()
        },
    }
}

/// Evaluate a direct MCP `tools/call` against a policy (same rules as a plan).
pub fn evaluate_direct_call(
    tool_name: &str,
    effect: Effect,
    policy: &Policy,
) -> Result<GateResult, String> {
    evaluate_direct_call_with_approval(tool_name, effect, policy, &ApprovalInput::default())
}

/// Direct-call evaluation with an optional approval receipt.
pub fn evaluate_direct_call_with_approval(
    tool_name: &str,
    effect: Effect,
    policy: &Policy,
    approval: &ApprovalInput<'_>,
) -> Result<GateResult, String> {
    evaluate_with_approval(&single_call_plan(tool_name, effect), policy, approval)
}

impl Policy {
    /// Fail-closed check for a direct MCP tool invocation.
    pub fn evaluate_direct_call(
        &self,
        tool_name: &str,
        effect: Effect,
    ) -> Result<GateResult, String> {
        evaluate_direct_call(tool_name, effect, self)
    }

    /// Whether this policy lists any effects that require an approval receipt.
    pub fn requires_approval_secret(&self) -> bool {
        self.require_approval_for_effects
            .as_ref()
            .is_some_and(|effects| !effects.is_empty())
    }
}

/// Evaluate zero or more policies; an empty list is treated as an empty policy
/// (always allowed). Violations from every policy are merged; `allowed` is true
/// only when every policy allows. Used so an inline MCP policy cannot weaken a
/// server `--policy`.
pub fn evaluate_all(plan: &Plan, policies: &[&Policy]) -> Result<GateResult, String> {
    evaluate_all_with_approval(plan, policies, &ApprovalInput::default())
}

/// Like [`evaluate_all`], verifying a shared approval receipt against every policy.
pub fn evaluate_all_with_approval(
    plan: &Plan,
    policies: &[&Policy],
    approval: &ApprovalInput<'_>,
) -> Result<GateResult, String> {
    if policies.is_empty() {
        return evaluate_with_approval(plan, &Policy::default(), approval);
    }
    let mut combined = evaluate_with_approval(plan, policies[0], approval)?;
    for policy in &policies[1..] {
        let next = evaluate_with_approval(plan, policy, approval)?;
        combined.allowed = combined.allowed && next.allowed;
        combined.violations.extend(next.violations);
        if combined.approved_by.is_none() {
            combined.approved_by = next.approved_by;
        }
        combined.receipt_verified = combined.receipt_verified || next.receipt_verified;
    }
    Ok(combined)
}

/// JSON object matching CLI / MCP gate payloads.
pub fn result_json(result: &GateResult) -> serde_json::Value {
    let messages: Vec<&str> = result.violations.iter().map(|v| v.message.as_str()).collect();
    let mut value = serde_json::json!({
        "allowed": result.allowed,
        "plan_hash": result.plan_hash,
        "violations": messages,
        "plan": result.plan,
    });
    if let Some(approver) = &result.approved_by {
        value["approved_by"] = serde_json::Value::String(approver.clone());
    }
    value
}

pub fn render_human(result: &GateResult) -> String {
    if result.allowed {
        format!("allowed\nplan_hash {}\n", result.plan_hash)
    } else {
        let mut out = format!("denied\nplan_hash {}\n", result.plan_hash);
        for violation in &result.violations {
            out.push_str("violation: ");
            out.push_str(&violation.message);
            out.push('\n');
        }
        out
    }
}

pub fn render_json(result: &GateResult) -> Result<String, String> {
    serde_json::to_string_pretty(&result_json(result)).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Effect, Engine, ToolSpec};

    fn plan_for(source: &str, tool: &str, effect: Effect) -> Plan {
        let mut engine = Engine::new();
        engine.register(tool, ToolSpec::effect(effect), |args, _| {
            Ok(args.first().cloned().unwrap_or(crate::Value::Null))
        });
        engine.plan(source).unwrap()
    }

    #[test]
    fn deny_unknown_fields_and_effects() {
        assert!(parse_policy(r#"{ "forbid_write": true }"#)
            .unwrap_err()
            .contains("invalid policy JSON"));
        assert!(parse_policy(r#"{ "deny_effects": ["ireversible"] }"#)
            .unwrap_err()
            .contains("unknown deny_effects"));
    }

    #[test]
    fn forbid_writes_and_unbounded_max_calls() {
        let write = plan_for("close(\"T-1\")\n", "close", Effect::Irreversible);
        let denied = evaluate(&write, &parse_policy(r#"{ "forbid_writes": true }"#).unwrap()).unwrap();
        assert!(!denied.allowed);

        let unbounded = plan_for(
            "xs = [\"a\"]\nfor x in xs:\n    get(x)\n    xs.append(x)\n",
            "get",
            Effect::Read,
        );
        assert!(unbounded.max_calls.is_none());
        let denied = evaluate(
            &unbounded,
            &parse_policy(r#"{ "max_calls": 100 }"#).unwrap(),
        )
        .unwrap();
        assert!(!denied.allowed);
        assert!(denied
            .violations
            .iter()
            .any(|v| v.message.contains("unbounded")));
    }

    #[test]
    fn evaluate_all_does_not_let_weaker_policy_bypass() {
        let write = plan_for("close(\"T-1\")\n", "close", Effect::Irreversible);
        let server = parse_policy(r#"{ "forbid_writes": true }"#).unwrap();
        let inline = parse_policy(r#"{}"#).unwrap();
        let result = evaluate_all(&write, &[&server, &inline]).unwrap();
        assert!(!result.allowed);
    }

    #[test]
    fn empty_allow_tools_denies_every_tool() {
        let read = plan_for("weather(\"x\")\n", "weather", Effect::Read);
        let policy = parse_policy(r#"{ "allow_tools": [] }"#).unwrap();
        let result = evaluate(&read, &policy).unwrap();
        assert!(!result.allowed);
        assert!(result
            .violations
            .iter()
            .any(|v| v.message.contains("allow-list")));
    }

    #[test]
    fn direct_call_honors_forbid_deny_allow_and_zero_bounds() {
        let policy = parse_policy(r#"{ "forbid_writes": true }"#).unwrap();
        assert!(!evaluate_direct_call("close", Effect::Irreversible, &policy)
            .unwrap()
            .allowed);
        assert!(evaluate_direct_call("weather", Effect::Read, &policy)
            .unwrap()
            .allowed);

        let deny_effect = parse_policy(r#"{ "deny_effects": ["irreversible"] }"#).unwrap();
        assert!(!deny_effect
            .evaluate_direct_call("charge", Effect::Irreversible)
            .unwrap()
            .allowed);

        let deny_tool = parse_policy(r#"{ "deny_tools": ["charge"] }"#).unwrap();
        assert!(!evaluate_direct_call("charge", Effect::Irreversible, &deny_tool)
            .unwrap()
            .allowed);

        let allow = parse_policy(r#"{ "allow_tools": ["weather"] }"#).unwrap();
        assert!(!evaluate_direct_call("charge", Effect::Read, &allow)
            .unwrap()
            .allowed);
        assert!(evaluate_direct_call("weather", Effect::Read, &allow)
            .unwrap()
            .allowed);

        for field in ["max_calls", "max_fan_out", "max_stages"] {
            let policy = parse_policy(&format!(r#"{{ "{field}": 0 }}"#)).unwrap();
            assert!(
                !evaluate_direct_call("weather", Effect::Read, &policy)
                    .unwrap()
                    .allowed,
                "{field}"
            );
        }
    }

    #[test]
    fn require_approval_for_effects_validated_and_satisfied_by_receipt() {
        assert!(parse_policy(r#"{ "require_approval_for_effects": ["ireversible"] }"#)
            .unwrap_err()
            .contains("unknown require_approval_for_effects"));

        let write = plan_for("close(\"T-1\")\n", "close", Effect::Irreversible);
        let policy =
            parse_policy(r#"{ "require_approval_for_effects": ["irreversible"] }"#).unwrap();
        let denied = evaluate(&write, &policy).unwrap();
        assert!(!denied.allowed);
        assert!(denied
            .violations
            .iter()
            .any(|v| v.rule_id == RULE_GATE_REQUIRE_APPROVAL));

        let digest = crate::plan_hash(&write).unwrap();
        let secret = b"test-secret";
        let mut receipt = crate::ApprovalReceipt {
            plan_hash: digest.clone(),
            approved_at: "2024-06-01T00:00:00Z".into(),
            approver: Some("alice".into()),
            policy_id: Some("ci".into()),
            allowed_writes: vec!["close".into()],
            signature: None,
            expires_at: Some("2099-01-01T00:00:00Z".into()),
        };
        receipt.sign(secret).unwrap();
        let allowed = evaluate_with_approval(
            &write,
            &policy,
            &ApprovalInput {
                secret: Some(secret),
                receipt: Some(&receipt),
                max_ttl_secs: None,
            },
        )
        .unwrap();
        assert!(allowed.allowed);
        assert_eq!(allowed.approved_by.as_deref(), Some("alice"));

        // Receipt never overrides forbid_writes.
        let hard = parse_policy(
            r#"{ "forbid_writes": true, "require_approval_for_effects": ["irreversible"] }"#,
        )
        .unwrap();
        let still_denied = evaluate_with_approval(
            &write,
            &hard,
            &ApprovalInput {
                secret: Some(secret),
                receipt: Some(&receipt),
                max_ttl_secs: None,
            },
        )
        .unwrap();
        assert!(!still_denied.allowed);
        assert!(still_denied
            .violations
            .iter()
            .any(|v| v.rule_id == RULE_GATE_FORBID_WRITES));
    }

    #[test]
    fn policy_id_rejects_empty_and_binds_receipt() {
        assert!(parse_policy(r#"{ "policy_id": "" }"#)
            .unwrap_err()
            .contains("policy_id"));
        assert!(parse_policy(r#"{ "policy_id": "   " }"#)
            .unwrap_err()
            .contains("policy_id"));

        let write = plan_for("close(\"T-1\")\n", "close", Effect::Irreversible);
        let policy = parse_policy(
            r#"{ "policy_id": "payments-v1", "require_approval_for_effects": ["irreversible"] }"#,
        )
        .unwrap();
        let digest = crate::plan_hash(&write).unwrap();
        let secret = b"test-secret";

        let mut matching = crate::ApprovalReceipt {
            plan_hash: digest.clone(),
            approved_at: "2024-06-01T00:00:00Z".into(),
            approver: Some("alice".into()),
            policy_id: Some("payments-v1".into()),
            allowed_writes: vec![],
            signature: None,
            expires_at: Some("2099-01-01T00:00:00Z".into()),
        };
        matching.sign(secret).unwrap();
        assert!(evaluate_with_approval(
            &write,
            &policy,
            &ApprovalInput {
                secret: Some(secret),
                receipt: Some(&matching),
                max_ttl_secs: None,
            },
        )
        .unwrap()
        .allowed);

        let mut wrong = matching.clone();
        wrong.policy_id = Some("other".into());
        wrong.sign(secret).unwrap();
        let denied = evaluate_with_approval(
            &write,
            &policy,
            &ApprovalInput {
                secret: Some(secret),
                receipt: Some(&wrong),
                max_ttl_secs: None,
            },
        )
        .unwrap();
        assert!(!denied.allowed);
        assert!(denied
            .violations
            .iter()
            .any(|v| v.message.contains("policy_id")));

        let mut omitted = matching.clone();
        omitted.policy_id = None;
        omitted.sign(secret).unwrap();
        let denied = evaluate_with_approval(
            &write,
            &policy,
            &ApprovalInput {
                secret: Some(secret),
                receipt: Some(&omitted),
                max_ttl_secs: None,
            },
        )
        .unwrap();
        assert!(!denied.allowed);
    }

    #[test]
    fn allowed_writes_enforced_when_non_empty() {
        let write = plan_for("close(\"T-1\")\n", "close", Effect::Irreversible);
        let policy =
            parse_policy(r#"{ "require_approval_for_effects": ["irreversible"] }"#).unwrap();
        let digest = crate::plan_hash(&write).unwrap();
        let secret = b"test-secret";

        let mut listed = crate::ApprovalReceipt {
            plan_hash: digest.clone(),
            approved_at: "2024-06-01T00:00:00Z".into(),
            approver: Some("alice".into()),
            policy_id: None,
            allowed_writes: vec!["close".into()],
            signature: None,
            expires_at: Some("2099-01-01T00:00:00Z".into()),
        };
        listed.sign(secret).unwrap();
        assert!(evaluate_with_approval(
            &write,
            &policy,
            &ApprovalInput {
                secret: Some(secret),
                receipt: Some(&listed),
                max_ttl_secs: None,
            },
        )
        .unwrap()
        .allowed);

        let mut other = listed.clone();
        other.allowed_writes = vec!["send_email".into()];
        other.sign(secret).unwrap();
        let denied = evaluate_with_approval(
            &write,
            &policy,
            &ApprovalInput {
                secret: Some(secret),
                receipt: Some(&other),
                max_ttl_secs: None,
            },
        )
        .unwrap();
        assert!(!denied.allowed);
        assert!(denied
            .violations
            .iter()
            .any(|v| v.message.contains("allowed_writes")));

        // Empty allowed_writes remains backward-compatible (no extra restriction).
        let mut empty = listed.clone();
        empty.allowed_writes = vec![];
        empty.sign(secret).unwrap();
        assert!(evaluate_with_approval(
            &write,
            &policy,
            &ApprovalInput {
                secret: Some(secret),
                receipt: Some(&empty),
                max_ttl_secs: None,
            },
        )
        .unwrap()
        .allowed);
    }

    #[test]
    fn max_ttl_secs_rejects_missing_or_too_long_expires_at() {
        let write = plan_for("close(\"T-1\")\n", "close", Effect::Irreversible);
        let policy =
            parse_policy(r#"{ "require_approval_for_effects": ["irreversible"] }"#).unwrap();
        let digest = crate::plan_hash(&write).unwrap();
        let secret = b"test-secret";
        let mut receipt = crate::ApprovalReceipt {
            plan_hash: digest,
            approved_at: "2024-06-01T00:00:00Z".into(),
            approver: Some("alice".into()),
            policy_id: None,
            allowed_writes: vec![],
            signature: None,
            expires_at: None,
        };
        receipt.sign(secret).unwrap();
        let denied = evaluate_with_approval(
            &write,
            &policy,
            &ApprovalInput {
                secret: Some(secret),
                receipt: Some(&receipt),
                max_ttl_secs: Some(3600),
            },
        )
        .unwrap();
        assert!(!denied.allowed);
        assert!(denied
            .violations
            .iter()
            .any(|v| v.message.contains("expires_at") || v.message.contains("max TTL")));
    }
}
