//! Canonical `plan_hash` matching `python/weave/governance.py`.

use sha2::{Digest, Sha256};

use crate::Plan;

/// SHA-256 hex digest over the normalized static plan payload used by
/// Python `plan_hash` / approval receipts.
pub fn plan_hash(plan: &Plan) -> Result<String, String> {
    let plan_json: serde_json::Value =
        serde_json::from_str(&plan.to_json()).map_err(|err| err.to_string())?;
    plan_hash_json(&plan_json)
}

pub fn plan_hash_json(plan: &serde_json::Value) -> Result<String, String> {
    let calls = plan
        .get("calls")
        .and_then(|v| v.as_array())
        .ok_or("plan.calls must be a list")?;
    let mut rows = Vec::with_capacity(calls.len());
    for call in calls {
        let obj = call
            .as_object()
            .ok_or("plan call must be an object")?;
        rows.push(serde_json::json!({
            "tool": obj.get("tool").cloned().unwrap_or(serde_json::Value::Null),
            "effect": obj.get("effect").cloned().unwrap_or(serde_json::Value::Null),
            "min_count": obj.get("min_count").cloned().unwrap_or(serde_json::Value::Null),
            "max_count": obj.get("max_count").cloned().unwrap_or(serde_json::Value::Null),
            "args": obj.get("args").cloned().unwrap_or(serde_json::Value::Null),
            "writes": obj.get("writes").cloned().unwrap_or(serde_json::Value::Null),
            "line": obj.get("line").cloned().unwrap_or(serde_json::Value::Null),
            "col": obj.get("col").cloned().unwrap_or(serde_json::Value::Null),
            "id": obj.get("id").cloned().unwrap_or(serde_json::Value::Null),
        }));
    }
    let payload = serde_json::json!({
        "calls": rows,
        "may_write": plan.get("may_write").and_then(|v| v.as_bool()).unwrap_or(false),
        "max_effect": plan.get("max_effect").cloned().unwrap_or(serde_json::Value::Null),
        "min_calls": plan.get("min_calls").cloned().unwrap_or(serde_json::Value::Null),
        "max_calls": plan.get("max_calls").cloned().unwrap_or(serde_json::Value::Null),
    });
    let bytes = canonical_json(&payload)?;
    Ok(hex_sha256(&bytes))
}

fn hex_sha256(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Deterministic UTF-8 JSON with sorted object keys, compact separators, and
/// unescaped non-ASCII (Python `json.dumps(..., sort_keys=True, ensure_ascii=False,
/// separators=(",", ":"), allow_nan=False)`).
pub fn canonical_json(value: &serde_json::Value) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    write_canonical(&mut out, value)?;
    Ok(out)
}

fn write_canonical(out: &mut Vec<u8>, value: &serde_json::Value) -> Result<(), String> {
    match value {
        serde_json::Value::Null => out.extend_from_slice(b"null"),
        serde_json::Value::Bool(true) => out.extend_from_slice(b"true"),
        serde_json::Value::Bool(false) => out.extend_from_slice(b"false"),
        serde_json::Value::Number(n) => {
            if n.as_f64().is_some_and(|f| f.is_nan() || f.is_infinite()) {
                return Err("expected JSON data".into());
            }
            out.extend_from_slice(n.to_string().as_bytes());
        }
        serde_json::Value::String(s) => write_string(out, s),
        serde_json::Value::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_canonical(out, item)?;
            }
            out.push(b']');
        }
        serde_json::Value::Object(map) => {
            // serde_json::Map is ordered by insertion; sort for canonical form.
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push(b'{');
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_string(out, key);
                out.push(b':');
                write_canonical(out, &map[*key])?;
            }
            out.push(b'}');
        }
    }
    Ok(())
}

fn write_string(out: &mut Vec<u8>, s: &str) {
    out.push(b'"');
    for ch in s.chars() {
        match ch {
            '"' => out.extend_from_slice(br#"\""#),
            '\\' => out.extend_from_slice(br#"\\"#),
            '\u{08}' => out.extend_from_slice(br#"\b"#),
            '\u{0c}' => out.extend_from_slice(br#"\f"#),
            '\n' => out.extend_from_slice(br#"\n"#),
            '\r' => out.extend_from_slice(br#"\r"#),
            '\t' => out.extend_from_slice(br#"\t"#),
            c if (c as u32) < 0x20 => {
                let esc = format!("\\u{:04x}", c as u32);
                out.extend_from_slice(esc.as_bytes());
            }
            c => {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    out.push(b'"');
}

/// `plan.v1` JSON object produced by [`Plan::to_json`].
pub fn plan_v1_json(plan: &Plan) -> Result<serde_json::Value, String> {
    serde_json::from_str(&plan.to_json()).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_hash_is_stable_for_ascii_plans() {
        let plan = serde_json::json!({
            "calls": [{
                "tool": "weather",
                "effect": "read",
                "min_count": 1,
                "max_count": 1,
                "args": [],
                "writes": null,
                "line": 1,
                "col": 0,
                "id": 0
            }],
            "may_write": false,
            "max_effect": "read",
            "min_calls": 1,
            "max_calls": 1
        });
        let a = plan_hash_json(&plan).unwrap();
        let b = plan_hash_json(&plan).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
    }
}
