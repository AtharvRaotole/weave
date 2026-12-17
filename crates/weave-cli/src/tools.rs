//! Tool declarations from `--tool` flags and `--tools-file` manifests.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::Value as Json;
use weave::{Effect, Engine, Footprint, ToolSpec, Value};

use crate::fsutil::{self, BoundedReadError, MAX_CONFIG_BYTES};

#[derive(Clone, Debug)]
pub struct ToolFlag {
    pub name: String,
    pub effect: Effect,
    pub arity: Option<usize>,
    pub behavior: String,
    pub result: Option<String>,
    pub reads: Option<String>,
    pub writes: Option<String>,
}

pub fn parse_tool(spec: &str) -> Result<ToolFlag, String> {
    let mut name = None;
    let mut effect = Effect::Irreversible;
    let mut arity = None;
    let mut behavior = "echo".to_string();
    let mut result = None;
    let mut reads = None;
    let mut writes = None;
    for part in spec.split(',') {
        let (key, value) = part
            .split_once('=')
            .ok_or_else(|| format!("tool field `{part}` must be key=value"))?;
        match key {
            "name" => name = Some(value.to_string()),
            "effect" => {
                effect = Effect::parse(value)
                    .ok_or_else(|| format!("unknown effect `{value}`"))?;
            }
            "arity" => {
                arity = Some(
                    value
                        .parse::<usize>()
                        .map_err(|_| format!("arity `{value}` is not an integer"))?,
                );
            }
            "behavior" => behavior = value.to_string(),
            "result" => result = Some(value.to_string()),
            "reads" => reads = Some(value.replace(';', ",")),
            "writes" => writes = Some(value.replace(';', ",")),
            other => return Err(format!("unknown tool field `{other}`")),
        }
    }
    let name = name.ok_or("tool spec needs name=")?;
    validate_behavior(&name, &behavior, result.is_some())?;
    Ok(ToolFlag {
        name,
        effect,
        arity,
        behavior,
        result,
        reads,
        writes,
    })
}

fn validate_behavior(name: &str, behavior: &str, has_result: bool) -> Result<(), String> {
    if behavior == "const" && !has_result {
        return Err(format!("tool `{name}` behavior const needs result="));
    }
    if behavior != "echo" && behavior != "const" {
        return Err(format!("unknown behavior `{behavior}`; use echo or const"));
    }
    Ok(())
}

/// Load tools from a JSON array or `{ "tools": [...] }` object.
///
/// Uses the same fail-closed regular-file reader as `--policy` (max 1 MiB) so a
/// FIFO / `/dev/zero` / directory cannot hang or OOM the CLI.
pub fn load_tools_file(path: &str) -> Result<Vec<ToolFlag>, String> {
    let bytes = fsutil::read_regular_file_bounded(Path::new(path), MAX_CONFIG_BYTES).map_err(
        |err| match err {
            BoundedReadError::Directory => format!("{path}: tools-file path is a directory"),
            BoundedReadError::NotRegular => {
                format!("{path}: tools-file path is not a regular file")
            }
            BoundedReadError::Unreadable => format!("{path}: tools-file is unreadable"),
            BoundedReadError::TooLarge => format!("{path}: tools-file exceeds 1 MiB limit"),
        },
    )?;
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Err(format!("{path}: tools-file must not begin with a UTF-8 BOM"));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("{path}: tools-file is not valid UTF-8"))?;
    parse_tools_json(&text).map_err(|err| format!("{path}: {err}"))
}

pub fn parse_tools_json(text: &str) -> Result<Vec<ToolFlag>, String> {
    let value: Json = serde_json::from_str(text).map_err(|err| format!("malformed JSON: {err}"))?;
    let tools = match &value {
        Json::Array(items) => items.as_slice(),
        Json::Object(map) => match map.get("tools") {
            Some(Json::Array(items)) => items.as_slice(),
            Some(_) => return Err("tools must be a JSON array".into()),
            None => return Err("expected a JSON array or an object with a `tools` array".into()),
        },
        _ => return Err("expected a JSON array or an object with a `tools` array".into()),
    };
    let mut out = Vec::with_capacity(tools.len());
    for (i, tool) in tools.iter().enumerate() {
        out.push(parse_tool_json(tool).map_err(|err| format!("tool[{i}]: {err}"))?);
    }
    Ok(out)
}

const TOOL_JSON_KEYS: &[&str] = &[
    "name", "effect", "arity", "behavior", "result", "reads", "writes",
];

