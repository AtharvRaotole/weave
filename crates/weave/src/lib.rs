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
pub use params::{ArgProblem, ArgRef, Param, Params};
pub use parse::echo_last_expression;
pub use limits::{Limits, MAX_DEPTH};
pub use exec::{Engine, RunResult, Session};
pub use speculate::{PredictedCall, Predictor, SpecCache, SpecStats};
pub use tools::{Footprint, IsolatedJob, ToolFn, ToolSpec};
pub use trace::{Trace, TraceEvent};
pub use value::Value;
#[cfg(weave_vt)]
pub use rt::vclock;
