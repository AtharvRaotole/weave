//! CLI wrappers around the shared fail-closed policy evaluator in `weave`.

pub use weave::governance::{
    evaluate_with_approval, parse_policy, render_human, render_json, ApprovalInput,
    ApprovalReceipt, GateResult,
};

use crate::sarif::SarifResult;

pub fn to_sarif_results(uri: &str, result: &GateResult) -> Vec<SarifResult> {
    result
        .violations
        .iter()
        .map(|v| SarifResult {
            rule_id: v.rule_id.to_string(),
            message: v.message.clone(),
            uri: uri.to_string(),
            start_line: None,
            start_column: None,
        })
        .collect()
}
