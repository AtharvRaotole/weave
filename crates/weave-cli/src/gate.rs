//! Fail-closed static pre-execution policy evaluation (mirrors `sdk/typescript/src/policy.ts`).

use serde::Deserialize;
use weave::Plan;

use crate::plan_hash::{plan_hash, plan_v1_json};
use crate::sarif::{
    self, RULE_GATE_ALLOW_TOOLS, RULE_GATE_DENY_EFFECT, RULE_GATE_DENY_TOOL,
    RULE_GATE_FORBID_WRITES, RULE_GATE_MAX_CALLS, RULE_GATE_MAX_FAN_OUT, RULE_GATE_MAX_STAGES,
};

#[derive(Clone, Debug, Default, Deserialize)]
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

#[derive(Clone, Debug)]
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

pub fn parse_policy(text: &str) -> Result<Policy, String> {
    let policy: Policy =
        serde_json::from_str(text).map_err(|err| format!("invalid policy JSON: {err}"))?;
    validate_policy(&policy)?;
    Ok(policy)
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
    let messages: Vec<&str> = result.violations.iter().map(|v| v.message.as_str()).collect();
    let value = serde_json::json!({
        "allowed": result.allowed,
        "plan_hash": result.plan_hash,
        "violations": messages,
        "plan": result.plan,
    });
    serde_json::to_string_pretty(&value).map_err(|err| err.to_string())
}

pub fn to_sarif_results(uri: &str, result: &GateResult) -> Vec<sarif::SarifResult> {
    result
        .violations
        .iter()
        .map(|v| sarif::SarifResult {
            rule_id: v.rule_id.to_string(),
            message: v.message.clone(),
            uri: uri.to_string(),
            start_line: None,
            start_column: None,
        })
        .collect()
}
