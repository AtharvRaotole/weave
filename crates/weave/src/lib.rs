//! Weave runs a Python-like script of tool calls, overlapping independent
//! pure and read calls, and deferring irreversible calls until the program
//! is complete.

#![allow(clippy::too_many_arguments)]

mod analysis;
mod anf;
mod ast;
mod cancel;
mod check;
mod effect;
mod error;
mod exec;
mod limits;
mod params;
mod plan_hash;
mod policy;
mod receipt;
mod rt;
mod parse;
mod plan;
mod returns;
mod speculate;
mod stream;
mod tools;
mod trace;
mod value;

pub use cancel::{CancelSource, CancelToken};
pub use effect::Effect;
pub use error::{Diagnostic, WeaveError};
pub use returns::schema_from_shape;
pub use plan::{ArgSource, Plan, PlannedArg, PlannedCall, PlannedFootprint};
pub use plan_hash::{canonical_json, plan_hash, plan_hash_json, plan_v1_json};
pub use policy::{
    evaluate as evaluate_policy, evaluate_all as evaluate_policies,
    evaluate_all_with_approval as evaluate_policies_with_approval,
    evaluate_direct_call, evaluate_direct_call_with_approval,
    evaluate_with_approval, load_policy_file, parse_policy, parse_policy_value,
    render_human as render_policy_human, render_json as render_policy_json,
    result_json as policy_result_json, single_call_plan, ApprovalInput, GateResult, Policy,
    Violation, RULE_GATE_ALLOW_TOOLS, RULE_GATE_DENY_EFFECT, RULE_GATE_DENY_TOOL,
    RULE_GATE_FORBID_WRITES, RULE_GATE_MAX_CALLS, RULE_GATE_MAX_FAN_OUT, RULE_GATE_MAX_STAGES,
    RULE_GATE_REQUIRE_APPROVAL,
};
pub use receipt::{
    check_receipt_allowed_writes, check_receipt_max_ttl, check_receipt_policy_id,
    constant_time_eq as receipt_constant_time_eq, expires_at_from_ttl_secs, receipt_now_utc,
    receipt_signature_digest, sign_approval_receipt, verify_receipt, verify_receipt_at,
    ApprovalReceipt, ReceiptError, SignApprovalReceipt, MAX_RECEIPT_TTL_SECS,
};
pub use params::{ArgProblem, ArgRef, Param, Params};
pub use parse::echo_last_expression;
pub use limits::{Limits, MAX_DEPTH};
pub use exec::{Engine, RunResult, Session};
pub use speculate::{PredictedCall, Predictor, SpecCache, SpecStats};
pub use tools::{Footprint, IsolatedJob, ToolFn, ToolSpec};
pub use trace::{Trace, TraceEvent};
pub use value::Value;
/// Shared fail-closed policy / plan_hash / receipt / audit-chain helpers
/// (also re-exported at crate root where applicable).
pub mod governance;

pub use governance::{
    compute_audit_entry_hash, compute_audit_entry_hash_value, format_audit_anchor,
    is_audit_chain_hash, next_audit_seq, parse_anchor_object, parse_checkpoint_anchor_bytes,
    parse_head_anchor_bytes, sha256_hex_prefixed, verify_audit_chain_entry,
    verify_audit_chain_value, AuditAnchor, AuditAnchorError, AuditChainError,
    AUDIT_CHAIN_GENESIS_HASH, MAX_CHECKPOINT_ANCHOR_BYTES, MAX_CHECKPOINT_LINE_BYTES,
    MAX_HEAD_ANCHOR_BYTES,
};
#[cfg(weave_vt)]
pub use rt::vclock;
