//! SARIF 2.1.0 report builder for `weave check` and `weave gate`.

use std::env;
use std::path::{Component, Path};

use serde_json::{json, Value};
use weave::Diagnostic;

use crate::fsutil::{self, RegularFileError};

pub const RULE_CHECK_DIAGNOSTIC: &str = "weave/check/diagnostic";
pub use weave::{
    RULE_GATE_ALLOW_TOOLS, RULE_GATE_DENY_EFFECT, RULE_GATE_DENY_TOOL, RULE_GATE_FORBID_WRITES,
    RULE_GATE_MAX_CALLS, RULE_GATE_MAX_FAN_OUT, RULE_GATE_MAX_STAGES,
};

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
///
/// Paths are relative when possible, use `/` separators, and each segment is
/// percent-encoded per RFC 3986 (unreserved `A-Za-z0-9-._~` left as-is). Stdin
/// (`-`) becomes the URI-safe token `stdin`.
pub fn artifact_uri(path: &str) -> String {
    if path == "-" {
        return "stdin".into();
    }
    // Treat `\` as a separator even on Unix so Windows-style paths encode cleanly.
    let with_slashes = path.replace('\\', "/");
    let input = Path::new(&with_slashes);
    let relative = if input.is_absolute() {
        env::current_dir()
            .ok()
            .and_then(|cwd| input.strip_prefix(&cwd).ok().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| input.to_path_buf())
    } else {
        input.to_path_buf()
    };
    encode_uri_path(&relative)
}

fn encode_uri_path(path: &Path) -> String {
    let mut parts = Vec::new();
    let mut absolute = false;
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
            Component::Normal(s) => {
                parts.push(percent_encode_segment(&s.to_string_lossy()));
            }
            Component::RootDir => {
                absolute = true;
                parts.clear();
            }
            Component::Prefix(_) => {
                // Drop Windows prefixes (e.g. `C:`); remaining components follow.
                absolute = false;
                parts.clear();
            }
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        percent_encode_segment(&path.to_string_lossy().replace('\\', "/"))
    } else {
        joined
    }
}

/// Percent-encode one path segment per RFC 3986 (unreserved chars unescaped).
fn percent_encode_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(*byte as char);
            }
            _ => {
                out.push('%');
                out.push(hex(*byte >> 4));
                out.push(hex(*byte & 0xf));
            }
        }
    }
    out
}

fn hex(nibble: u8) -> char {
    b"0123456789ABCDEF"[nibble as usize] as char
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
            std::fs::create_dir_all(parent).map_err(|_| {
                // Zero-echo: do not interpolate OS error text (may embed path bytes).
                "--sarif-out parent directory is unwritable".to_string()
            })?;
        }
    }
    match fsutil::write_regular_file(Path::new(path), text.as_bytes()) {
        Ok(()) => Ok(()),
        Err(RegularFileError::Directory) => Err("--sarif-out path is a directory".into()),
        Err(RegularFileError::NotRegular) => Err("--sarif-out path is not a regular file".into()),
        Err(RegularFileError::Unreadable) => {
            Err(format!("--sarif-out path is unwritable: {path}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{artifact_uri, percent_encode_segment};

    #[test]
    fn stdin_is_uri_safe_token() {
        assert_eq!(artifact_uri("-"), "stdin");
        assert!(!artifact_uri("-").contains('<') && !artifact_uri("-").contains('>'));
    }

    #[test]
    fn encodes_spaces_hash_percent_question_and_unicode() {
        assert_eq!(
            artifact_uri("scripts/my script.weave"),
            "scripts/my%20script.weave"
        );
        assert_eq!(artifact_uri("a#b.weave"), "a%23b.weave");
        assert_eq!(artifact_uri("a%20b.weave"), "a%2520b.weave");
        assert_eq!(artifact_uri("a?b.weave"), "a%3Fb.weave");
        assert_eq!(artifact_uri("café.weave"), "caf%C3%A9.weave");
    }

    #[test]
    fn normalizes_backslashes_to_encoded_segments() {
        assert_eq!(artifact_uri("dir\\file.weave"), "dir/file.weave");
        assert_eq!(
            artifact_uri("dir\\my file.weave"),
            "dir/my%20file.weave"
        );
    }

    #[test]
    fn leaves_unreserved_chars_alone() {
        assert_eq!(
            percent_encode_segment("AZaz09-._~"),
            "AZaz09-._~"
        );
        assert_eq!(artifact_uri("ok-file_1.weave"), "ok-file_1.weave");
    }

    #[test]
    fn nested_relative_paths_encode_each_segment() {
        assert_eq!(
            artifact_uri("a b/c#d/%e.weave"),
            "a%20b/c%23d/%25e.weave"
        );
    }
}
