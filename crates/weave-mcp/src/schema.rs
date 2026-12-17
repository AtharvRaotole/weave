//! Formal JSON Schema for `weave_plan` output (`plan.v1`).

use serde_json::{json, Value as Json};

/// Canonical URI for the plan schema resource.
pub const PLAN_SCHEMA_URI: &str = "weave://schemas/plan.v1.json";

/// Raw JSON Schema text embedded from `schemas/plan.v1.json`.
pub const PLAN_SCHEMA_TEXT: &str = include_str!("../schemas/plan.v1.json");

/// Parsed JSON Schema describing `Plan::to_json()` / the final JSON line of
/// `weave_plan` tool text.
pub fn plan_output_schema() -> Json {
    serde_json::from_str(PLAN_SCHEMA_TEXT).expect("plan.v1.json is valid JSON")
}

/// MCP `resources/list` entry for the plan schema.
pub fn plan_schema_resource() -> Json {
    json!({
        "uri": PLAN_SCHEMA_URI,
        "name": "weave_plan output schema",
        "title": "Weave plan v1",
        "description": "JSON Schema for the plan object returned by weave_plan (Engine::plan serde form).",
        "mimeType": "application/schema+json"
    })
}

/// Pull the plan JSON object out of `weave_plan` tool text (rendered summary
/// followed by one JSON line).
pub fn plan_json_from_tool_text(text: &str) -> Result<Json, String> {
    let line = text
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with('{'))
        .ok_or_else(|| "weave_plan text has no JSON plan line".to_string())?;
    serde_json::from_str(line).map_err(|err| format!("plan JSON line: {err}"))
}

/// Lightweight structural check of `value` against `plan_output_schema()`.
/// Covers the subset of JSON Schema features used by `plan.v1.json`
/// (`type`, `properties`, `required`, `additionalProperties`, `items`,
/// `enum`, `const`, `oneOf`, `anyOf`, `$ref` into `#/$defs/...`, `minimum`).
pub fn validate_plan_json(value: &Json) -> Result<(), String> {
    let schema = plan_output_schema();
    validate(&schema, value, &schema, "$")
}

fn validate(root: &Json, value: &Json, schema: &Json, path: &str) -> Result<(), String> {
    if let Some(reference) = schema.get("$ref").and_then(Json::as_str) {
        let resolved = resolve_ref(root, reference)?;
        return validate(root, value, resolved, path);
    }
    if let Some(options) = schema.get("oneOf").and_then(Json::as_array) {
        let mut errors = Vec::new();
        for (i, option) in options.iter().enumerate() {
            match validate(root, value, option, &format!("{path}/oneOf/{i}")) {
                Ok(()) => return Ok(()),
                Err(err) => errors.push(err),
            }
        }
        return Err(format!("{path}: matched none of oneOf ({})", errors.join("; ")));
    }
    if let Some(options) = schema.get("anyOf").and_then(Json::as_array) {
        let mut errors = Vec::new();
        for (i, option) in options.iter().enumerate() {
            match validate(root, value, option, &format!("{path}/anyOf/{i}")) {
                Ok(()) => return Ok(()),
                Err(err) => errors.push(err),
            }
        }
        return Err(format!("{path}: matched none of anyOf ({})", errors.join("; ")));
    }
    if let Some(expected) = schema.get("const") {
        if value != expected {
            return Err(format!("{path}: expected const {expected}, got {value}"));
        }
    }
    if let Some(values) = schema.get("enum").and_then(Json::as_array) {
        if !values.iter().any(|item| item == value) {
            return Err(format!("{path}: value {value} not in enum"));
        }
    }
    if let Some(type_name) = schema.get("type").and_then(Json::as_str) {
        if !matches_type(value, type_name) {
            return Err(format!("{path}: expected type {type_name}, got {value}"));
        }
    }
    if let Some(minimum) = schema.get("minimum").and_then(Json::as_i64) {
        if let Some(number) = value.as_i64() {
            if number < minimum {
                return Err(format!("{path}: {number} < minimum {minimum}"));
            }
        }
    }
    if let Some(props) = schema.get("properties").and_then(Json::as_object) {
        let obj = value
            .as_object()
            .ok_or_else(|| format!("{path}: expected object"))?;
        if let Some(required) = schema.get("required").and_then(Json::as_array) {
            for key in required {
                let key = key.as_str().ok_or_else(|| format!("{path}: required entry must be a string"))?;
                if !obj.contains_key(key) {
                    return Err(format!("{path}: missing required property `{key}`"));
                }
            }
        }
        if schema.get("additionalProperties") == Some(&Json::Bool(false)) {
            for key in obj.keys() {
                if !props.contains_key(key) {
                    return Err(format!("{path}: unexpected property `{key}`"));
                }
            }
        }
        for (key, sub) in props {
            if let Some(child) = obj.get(key) {
                validate(root, child, sub, &format!("{path}.{key}"))?;
            }
        }
    }
    if let Some(items) = schema.get("items") {
        let array = value
            .as_array()
            .ok_or_else(|| format!("{path}: expected array"))?;
        for (i, child) in array.iter().enumerate() {
            validate(root, child, items, &format!("{path}[{i}]"))?;
        }
    }
    Ok(())
}

fn resolve_ref<'a>(root: &'a Json, reference: &str) -> Result<&'a Json, String> {
    let path = reference
        .strip_prefix("#/")
        .ok_or_else(|| format!("unsupported $ref `{reference}`"))?;
    let mut cur = root;
    for part in path.split('/') {
        cur = cur
            .get(part)
            .ok_or_else(|| format!("$ref `{reference}` not found"))?;
    }
    Ok(cur)
}

fn matches_type(value: &Json, type_name: &str) -> bool {
    match type_name {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "number" => value.as_f64().is_some(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_document_is_self_consistent() {
        let schema = plan_output_schema();
        assert_eq!(schema["$id"], PLAN_SCHEMA_URI);
        assert_eq!(schema["title"], "Weave plan v1");
        assert!(schema["$defs"]["plannedCall"].is_object());
    }
}
