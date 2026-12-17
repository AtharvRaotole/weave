//! SARIF 2.1.0 report builder for `weave check` and `weave gate`.

use std::env;
use std::path::{Component, Path};

use serde_json::{json, Value};
use weave::Diagnostic;

pub const RULE_CHECK_DIAGNOSTIC: &str = "weave/check/diagnostic";
pub const RULE_GATE_FORBID_WRITES: &str = "weave/gate/forbid-writes";
pub const RULE_GATE_DENY_EFFECT: &str = "weave/gate/deny-effect";
pub const RULE_GATE_DENY_TOOL: &str = "weave/gate/deny-tool";
pub const RULE_GATE_ALLOW_TOOLS: &str = "weave/gate/allow-tools";
pub const RULE_GATE_MAX_CALLS: &str = "weave/gate/max-calls";
pub const RULE_GATE_MAX_FAN_OUT: &str = "weave/gate/max-fan-out";
pub const RULE_GATE_MAX_STAGES: &str = "weave/gate/max-stages";

const ALL_RULES: &[(&str, &str)] = &[
    (RULE_CHECK_DIAGNOSTIC, "Static Weave script diagnostic"),
    (RULE_GATE_FORBID_WRITES, "Plan may perform writes when writes are forbidden"),
    (RULE_GATE_DENY_EFFECT, "Plan uses a denied effect"),
    (RULE_GATE_DENY_TOOL, "Plan uses a denied tool"),
    (RULE_GATE_ALLOW_TOOLS, "Plan uses a tool outside the allow-list"),
    (RULE_GATE_MAX_CALLS, "Plan exceeds max_calls or has unbounded call count"),
    (RULE_GATE_MAX_FAN_OUT, "Plan exceeds max_fan_out or has unbounded fan-out"),
    (RULE_GATE_MAX_STAGES, "Plan exceeds max_stages or has unbounded stage depth"),
];

#[derive(Clone, Debug)]
pub struct SarifResult {
    pub rule_id: String,
    pub message: String,
    pub uri: String,
    pub start_line: Option<usize>,
    pub start_column: Option<usize>,
}

pub fn from_diagnostics(uri: &str, diags: &[Diagnostic]) -> Vec<SarifResult> {
    diags
        .iter()
        .map(|d| {
            let (start_line, start_column) = region_from_diag(d);
            SarifResult {
                rule_id: RULE_CHECK_DIAGNOSTIC.to_string(),
                message: d.to_string(),
                uri: uri.to_string(),
                start_line,
                start_column,
            }
        })
        .collect()
}

fn region_from_diag(d: &Diagnostic) -> (Option<usize>, Option<usize>) {
    if d.line == 0 {
        (None, None)
    } else if d.col == 0 {
        (Some(d.line), None)
    } else {
        (Some(d.line), Some(d.col))
    }
}

/// Normalize a script path for SARIF `artifactLocation.uri`.
pub fn artifact_uri(path: &str) -> String {
    if path == "-" {
        return "<stdin>".into();
    }
    let input = Path::new(path);
    let relative = if input.is_absolute() {
        env::current_dir()
            .ok()
            .and_then(|cwd| input.strip_prefix(&cwd).ok().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| input.to_path_buf())
    } else {
        input.to_path_buf()
    };
    normalize_uri_path(&relative)
}

fn normalize_uri_path(path: &Path) -> String {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.last().is_some_and(|p: &String| p != "..") {
                    parts.pop();
                } else {
                    parts.push("..".to_string());
                }
            }
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::RootDir | Component::Prefix(_) => {
                // Absolute leftovers: keep a leading slash style via join below.
                parts.clear();
                parts.push(String::new());
            }
        }
    }
    if parts.is_empty() {
        path.to_string_lossy().replace('\\', "/")
    } else if parts.len() == 1 && parts[0].is_empty() {
        "/".into()
    } else {
        parts.join("/")
    }
}

pub fn render(results: &[SarifResult]) -> Result<String, String> {
    let rules: Vec<Value> = ALL_RULES
        .iter()
        .map(|(id, desc)| {
            json!({
                "id": id,
                "name": id,
                "shortDescription": { "text": desc },
                "fullDescription": { "text": desc },
            })
        })
        .collect();

    let sarif_results: Vec<Value> = results
        .iter()
        .map(|r| {
            let mut physical = json!({
                "artifactLocation": { "uri": r.uri },
            });
            if let Some(line) = r.start_line {
                let mut region = json!({ "startLine": line });
                if let Some(col) = r.start_column {
                    region["startColumn"] = json!(col);
                }
                physical["region"] = region;
            }
            json!({
                "ruleId": r.rule_id,
                "level": "error",
                "message": { "text": r.message },
                "locations": [{ "physicalLocation": physical }],
            })
        })
        .collect();

    let doc = json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": {
                "driver": {
                    "name": "weave",
                    "version": env!("CARGO_PKG_VERSION"),
                    "informationUri": "https://github.com/AtharvRaotole/weave",
                    "rules": rules,
                }
            },
            "results": sarif_results,
        }]
    });
    serde_json::to_string_pretty(&doc).map_err(|err| err.to_string())
}

pub fn write_sarif_file(path: &str, results: &[SarifResult]) -> Result<(), String> {
    let text = render(results)?;
    if let Some(parent) = Path::new(path).parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("{path}: parent directory: {err}"))?;
        }
    }
    std::fs::write(path, text).map_err(|err| format!("{path}: {err}"))
}
