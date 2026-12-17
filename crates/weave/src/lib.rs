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
pub use plan_hash::{plan_hash, plan_hash_json, plan_v1_json};
pub use policy::{
    evaluate as evaluate_policy, evaluate_all as evaluate_policies,
    evaluate_direct_call, load_policy_file, parse_policy, parse_policy_value,
    render_human as render_policy_human, render_json as render_policy_json,
    result_json as policy_result_json, single_call_plan, GateResult, Policy, Violation,
    RULE_GATE_ALLOW_TOOLS, RULE_GATE_DENY_EFFECT, RULE_GATE_DENY_TOOL, RULE_GATE_FORBID_WRITES,
    RULE_GATE_MAX_CALLS, RULE_GATE_MAX_FAN_OUT, RULE_GATE_MAX_STAGES,
};
pub use params::{ArgProblem, ArgRef, Param, Params};
pub use parse::echo_last_expression;
pub use limits::{Limits, MAX_DEPTH};
pub use exec::{Engine, RunResult, Session};
pub use speculate::{PredictedCall, Predictor, SpecCache, SpecStats};
pub use tools::{Footprint, IsolatedJob, ToolFn, ToolSpec};
pub use trace::{Trace, TraceEvent};
pub use value::Value;
/// Shared fail-closed policy / plan_hash helpers (also re-exported at crate root).
pub mod governance {
    pub use crate::plan_hash::*;
    pub use crate::policy::*;
}
#[cfg(weave_vt)]
pub use rt::vclock;