fn parse_tool_json(tool: &Json) -> Result<ToolFlag, String> {
    let obj = tool
        .as_object()
        .ok_or_else(|| "tool entry must be a JSON object".to_string())?;
    for key in obj.keys() {
        if !TOOL_JSON_KEYS.contains(&key.as_str()) {
            return Err(format!("unknown tool field `{key}`"));
        }
    }
    let name = obj
        .get("name")
        .and_then(Json::as_str)
        .ok_or("tool needs a string `name`")?
        .to_string();
    let effect = match obj.get("effect").and_then(Json::as_str) {
        None => Effect::Irreversible,
        Some(text) => Effect::parse(text).ok_or_else(|| {
            format!("unknown effect `{text}`; use pure, read, reversible, or irreversible")
        })?,
    };
    let arity = match obj.get("arity") {
        None => None,
        Some(Json::Number(n)) => Some(
            n.as_u64()
                .ok_or_else(|| format!("arity `{n}` is not an integer"))? as usize,
        ),
        Some(_) => return Err("arity must be an integer".into()),
    };
    let behavior = obj
        .get("behavior")
        .and_then(Json::as_str)
        .unwrap_or("echo")
        .to_string();
    let result = match obj.get("result") {
        None => None,
        Some(Json::String(s)) => Some(s.clone()),
        Some(other) => Some(
            serde_json::to_string(other).map_err(|err| format!("result serialize: {err}"))?,
        ),
    };
    validate_behavior(&name, &behavior, result.is_some())?;
    let reads = footprint_templates(obj.get("reads"), "reads")?;
    let writes = footprint_templates(obj.get("writes"), "writes")?;
    Ok(ToolFlag {
        name,
        effect,
        arity,
        behavior,
        result,
        reads,
        writes,
    })
}

fn footprint_templates(value: Option<&Json>, key: &str) -> Result<Option<String>, String> {
    match value {
        None => Ok(None),
        Some(Json::String(text)) => Ok(Some(text.replace(';', ","))),
        Some(Json::Array(items)) => {
            let mut names = Vec::with_capacity(items.len());
            for item in items {
                names.push(
                    item.as_str()
                        .ok_or_else(|| format!("`{key}` entries must be strings"))?
                        .to_string(),
                );
            }
            Ok(Some(names.join(",")))
        }
        Some(_) => Err(format!("`{key}` must be a string or array of strings")),
    }
}

/// Merge `--tools-file` tools with `--tool` flags. Duplicate names fail.
pub fn merge_tools(file_tools: Vec<ToolFlag>, flag_tools: Vec<ToolFlag>) -> Result<Vec<ToolFlag>, String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(file_tools.len() + flag_tools.len());
    for tool in file_tools.into_iter().chain(flag_tools) {
        if !seen.insert(tool.name.clone()) {
            return Err(format!("duplicate tool name `{}`", tool.name));
        }
        out.push(tool);
    }
    Ok(out)
}

pub fn engine_from(tools: &[ToolFlag]) -> Engine {
    let mut engine = Engine::new();
    for tool in tools {
        let mut spec = ToolSpec::effect(tool.effect);
        if let Some(arity) = tool.arity {
            spec = spec.with_arity(arity);
        }
        if let Some(reads) = &tool.reads {
            spec = spec.with_reads(Footprint::parse(reads));
        }
        if let Some(writes) = &tool.writes {
            spec = spec.with_writes(Footprint::parse(writes));
        }
        let behavior = tool.behavior.clone();
        let constant = tool.result.clone();
        let name = tool.name.clone();
        engine.register(&name, spec, move |args, kwargs| {
            execute(&behavior, constant.as_deref(), &args, &kwargs)
        });
    }
    engine
}

fn execute(
    behavior: &str,
    constant: Option<&str>,
    args: &[Value],
    kwargs: &BTreeMap<String, Value>,
) -> Result<Value, String> {
    match behavior {
        "const" => Ok(Value::str(constant.unwrap_or(""))),
        "echo" => Ok(echo_value(args, kwargs)),
        other => Err(format!("unknown tool behavior `{other}`")),
    }
}

fn echo_value(args: &[Value], kwargs: &BTreeMap<String, Value>) -> Value {
    if kwargs.is_empty() && args.len() == 1 {
        args[0].clone()
    } else if kwargs.is_empty() {
        Value::List(args.to_vec())
    } else {
        let mut items = Vec::new();
        for (key, value) in kwargs {
            items.push((Value::str(key), value.clone()));
        }
        Value::Dict(items)
    }
}
