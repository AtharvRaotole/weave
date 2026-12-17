//! Fail-closed static pre-execution policy evaluation.
//!
//! Shared by `weave-cli` (`weave gate`) and `weave-mcp` (`--policy`, `weave_gate`)
//! so there is a single implementation for parsing, validation, `plan_hash`, and
//! evaluation. Mirrors `sdk/typescript/src/policy.ts` and the Python
//! `plan_hash` surface used by approval receipts.

use serde::Deserialize;

use crate::plan_hash::{plan_hash, plan_v1_json};
use crate::Plan;

/// SARIF / structured rule ids for gate violations.
pub const RULE_GATE_FORBID_WRITES: &str = "weave/gate/forbid-writes";
pub const RULE_GATE_DENY_EFFECT: &str = "weave/gate/deny-effect";
pub const RULE_GATE_DENY_TOOL: &str = "weave/gate/deny-tool";
pub const RULE_GATE_ALLOW_TOOLS: &str = "weave/gate/allow-tools";
pub const RULE_GATE_MAX_CALLS: &str = "weave/gate/max-calls";
pub const RULE_GATE_MAX_FAN_OUT: &str = "weave/gate/max-fan-out";
pub const RULE_GATE_MAX_STAGES: &str = "weave/gate/max-stages";

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub forbid_writes: Option<bool>,
    pub deny_effects: Option<Vec<String>>,
    pub deny_tools: Option<Vec<String>>,
    pub allow_tools: Option<Vec<String>>,
    pub max_calls: Option<u64>,
    pub max_fan_out: Option<u64>,
    pub max_stages: Option<usize>,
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

fn validate_policy(policy: &Policy) -> Result<(), String> {
    if let Some(effects) = &policy.deny_effects {
        for effect in effects {
            if !KNOWN_EFFECTS.contains(&effect.as_str()) {
                return Err(format!(
                    "unknown deny_effects entry `{effect}`; use pure, read, reversible, or irreversible"
                ));
            }
        }
    }
    Ok(())
}

fn violation(rule_id: &'static str, message: impl Into<String>) -> Violation {
    Violation {
        rule_id,
        message: message.into(),
    }
}

/// Evaluate one policy against a static plan.
pub fn evaluate(plan: &Plan, policy: &Policy) -> Result<GateResult, String> {
    let plan_json = plan_v1_json(plan)?;
    let digest = plan_hash(plan)?;
    let mut violations = Vec::new();

    if policy.forbid_writes == Some(true) && plan.may_write {
        violations.push(violation(
            RULE_GATE_FORBID_WRITES,
            "plan may_write is true (writes forbidden)",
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

    Ok(GateResult {
        allowed: violations.is_empty(),
        plan_hash: digest,
        violations,
        plan: plan_json,
    })
}

/// Evaluate zero or more policies; an empty list is treated as an empty policy
/// (always allowed). Violations from every policy are merged; `allowed` is true
/// only when every policy allows. Used so an inline MCP policy cannot weaken a
/// server `--policy`.
pub fn evaluate_all(plan: &Plan, policies: &[&Policy]) -> Result<GateResult, String> {
    if policies.is_empty() {
        return evaluate(plan, &Policy::default());
    }
    let mut combined = evaluate(plan, policies[0])?;
    for policy in &policies[1..] {
        let next = evaluate(plan, policy)?;
        combined.allowed = combined.allowed && next.allowed;
        combined.violations.extend(next.violations);
    }
    Ok(combined)
}

/// JSON object matching CLI / MCP gate payloads.
pub fn result_json(result: &GateResult) -> serde_json::Value {
    let messages: Vec<&str> = result.violations.iter().map(|v| v.message.as_str()).collect();
    serde_json::json!({
        "allowed": result.allowed,
        "plan_hash": result.plan_hash,
        "violations": messages,
        "plan": result.plan,
    })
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
}
