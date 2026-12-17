//! Fail-closed static pre-execution policy evaluation (mirrors `sdk/typescript/src/policy.ts`).

use serde::Deserialize;
use weave::Plan;

use crate::plan_hash::{plan_hash, plan_v1_json};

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
pub struct GateResult {
    pub allowed: bool,
    pub plan_hash: String,
    pub violations: Vec<String>,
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

pub fn evaluate(plan: &Plan, policy: &Policy) -> Result<GateResult, String> {
    let plan_json = plan_v1_json(plan)?;
    let digest = plan_hash(plan)?;
    let mut violations = Vec::new();

    if policy.forbid_writes == Some(true) && plan.may_write {
        violations.push("plan may_write is true (writes forbidden)".into());
    }

    if let Some(denied) = &policy.deny_effects {
        if !denied.is_empty() {
            let denied_set: std::collections::BTreeSet<&str> =
                denied.iter().map(String::as_str).collect();
            if denied_set.contains(plan.max_effect) {
                violations.push(format!("max_effect `{}` is denied", plan.max_effect));
            }
            for call in &plan.calls {
                if denied_set.contains(call.effect) {
                    violations.push(format!(
                        "call #{} tool `{}` has denied effect `{}`",
                        call.id, call.tool, call.effect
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
                    violations.push(format!("tool `{}` is denied", call.tool));
                }
            }
        }
    }

    if let Some(allowed) = &policy.allow_tools {
        let allowed_set: std::collections::BTreeSet<&str> =
            allowed.iter().map(String::as_str).collect();
        for call in &plan.calls {
            if !allowed_set.contains(call.tool.as_str()) {
                violations.push(format!("tool `{}` is not in the allow-list", call.tool));
            }
        }
    }

    if let Some(limit) = policy.max_calls {
        match plan.max_calls {
            None => violations.push("plan call count is unbounded".into()),
            Some(max) if max > limit => {
                violations.push(format!(
                    "plan may perform up to {max} calls (limit {limit})"
                ));
            }
            Some(_) if plan.min_calls > limit => {
                violations.push(format!(
                    "plan requires at least {} calls (limit {limit})",
                    plan.min_calls
                ));
            }
            _ => {}
        }
    }

    if let Some(limit) = policy.max_fan_out {
        for call in &plan.calls {
            match call.max_count {
                None => violations.push(format!("tool `{}` fan-out is unbounded", call.tool)),
                Some(max) if max > limit => violations.push(format!(
                    "call #{} tool `{}` fan-out {max} exceeds limit {limit}",
                    call.id, call.tool
                )),
                _ => {}
            }
        }
    }

    if let Some(limit) = policy.max_stages {
        match plan.stages {
            None => violations.push("plan stage depth is unbounded".into()),
            Some(stages) if stages > limit => {
                violations.push(format!("plan has {stages} stages (limit {limit})"));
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
            out.push_str(violation);
            out.push('\n');
        }
        out
    }
}

pub fn render_json(result: &GateResult) -> Result<String, String> {
    let value = serde_json::json!({
        "allowed": result.allowed,
        "plan_hash": result.plan_hash,
        "violations": result.violations,
        "plan": result.plan,
    });
    serde_json::to_string_pretty(&value).map_err(|err| err.to_string())
}
