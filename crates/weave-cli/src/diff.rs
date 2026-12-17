//! Deterministic comparator for two Weave [`Trace`] JSON files.

use std::path::Path;

use serde_json::Value as Json;
use weave::Trace;

use crate::fsutil::{self, BoundedReadError};
use crate::source::MAX_SCRIPT_BYTES;

#[derive(Clone, Debug, Default)]
pub struct TraceDiff {
    pub identical: bool,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changes: Vec<String>,
}

pub fn load_trace(path: &str) -> Result<Trace, String> {
    let bytes = fsutil::read_regular_file_bounded(Path::new(path), MAX_SCRIPT_BYTES).map_err(
        |err| match err {
            BoundedReadError::Directory => format!("{path}: trace path is a directory"),
            BoundedReadError::NotRegular => format!("{path}: trace path is not a regular file"),
            BoundedReadError::Unreadable => format!("{path}: trace file is unreadable"),
            BoundedReadError::TooLarge => {
                format!("{path}: trace exceeds {MAX_SCRIPT_BYTES} byte limit")
            }
        },
    )?;
    let text = String::from_utf8(bytes).map_err(|err| format!("{path}: {err}"))?;
    Trace::from_json(&text).map_err(|err| format!("{path}: {err}"))
}

pub fn compare(a: &Trace, b: &Trace) -> TraceDiff {
    let mut diff = TraceDiff::default();
    if a == b {
        diff.identical = true;
        return diff;
    }

    if a.version != b.version {
        diff.changes
            .push(format!("version: {} -> {}", a.version, b.version));
    }
    if a.source != b.source {
        diff.changes.push("source differs".into());
    }
    if a.manifest != b.manifest {
        diff.changes.push("manifest differs".into());
    }

    let len_a = a.events.len();
    let len_b = b.events.len();
    let shared = len_a.min(len_b);
    for i in 0..shared {
        let left = &a.events[i];
        let right = &b.events[i];
        let label = format!("event[{i}] seq={}", left.seq);
        if left.tool != right.tool {
            diff.changes
                .push(format!("{label} tool: {} -> {}", left.tool, right.tool));
        }
        if left.effect != right.effect {
            diff.changes.push(format!(
                "{label} effect: {} -> {}",
                left.effect, right.effect
            ));
        }
        if left.line != right.line {
            diff.changes
                .push(format!("{label} line: {} -> {}", left.line, right.line));
        }
        if left.args != right.args || left.kwargs != right.kwargs {
            diff.changes.push(format!("{label} arguments differ"));
        }
        if left.result != right.result {
            diff.changes.push(format!("{label} result differs"));
        }
        if left.error != right.error {
            let left_status = left.error.as_deref().unwrap_or("ok");
            let right_status = right.error.as_deref().unwrap_or("ok");
            diff.changes.push(format!(
                "{label} status: {left_status} -> {right_status}"
            ));
        }
        if left.seq != right.seq {
            diff.changes
                .push(format!("{label} seq: {} -> {}", left.seq, right.seq));
        }
        if left.invocation != right.invocation {
            diff.changes.push(format!("{label} invocation path differs"));
        }
    }
    for i in shared..len_b {
        let event = &b.events[i];
        diff.added
            .push(format!("event[{i}] seq={} tool={}", event.seq, event.tool));
    }
    for i in shared..len_a {
        let event = &a.events[i];
        diff.removed
            .push(format!("event[{i}] seq={} tool={}", event.seq, event.tool));
    }

    // If nothing was classified but traces still differ, surface a catch-all.
    if !diff.identical
        && diff.added.is_empty()
        && diff.removed.is_empty()
        && diff.changes.is_empty()
    {
        diff.changes.push("traces differ".into());
    }
    diff
}

pub fn render_human(diff: &TraceDiff) -> String {
    if diff.identical {
        return "identical\n".into();
    }
    let mut out = String::from("diverged\n");
    for item in &diff.removed {
        out.push_str("removed: ");
        out.push_str(item);
        out.push('\n');
    }
    for item in &diff.added {
        out.push_str("added: ");
        out.push_str(item);
        out.push('\n');
    }
    for item in &diff.changes {
        out.push_str("changed: ");
        out.push_str(item);
        out.push('\n');
    }
    out
}

pub fn render_json(diff: &TraceDiff) -> Result<String, String> {
    let value = Json::Object(
        [
            ("identical".into(), Json::Bool(diff.identical)),
            (
                "added".into(),
                Json::Array(diff.added.iter().cloned().map(Json::String).collect()),
            ),
            (
                "removed".into(),
                Json::Array(diff.removed.iter().cloned().map(Json::String).collect()),
            ),
            (
                "changes".into(),
                Json::Array(diff.changes.iter().cloned().map(Json::String).collect()),
            ),
        ]
        .into_iter()
        .collect(),
    );
    serde_json::to_string_pretty(&value).map_err(|err| err.to_string())
}
