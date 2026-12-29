use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

fn weave(args: &[&str]) -> (i32, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_weave"))
        .args(args)
        .output()
        .expect("run weave");
    (
        output.status.code().unwrap_or(1),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

fn weave_stdin(args: &[&str], stdin: &[u8]) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_weave"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn weave");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(stdin)
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait weave");
    (
        output.status.code().unwrap_or(1),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

fn temp_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "weave-cli-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn check_run_replay_and_trace() {
    let dir = temp_dir();
    let script = dir.join("hello.weave");
    let trace = dir.join("trace.json");
    fs::write(&script, "temp = weather(\"Paris\")\nprint(temp)\n").unwrap();

    let (code, stdout, stderr) = weave(&[
        "check",
        script.to_str().unwrap(),
        "--tool",
        "name=weather,effect=read,arity=1",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "ok\n");

    let (code, stdout, stderr) = weave(&[
        "run",
        script.to_str().unwrap(),
        "--tool",
        "name=weather,effect=read,behavior=echo,arity=1",
        "--trace-out",
        trace.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "Paris\n");

    let (code, viewed, stderr) = weave(&["trace", trace.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(viewed.contains("weather"), "{viewed}");
    assert!(viewed.contains("Paris"), "{viewed}");

    let (code, replayed, stderr) = weave(&[
        "replay",
        script.to_str().unwrap(),
        "--trace",
        trace.to_str().unwrap(),
        "--tool",
        "name=weather,effect=read,arity=1",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(replayed, "Paris\n");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn tools_file_valid_and_combined_with_tool_flag() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    let tools = dir.join("tools.json");
    fs::write(&script, "print(weather(\"X\"))\nprint(echo(\"Y\"))\n").unwrap();
    fs::write(
        &tools,
        r#"{ "tools": [{ "name": "weather", "effect": "read", "arity": 1, "behavior": "echo" }] }"#,
    )
    .unwrap();

    let (code, stdout, stderr) = weave(&[
        "run",
        script.to_str().unwrap(),
        "--tools-file",
        tools.to_str().unwrap(),
        "--tool",
        "name=echo,effect=pure,arity=1,behavior=echo",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "X\nY\n");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn tools_file_array_form_works() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    let tools = dir.join("tools.json");
    fs::write(&script, "print(weather(\"Z\"))\n").unwrap();
    fs::write(
        &tools,
        r#"[{ "name": "weather", "effect": "read", "arity": 1, "behavior": "echo" }]"#,
    )
    .unwrap();
    let (code, stdout, stderr) = weave(&[
        "check",
        script.to_str().unwrap(),
        "--tools-file",
        tools.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "ok\n");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn tools_file_rejects_duplicate_names() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    let tools = dir.join("tools.json");
    fs::write(&script, "print(1)\n").unwrap();
    fs::write(
        &tools,
        r#"[{ "name": "weather", "effect": "read", "arity": 1 }]"#,
    )
    .unwrap();
    let (code, _, stderr) = weave(&[
        "check",
        script.to_str().unwrap(),
        "--tools-file",
        tools.to_str().unwrap(),
        "--tool",
        "name=weather,effect=read,arity=1",
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("duplicate tool name"), "{stderr}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn tools_file_rejects_unknown_effect_and_malformed_json() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    let bad_effect = dir.join("bad_effect.json");
    let bad_json = dir.join("bad.json");
    fs::write(&script, "print(1)\n").unwrap();
    fs::write(
        &bad_effect,
        r#"[{ "name": "weather", "effect": "explode", "arity": 1 }]"#,
    )
    .unwrap();
    fs::write(&bad_json, "{ not json").unwrap();

    let (code, _, stderr) = weave(&[
        "check",
        script.to_str().unwrap(),
        "--tools-file",
        bad_effect.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("unknown effect"), "{stderr}");

    let (code, _, stderr) = weave(&[
        "check",
        script.to_str().unwrap(),
        "--tools-file",
        bad_json.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("malformed JSON"), "{stderr}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn stdin_dash_reads_script() {
    let (code, stdout, stderr) = weave_stdin(
        &[
            "check",
            "-",
            "--tool",
            "name=weather,effect=read,arity=1",
        ],
        b"temp = weather(\"Paris\")\nprint(temp)\n",
    );
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "ok\n");
}

#[test]
fn stdin_rejects_oversized_script() {
    // Just over 4 MiB of non-UTF8-sensitive filler (check never parses it).
    let big = vec![b'a'; (4 * 1024 * 1024) + 8];
    let (code, _, stderr) = weave_stdin(
        &["check", "-", "--tool", "name=weather,effect=read,arity=1"],
        &big,
    );
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("exceeds"), "{stderr}");
}

#[test]
fn plan_json_matches_plan_v1_required_fields() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    fs::write(&script, "temp = weather(\"Paris\")\nprint(temp)\n").unwrap();
    let (code, stdout, stderr) = weave(&[
        "plan",
        script.to_str().unwrap(),
        "--json",
        "--tool",
        "name=weather,effect=read,arity=1",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let plan: serde_json::Value = serde_json::from_str(&stdout).expect("plan json");
    for key in ["calls", "min_calls", "max_calls", "stages", "max_effect", "may_write"] {
        assert!(plan.get(key).is_some(), "missing {key} in {plan}");
    }
    assert!(plan["calls"].is_array());
    assert!(plan["min_calls"].as_u64().is_some());
    assert!(plan["max_calls"].is_u64() || plan["max_calls"].is_null());
    assert!(plan["stages"].is_u64() || plan["stages"].is_null());
    assert!(matches!(
        plan["max_effect"].as_str(),
        Some("pure" | "read" | "reversible" | "irreversible")
    ));
    assert!(plan["may_write"].is_boolean());
    let call = &plan["calls"][0];
    for key in [
        "id", "line", "col", "tool", "effect", "min_count", "max_count", "args", "data_from",
        "control_from", "reads", "writes", "stage",
    ] {
        assert!(call.get(key).is_some(), "missing call.{key}");
    }
    // plan.v1 forbids unknown top-level keys (schema additionalProperties: false).
    let allowed = [
        "calls",
        "min_calls",
        "max_calls",
        "stages",
        "max_effect",
        "may_write",
        "runtime_write_targets",
        "uncompensated_writes",
    ];
    for key in plan.as_object().unwrap().keys() {
        assert!(allowed.contains(&key.as_str()), "unexpected plan key {key}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gate_allows_and_denies_with_exit_codes() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    let allow = dir.join("allow.json");
    let forbid = dir.join("forbid.json");
    fs::write(&script, "temp = weather(\"Paris\")\nprint(temp)\n").unwrap();
    fs::write(&allow, r#"{ "deny_effects": ["irreversible"], "max_calls": 5 }"#).unwrap();
    fs::write(&forbid, r#"{ "forbid_writes": true }"#).unwrap();

    // Read-only plan allowed.
    let (code, stdout, stderr) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        allow.to_str().unwrap(),
        "--tool",
        "name=weather,effect=read,arity=1",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("allowed"), "{stdout}");

    // Write plan denied by forbid_writes.
    let write_script = dir.join("w.weave");
    fs::write(&write_script, "close(\"T-1\")\n").unwrap();
    let (code, stdout, stderr) = weave(&[
        "gate",
        write_script.to_str().unwrap(),
        "--policy",
        forbid.to_str().unwrap(),
        "--json",
        "--tool",
        "name=close,effect=irreversible,arity=1",
    ]);
    assert_eq!(code, 2, "{stderr}");
    let body: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(body["allowed"], false);
    assert!(body["plan_hash"].as_str().unwrap().len() == 64);
    assert!(body["violations"].as_array().unwrap().iter().any(|v| {
        v.as_str().unwrap().contains("may_write")
    }));
    assert!(body["plan"]["may_write"].as_bool().unwrap());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gate_deny_effects_tools_allow_list_and_max_stages() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    fs::write(&script, "close(\"T-1\")\n").unwrap();
    let tool = "name=close,effect=irreversible,arity=1";

    let deny_effect = dir.join("deny_effect.json");
    fs::write(&deny_effect, r#"{ "deny_effects": ["irreversible"] }"#).unwrap();
    let (code, stdout, _) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        deny_effect.to_str().unwrap(),
        "--json",
        "--tool",
        tool,
    ]);
    assert_eq!(code, 2);
    assert!(stdout.contains("denied effect") || stdout.contains("max_effect"));

    let deny_tool = dir.join("deny_tool.json");
    fs::write(&deny_tool, r#"{ "deny_tools": ["close"] }"#).unwrap();
    let (code, stdout, _) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        deny_tool.to_str().unwrap(),
        "--json",
        "--tool",
        tool,
    ]);
    assert_eq!(code, 2);
    assert!(stdout.contains("is denied"));

    let allow_tools = dir.join("allow_tools.json");
    fs::write(&allow_tools, r#"{ "allow_tools": ["open"] }"#).unwrap();
    let (code, stdout, _) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        allow_tools.to_str().unwrap(),
        "--json",
        "--tool",
        tool,
    ]);
    assert_eq!(code, 2);
    assert!(stdout.contains("not in the allow-list"));

    let max_stages = dir.join("max_stages.json");
    fs::write(&max_stages, r#"{ "max_stages": 0 }"#).unwrap();
    let (code, stdout, _) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        max_stages.to_str().unwrap(),
        "--json",
        "--tool",
        tool,
    ]);
    assert_eq!(code, 2);
    assert!(stdout.contains("stages"), "{stdout}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gate_max_calls_and_fan_out_bounded_and_fail_closed_on_unbounded() {
    let dir = temp_dir();
    let bounded = dir.join("bounded.weave");
    fs::write(
        &bounded,
        "for t in [\"T-1\", \"T-2\"]:\n    close(t)\n",
    )
    .unwrap();
    let tool = "name=close,effect=reversible,arity=1";

    let max_calls = dir.join("max_calls.json");
    fs::write(&max_calls, r#"{ "max_calls": 1 }"#).unwrap();
    let (code, stdout, _) = weave(&[
        "gate",
        bounded.to_str().unwrap(),
        "--policy",
        max_calls.to_str().unwrap(),
        "--json",
        "--tool",
        tool,
    ]);
    assert_eq!(code, 2);
    assert!(stdout.contains("calls"), "{stdout}");

    let max_fan = dir.join("max_fan.json");
    fs::write(&max_fan, r#"{ "max_fan_out": 1 }"#).unwrap();
    let (code, stdout, _) = weave(&[
        "gate",
        bounded.to_str().unwrap(),
        "--policy",
        max_fan.to_str().unwrap(),
        "--json",
        "--tool",
        tool,
    ]);
    assert_eq!(code, 2);
    assert!(stdout.contains("fan-out"), "{stdout}");

    // Real unbounded loop: list grows inside the loop → max_count / max_calls None.
    let unbounded = dir.join("unbounded.weave");
    fs::write(
        &unbounded,
        "xs = [\"a\"]\nfor x in xs:\n    get(x)\n    xs.append(x)\n",
    )
    .unwrap();
    let read = "name=get,effect=read,arity=1";
    let (code, stdout, stderr) = weave(&[
        "plan",
        unbounded.to_str().unwrap(),
        "--json",
        "--tool",
        read,
    ]);
    assert_eq!(code, 0, "{stderr}");
    let plan: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(plan["max_calls"].is_null(), "{plan}");
    assert!(
        plan["calls"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["max_count"].is_null()),
        "{plan}"
    );

    let max_calls_ok = dir.join("max_calls_ok.json");
    fs::write(&max_calls_ok, r#"{ "max_calls": 100 }"#).unwrap();
    let (code, stdout, _) = weave(&[
        "gate",
        unbounded.to_str().unwrap(),
        "--policy",
        max_calls_ok.to_str().unwrap(),
        "--json",
        "--tool",
        read,
    ]);
    assert_eq!(code, 2);
    assert!(stdout.contains("unbounded"), "{stdout}");

    let max_fan_ok = dir.join("max_fan_ok.json");
    fs::write(&max_fan_ok, r#"{ "max_fan_out": 100 }"#).unwrap();
    let (code, stdout, _) = weave(&[
        "gate",
        unbounded.to_str().unwrap(),
        "--policy",
        max_fan_ok.to_str().unwrap(),
        "--json",
        "--tool",
        read,
    ]);
    assert_eq!(code, 2);
    assert!(stdout.contains("unbounded"), "{stdout}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gate_rejects_unknown_policy_field_and_check_errors() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    let policy = dir.join("typo.json");
    fs::write(&script, "weather(\"x\")\n").unwrap();
    fs::write(&policy, r#"{ "forbid_write": true }"#).unwrap();
    let (code, _, stderr) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        policy.to_str().unwrap(),
        "--tool",
        "name=weather,effect=read,arity=1",
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("invalid policy JSON") || stderr.contains("unknown field"), "{stderr}");

    let good = dir.join("good.json");
    fs::write(&good, r#"{}"#).unwrap();
    let (code, _, stderr) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        good.to_str().unwrap(),
        // Missing tool → check error → exit 1
    ]);
    assert_eq!(code, 1, "{stderr}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gate_rejects_misspelled_deny_effects_fail_closed() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    let policy = dir.join("typo_effect.json");
    fs::write(&script, "close(\"T-1\")\n").unwrap();
    // Typo must not silently allow irreversible plans (fail-open).
    fs::write(&policy, r#"{ "deny_effects": ["ireversible"] }"#).unwrap();
    let (code, stdout, stderr) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        policy.to_str().unwrap(),
        "--tool",
        "name=close,effect=irreversible,arity=1",
    ]);
    assert_eq!(code, 1, "stdout={stdout} stderr={stderr}");
    assert!(
        stderr.contains("invalid effect") || stderr.contains("unknown"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("ireversible"),
        "zero-echo violation: {stderr}"
    );

    // Wrong case is also rejected (exact enum strings only).
    let cased = dir.join("cased.json");
    fs::write(&cased, r#"{ "deny_effects": ["Irreversible"] }"#).unwrap();
    let (code, _, stderr) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        cased.to_str().unwrap(),
        "--tool",
        "name=close,effect=irreversible,arity=1",
    ]);
    assert_eq!(code, 1, "{stderr}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn tools_file_rejects_unknown_keys() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    let tools = dir.join("typo_tools.json");
    fs::write(&script, "print(1)\n").unwrap();
    fs::write(
        &tools,
        r#"[{ "name": "weather", "efect": "read", "arity": 1 }]"#,
    )
    .unwrap();
    let (code, _, stderr) = weave(&[
        "check",
        script.to_str().unwrap(),
        "--tools-file",
        tools.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("unknown tool field"), "{stderr}");
    assert!(stderr.contains("efect"), "{stderr}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn diff_identical_diverged_and_malformed() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    let a = dir.join("a.json");
    let b = dir.join("b.json");
    fs::write(&script, "print(weather(\"Paris\"))\n").unwrap();
    let (code, _, stderr) = weave(&[
        "run",
        script.to_str().unwrap(),
        "--tool",
        "name=weather,effect=read,behavior=echo,arity=1",
        "--trace-out",
        a.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    fs::copy(&a, &b).unwrap();

    let (code, stdout, stderr) = weave(&["diff", a.to_str().unwrap(), b.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("identical"), "{stdout}");

    // Mutate result in B so traces diverge.
    let mut trace: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&b).unwrap()).unwrap();
    trace["events"][0]["result"] = serde_json::json!({"t": "str", "v": "London"});
    fs::write(&b, serde_json::to_string_pretty(&trace).unwrap()).unwrap();
    let (code, stdout, stderr) = weave(&[
        "diff",
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 2, "{stderr}");
    let body: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(body["identical"], false);
    assert!(!body["changes"].as_array().unwrap().is_empty());

    let bad = dir.join("bad.json");
    fs::write(&bad, "{ nope").unwrap();
    let (code, _, stderr) = weave(&["diff", a.to_str().unwrap(), bad.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    let _ = fs::remove_dir_all(&dir);
}

fn assert_sarif_structure(doc: &serde_json::Value) {
    assert_eq!(
        doc["$schema"],
        "https://json.schemastore.org/sarif-2.1.0.json"
    );
    assert_eq!(doc["version"], "2.1.0");
    let runs = doc["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1);
    let driver = &runs[0]["tool"]["driver"];
    assert_eq!(driver["name"], "weave");
    assert_eq!(driver["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        driver["informationUri"],
        "https://github.com/AtharvRaotole/weave"
    );
    let rules = driver["rules"].as_array().expect("rules");
    assert!(!rules.is_empty());
    let rule_ids: std::collections::BTreeSet<&str> = rules
        .iter()
        .map(|r| r["id"].as_str().expect("rule id"))
        .collect();
    let results = runs[0]["results"].as_array().expect("results");
    for result in results {
        assert_eq!(result["level"], "error");
        assert!(result["message"]["text"].as_str().is_some());
        let rule_id = result["ruleId"].as_str().expect("ruleId");
        assert!(
            rule_ids.contains(rule_id),
            "ruleId {rule_id} missing from driver.rules"
        );
        let uri = result["locations"][0]["physicalLocation"]["artifactLocation"]["uri"]
            .as_str()
            .expect("uri");
        assert!(!uri.is_empty());
    }
}

#[test]
fn check_format_sarif_clean_and_failing() {
    let dir = temp_dir();
    let ok = dir.join("ok.weave");
    let bad = dir.join("bad.weave");
    fs::write(&ok, "temp = weather(\"Paris\")\nprint(temp)\n").unwrap();
    fs::write(&bad, "temp = missing(\"x\")\nprint(temp)\n").unwrap();

    let (code, stdout, stderr) = weave(&[
        "check",
        ok.to_str().unwrap(),
        "--format",
        "sarif",
        "--tool",
        "name=weather,effect=read,arity=1",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let doc: serde_json::Value = serde_json::from_str(&stdout).expect("sarif json");
    assert_sarif_structure(&doc);
    assert!(doc["runs"][0]["results"].as_array().unwrap().is_empty());

    let (code, stdout, stderr) = weave(&[
        "check",
        bad.to_str().unwrap(),
        "--format",
        "sarif",
        "--tool",
        "name=weather,effect=read,arity=1",
    ]);
    assert_eq!(code, 1, "{stderr}");
    let doc: serde_json::Value = serde_json::from_str(&stdout).expect("sarif json");
    assert_sarif_structure(&doc);
    let results = doc["runs"][0]["results"].as_array().unwrap();
    assert!(!results.is_empty());
    assert_eq!(results[0]["ruleId"], "weave/check/diagnostic");
    assert!(!results[0]["message"]["text"].as_str().unwrap().is_empty());
    let uri = results[0]["locations"][0]["physicalLocation"]["artifactLocation"]["uri"]
        .as_str()
        .unwrap();
    assert!(uri.ends_with("bad.weave") || uri.contains("bad.weave"), "{uri}");
    let region = &results[0]["locations"][0]["physicalLocation"]["region"];
    assert!(region["startLine"].as_u64().unwrap_or(0) >= 1, "{region}");
    assert!(region["startColumn"].as_u64().unwrap_or(0) >= 1, "{region}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gate_format_sarif_allowed_and_denied_rule_ids() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    let write_script = dir.join("w.weave");
    let allow = dir.join("allow.json");
    let forbid = dir.join("forbid.json");
    fs::write(&script, "temp = weather(\"Paris\")\nprint(temp)\n").unwrap();
    fs::write(&write_script, "close(\"T-1\")\n").unwrap();
    fs::write(&allow, r#"{ "deny_effects": ["irreversible"], "max_calls": 5 }"#).unwrap();
    fs::write(&forbid, r#"{ "forbid_writes": true }"#).unwrap();

    let (code, stdout, stderr) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        allow.to_str().unwrap(),
        "--format",
        "sarif",
        "--tool",
        "name=weather,effect=read,arity=1",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_sarif_structure(&doc);
    assert!(doc["runs"][0]["results"].as_array().unwrap().is_empty());

    let (code, stdout, stderr) = weave(&[
        "gate",
        write_script.to_str().unwrap(),
        "--policy",
        forbid.to_str().unwrap(),
        "--format",
        "sarif",
        "--tool",
        "name=close,effect=irreversible,arity=1",
    ]);
    assert_eq!(code, 2, "{stderr}");
    let doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_sarif_structure(&doc);
    let results = doc["runs"][0]["results"].as_array().unwrap();
    assert!(results.iter().any(|r| r["ruleId"] == "weave/gate/forbid-writes"));

    // Every gate rule id for the remaining policy knobs, including unbounded loop.
    let close = "name=close,effect=irreversible,arity=1";
    let cases: &[(&str, &str, &str)] = &[
        (
            r#"{ "deny_effects": ["irreversible"] }"#,
            "weave/gate/deny-effect",
            "w.weave",
        ),
        (
            r#"{ "deny_tools": ["close"] }"#,
            "weave/gate/deny-tool",
            "w.weave",
        ),
        (
            r#"{ "allow_tools": ["open"] }"#,
            "weave/gate/allow-tools",
            "w.weave",
        ),
        (r#"{ "max_stages": 0 }"#, "weave/gate/max-stages", "w.weave"),
    ];
    for (policy_json, rule_id, file_name) in cases {
        let safe = rule_id.replace('/', "_");
        let policy = dir.join(format!("{safe}.json"));
        fs::write(&policy, policy_json).unwrap();
        let file = dir.join(file_name);
        let (code, stdout, stderr) = weave(&[
            "gate",
            file.to_str().unwrap(),
            "--policy",
            policy.to_str().unwrap(),
            "--format",
            "sarif",
            "--tool",
            close,
        ]);
        assert_eq!(code, 2, "{rule_id}: {stderr}");
        let doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_sarif_structure(&doc);
        assert!(
            doc["runs"][0]["results"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["ruleId"] == *rule_id),
            "{rule_id} missing in {stdout}"
        );
    }

    let bounded = dir.join("bounded.weave");
    fs::write(&bounded, "for t in [\"T-1\", \"T-2\"]:\n    close(t)\n").unwrap();
    let rev = "name=close,effect=reversible,arity=1";
    for (policy_json, rule_id) in [
        (r#"{ "max_calls": 1 }"#, "weave/gate/max-calls"),
        (r#"{ "max_fan_out": 1 }"#, "weave/gate/max-fan-out"),
    ] {
        let safe = rule_id.replace('/', "_");
        let policy = dir.join(format!("{safe}-bounded.json"));
        fs::write(&policy, policy_json).unwrap();
        let (code, stdout, stderr) = weave(&[
            "gate",
            bounded.to_str().unwrap(),
            "--policy",
            policy.to_str().unwrap(),
            "--format",
            "sarif",
            "--tool",
            rev,
        ]);
        assert_eq!(code, 2, "{rule_id}: {stderr}");
        let doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(
            doc["runs"][0]["results"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["ruleId"] == rule_id),
            "{stdout}"
        );
    }

    let unbounded = dir.join("unbounded.weave");
    fs::write(
        &unbounded,
        "xs = [\"a\"]\nfor x in xs:\n    get(x)\n    xs.append(x)\n",
    )
    .unwrap();
    let read = "name=get,effect=read,arity=1";
    for (policy_json, rule_id) in [
        (r#"{ "max_calls": 100 }"#, "weave/gate/max-calls"),
        (r#"{ "max_fan_out": 100 }"#, "weave/gate/max-fan-out"),
    ] {
        let safe = rule_id.replace('/', "_");
        let policy = dir.join(format!("{safe}-unbounded.json"));
        fs::write(&policy, policy_json).unwrap();
        let (code, stdout, stderr) = weave(&[
            "gate",
            unbounded.to_str().unwrap(),
            "--policy",
            policy.to_str().unwrap(),
            "--format",
            "sarif",
            "--tool",
            read,
        ]);
        assert_eq!(code, 2, "{rule_id}: {stderr}");
        let doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_sarif_structure(&doc);
        let results = doc["runs"][0]["results"].as_array().unwrap();
        assert!(results.iter().any(|r| r["ruleId"] == rule_id), "{stdout}");
        assert!(
            results
                .iter()
                .any(|r| r["message"]["text"].as_str().unwrap().contains("unbounded")),
            "{stdout}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn format_conflicts_and_unknown_rejected() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    let policy = dir.join("p.json");
    fs::write(&script, "print(1)\n").unwrap();
    fs::write(&policy, "{}").unwrap();

    let (code, _, stderr) = weave(&[
        "check",
        script.to_str().unwrap(),
        "--json",
        "--format",
        "sarif",
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("conflicting"), "{stderr}");

    let (code, _, stderr) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        policy.to_str().unwrap(),
        "--json",
        "--format",
        "sarif",
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("conflicting"), "{stderr}");

    let (code, _, stderr) = weave(&["check", script.to_str().unwrap(), "--format", "xml"]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("unknown --format"), "{stderr}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sarif_out_writes_file_keeps_text_or_json_stdout() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    let policy = dir.join("p.json");
    let sarif_path = dir.join("out").join("report.sarif");
    fs::write(&script, "close(\"T-1\")\n").unwrap();
    fs::write(&policy, r#"{ "forbid_writes": true }"#).unwrap();

    let (code, stdout, stderr) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        policy.to_str().unwrap(),
        "--tool",
        "name=close,effect=irreversible,arity=1",
        "--sarif-out",
        sarif_path.to_str().unwrap(),
    ]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stdout.contains("denied"), "{stdout}");
    assert!(!stdout.trim_start().starts_with('{'), "{stdout}");
    let text = fs::read_to_string(&sarif_path).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_sarif_structure(&doc);
    assert!(!doc["runs"][0]["results"].as_array().unwrap().is_empty());

    let sarif_path2 = dir.join("out2").join("check.sarif");
    let (code, stdout, stderr) = weave(&[
        "check",
        script.to_str().unwrap(),
        "--json",
        "--tool",
        "name=close,effect=irreversible,arity=1",
        "--sarif-out",
        sarif_path2.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    let body: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(body["ok"], true);
    let doc: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&sarif_path2).unwrap()).unwrap();
    assert_sarif_structure(&doc);
    assert!(doc["runs"][0]["results"].as_array().unwrap().is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn json_flag_is_shorthand_for_format_json() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    let policy = dir.join("p.json");
    fs::write(&script, "temp = weather(\"Paris\")\nprint(temp)\n").unwrap();
    fs::write(&policy, r#"{ "max_calls": 5 }"#).unwrap();
    let (code, via_json, stderr) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        policy.to_str().unwrap(),
        "--json",
        "--tool",
        "name=weather,effect=read,arity=1",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let (code, via_format, stderr) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        policy.to_str().unwrap(),
        "--format",
        "json",
        "--tool",
        "name=weather,effect=read,arity=1",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(via_json, via_format);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn check_sarif_stdin_uri() {
    let (code, stdout, stderr) = weave_stdin(
        &[
            "check",
            "-",
            "--format",
            "sarif",
            "--tool",
            "name=weather,effect=read,arity=1",
        ],
        b"temp = missing(\"x\")\n",
    );
    assert_eq!(code, 1, "{stderr}");
    let doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_sarif_structure(&doc);
    assert_eq!(
        doc["runs"][0]["results"][0]["locations"][0]["physicalLocation"]["artifactLocation"]
            ["uri"],
        "stdin"
    );
}

#[test]
fn check_sarif_uri_encodes_special_filenames() {
    let dir = temp_dir();
    let cases = [
        ("my script.weave", "my%20script.weave"),
        ("hash#tag.weave", "hash%23tag.weave"),
        ("pct%20done.weave", "pct%2520done.weave"),
        ("query?.weave", "query%3F.weave"),
        ("café.weave", "caf%C3%A9.weave"),
    ];
    for (name, expected_uri) in cases {
        let script = dir.join(name);
        fs::write(&script, "temp = missing(\"x\")\n").unwrap();
        let (code, stdout, stderr) = weave(&[
            "check",
            script.to_str().unwrap(),
            "--format",
            "sarif",
            "--tool",
            "name=weather,effect=read,arity=1",
        ]);
        assert_eq!(code, 1, "{name}: {stderr}");
        let doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_sarif_structure(&doc);
        let uri = doc["runs"][0]["results"][0]["locations"][0]["physicalLocation"]
            ["artifactLocation"]["uri"]
            .as_str()
            .unwrap();
        assert!(
            uri == expected_uri || uri.ends_with(expected_uri),
            "{name}: uri={uri}, expected ends with {expected_uri}"
        );
        assert!(!uri.contains(' '), "{uri}");
        assert!(!uri.contains('#'), "{uri}");
        assert!(!uri.contains('?'), "{uri}");
        assert!(!uri.contains('<'), "{uri}");
        assert!(!uri.contains('>'), "{uri}");
        assert!(!uri.contains('\\'), "{uri}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gate_approval_receipt_allows_and_rejects_fail_closed() {
    use std::os::unix::fs::PermissionsExt;
    use weave::ApprovalReceipt;

    const SECRET: &str = "PLANTED-CLI-HMAC-SECRET-do-not-leak-33";
    const ENV_VAR: &str = "WEAVE_CLI_TEST_APPROVAL_SECRET";

    let dir = temp_dir();
    let script = dir.join("w.weave");
    let policy = dir.join("policy.json");
    let hard = dir.join("hard.json");
    fs::write(&script, "close(\"T-1\")\n").unwrap();
    fs::write(
        &policy,
        r#"{ "require_approval_for_effects": ["irreversible"] }"#,
    )
    .unwrap();
    fs::write(
        &hard,
        r#"{ "require_approval_for_effects": ["irreversible"], "forbid_writes": true }"#,
    )
    .unwrap();

    // Missing receipt → policy denied (exit 2), no secret needed.
    let (code, stdout, stderr) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        policy.to_str().unwrap(),
        "--json",
        "--tool",
        "name=close,effect=irreversible,arity=1",
    ]);
    assert_eq!(code, 2, "{stderr}");
    let body: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(body["allowed"], false);
    let plan_hash = body["plan_hash"].as_str().unwrap().to_string();
    assert_eq!(plan_hash.len(), 64);

    let mut receipt = ApprovalReceipt {
        plan_hash: plan_hash.clone(),
        approved_at: "2024-06-01T00:00:00Z".into(),
        approver: Some("alice".into()),
        policy_id: Some("payments-v1".into()),
        allowed_writes: vec!["close".into()],
        signature: None,
        expires_at: Some("2099-01-01T00:00:00Z".into()),
    };
    receipt.sign(SECRET.as_bytes()).unwrap();
    let signature = receipt.signature.clone().unwrap();
    let receipt_path = dir.join("receipt.json");
    fs::write(
        &receipt_path,
        serde_json::json!({
            "plan_hash": receipt.plan_hash,
            "approved_at": receipt.approved_at,
            "approver": receipt.approver,
            "policy_id": receipt.policy_id,
            "allowed_writes": receipt.allowed_writes,
            "signature": signature,
            "expires_at": receipt.expires_at,
        })
        .to_string(),
    )
    .unwrap();

    // Receipt without --approval-secret-env → exit 1.
    let (code, stdout, stderr) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        policy.to_str().unwrap(),
        "--approval-receipt",
        receipt_path.to_str().unwrap(),
        "--tool",
        "name=close,effect=irreversible,arity=1",
    ]);
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(!stdout.contains(&signature));
    assert!(!stderr.contains(&signature));
    assert!(!stderr.contains(SECRET));

    // --approval-secret-env without --approval-receipt → exit 1.
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "gate",
                script.to_str().unwrap(),
                "--policy",
                policy.to_str().unwrap(),
                "--approval-secret-env",
                ENV_VAR,
                "--tool",
                "name=close,effect=irreversible,arity=1",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(
        stderr.contains("--approval-secret-env requires --approval-receipt"),
        "{stderr}"
    );
    assert!(!stderr.contains(SECRET));
    assert!(!stderr.contains(&signature));

    // Unset secret env → exit 1.
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "gate",
                script.to_str().unwrap(),
                "--policy",
                policy.to_str().unwrap(),
                "--approval-receipt",
                receipt_path.to_str().unwrap(),
                "--approval-secret-env",
                ENV_VAR,
                "--tool",
                "name=close,effect=irreversible,arity=1",
            ])
            .env_remove(ENV_VAR)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(stderr.contains("unset") || stderr.contains(ENV_VAR), "{stderr}");
    assert!(!stderr.contains(&signature));
    assert!(!stderr.contains(SECRET));

    // Empty secret → exit 1.
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "gate",
                script.to_str().unwrap(),
                "--policy",
                policy.to_str().unwrap(),
                "--approval-receipt",
                receipt_path.to_str().unwrap(),
                "--approval-secret-env",
                ENV_VAR,
                "--tool",
                "name=close,effect=irreversible,arity=1",
            ])
            .env(ENV_VAR, "")
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(stderr.contains("empty"), "{stderr}");
    assert!(!stderr.contains(&signature));

    // Valid receipt → exit 0 + approved_by in JSON (never signature).
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "gate",
                script.to_str().unwrap(),
                "--policy",
                policy.to_str().unwrap(),
                "--approval-receipt",
                receipt_path.to_str().unwrap(),
                "--approval-secret-env",
                ENV_VAR,
                "--json",
                "--tool",
                "name=close,effect=irreversible,arity=1",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 0, "{stderr}");
    let body: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(body["allowed"], true);
    assert_eq!(body["approved_by"], "alice");
    assert!(!stdout.contains(&signature));
    assert!(!stdout.contains(SECRET));
    assert!(!stderr.contains(&signature));

    // Tampered signature → denied (exit 2); outputs never include signature.
    let mut bad = receipt.clone();
    bad.signature = Some("ab".repeat(32));
    let bad_path = dir.join("bad.json");
    fs::write(
        &bad_path,
        serde_json::json!({
            "plan_hash": bad.plan_hash,
            "approved_at": bad.approved_at,
            "approver": bad.approver,
            "policy_id": bad.policy_id,
            "allowed_writes": bad.allowed_writes,
            "signature": bad.signature,
            "expires_at": bad.expires_at,
        })
        .to_string(),
    )
    .unwrap();
    let bad_sig = bad.signature.clone().unwrap();
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "gate",
                script.to_str().unwrap(),
                "--policy",
                policy.to_str().unwrap(),
                "--approval-receipt",
                bad_path.to_str().unwrap(),
                "--approval-secret-env",
                ENV_VAR,
                "--json",
                "--tool",
                "name=close,effect=irreversible,arity=1",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 2, "{stderr}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["allowed"],
        false
    );
    assert!(!stdout.contains(&bad_sig));
    assert!(!stdout.contains(&signature));
    assert!(!stderr.contains(&bad_sig));

    // Expired receipt → denied.
    let mut expired = receipt.clone();
    expired.expires_at = Some("2020-01-01T00:00:00Z".into());
    expired.sign(SECRET.as_bytes()).unwrap();
    let expired_sig = expired.signature.clone().unwrap();
    let expired_path = dir.join("expired.json");
    fs::write(
        &expired_path,
        serde_json::json!({
            "plan_hash": expired.plan_hash,
            "approved_at": expired.approved_at,
            "approver": expired.approver,
            "policy_id": expired.policy_id,
            "allowed_writes": expired.allowed_writes,
            "signature": expired_sig,
            "expires_at": expired.expires_at,
        })
        .to_string(),
    )
    .unwrap();
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "gate",
                script.to_str().unwrap(),
                "--policy",
                policy.to_str().unwrap(),
                "--approval-receipt",
                expired_path.to_str().unwrap(),
                "--approval-secret-env",
                ENV_VAR,
                "--format",
                "sarif",
                "--tool",
                "name=close,effect=irreversible,arity=1",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 2, "{stderr}");
    assert!(!stdout.contains(&expired_sig));
    assert!(!stdout.contains(SECRET));
    assert!(!stderr.contains(&expired_sig));
    let doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(doc["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["ruleId"] == "weave/gate/require-approval"));

    // Wrong plan_hash → denied.
    let mut wrong = receipt.clone();
    wrong.plan_hash = "0".repeat(64);
    wrong.sign(SECRET.as_bytes()).unwrap();
    let wrong_sig = wrong.signature.clone().unwrap();
    let wrong_path = dir.join("wrong.json");
    fs::write(
        &wrong_path,
        serde_json::json!({
            "plan_hash": wrong.plan_hash,
            "approved_at": wrong.approved_at,
            "approver": wrong.approver,
            "policy_id": wrong.policy_id,
            "allowed_writes": wrong.allowed_writes,
            "signature": wrong_sig,
            "expires_at": wrong.expires_at,
        })
        .to_string(),
    )
    .unwrap();
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "gate",
                script.to_str().unwrap(),
                "--policy",
                policy.to_str().unwrap(),
                "--approval-receipt",
                wrong_path.to_str().unwrap(),
                "--approval-secret-env",
                ENV_VAR,
                "--json",
                "--tool",
                "name=close,effect=irreversible,arity=1",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 2, "{stderr}");
    assert!(!stdout.contains(&wrong_sig));
    assert!(!stderr.contains(&wrong_sig));

    // Hard denial with valid receipt still denied (exit 2).
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "gate",
                script.to_str().unwrap(),
                "--policy",
                hard.to_str().unwrap(),
                "--approval-receipt",
                receipt_path.to_str().unwrap(),
                "--approval-secret-env",
                ENV_VAR,
                "--json",
                "--tool",
                "name=close,effect=irreversible,arity=1",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 2, "{stderr}");
    let body: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(body["allowed"], false);
    assert!(!stdout.contains(&signature));
    assert!(!stderr.contains(&signature));

    // Directory as receipt path → exit 1, no echo.
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "gate",
                script.to_str().unwrap(),
                "--policy",
                policy.to_str().unwrap(),
                "--approval-receipt",
                dir.to_str().unwrap(),
                "--approval-secret-env",
                ENV_VAR,
                "--tool",
                "name=close,effect=irreversible,arity=1",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(stderr.contains("directory"), "{stderr}");
    assert!(!stderr.contains(&signature));

    // FIFO as receipt path must exit 1 immediately (not hang on open(2)).
    #[cfg(unix)]
    {
        use std::io::Read;
        use std::process::Stdio;
        use std::time::Duration;

        let fifo = dir.join("receipt.fifo");
        let status = Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo");
        assert!(status.success(), "mkfifo failed");

        let mut child = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "gate",
                script.to_str().unwrap(),
                "--policy",
                policy.to_str().unwrap(),
                "--approval-receipt",
                fifo.to_str().unwrap(),
                "--approval-secret-env",
                ENV_VAR,
                "--tool",
                "name=close,effect=irreversible,arity=1",
            ])
            .env(ENV_VAR, SECRET)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn weave");

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let (code, stderr) = loop {
            match child.try_wait().expect("try_wait") {
                Some(status) => {
                    let mut err_buf = Vec::new();
                    if let Some(mut err) = child.stderr.take() {
                        let _ = err.read_to_end(&mut err_buf);
                    }
                    if let Some(mut out) = child.stdout.take() {
                        let mut sink = Vec::new();
                        let _ = out.read_to_end(&mut sink);
                    }
                    break (
                        status.code().unwrap_or(1),
                        String::from_utf8_lossy(&err_buf).into_owned(),
                    );
                }
                None if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                None => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = fs::remove_file(&fifo);
                    panic!("weave gate hung on FIFO approval-receipt for >2s");
                }
            }
        };
        assert_eq!(code, 1, "FIFO should fail closed: {stderr}");
        assert!(
            stderr.contains("not a regular file"),
            "{stderr}"
        );
        assert!(!stderr.contains(&signature));
        assert!(!stderr.contains(SECRET));
        let _ = fs::remove_file(&fifo);
    }

    // Unreadable file → exit 1.
    let locked = dir.join("locked.json");
    fs::write(&locked, r#"{"plan_hash":"x"}"#).unwrap();
    let mut perms = fs::metadata(&locked).unwrap().permissions();
    perms.set_mode(0o000);
    fs::set_permissions(&locked, perms).unwrap();
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "gate",
                script.to_str().unwrap(),
                "--policy",
                policy.to_str().unwrap(),
                "--approval-receipt",
                locked.to_str().unwrap(),
                "--approval-secret-env",
                ENV_VAR,
                "--tool",
                "name=close,effect=irreversible,arity=1",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o644));
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(
        stderr.contains("unreadable") || stderr.contains("not valid JSON"),
        "{stderr}"
    );

    // Malformed JSON string (double-encoded) → exit 1, no signature echo.
    let planted = format!(
        r#"{{"plan_hash":"{}","approved_at":"2024-01-15T12:00:00Z","signature":"{}"}}"#,
        "a".repeat(64),
        signature
    );
    let malformed = dir.join("malformed.json");
    fs::write(&malformed, serde_json::json!(planted).to_string()).unwrap();
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "gate",
                script.to_str().unwrap(),
                "--policy",
                policy.to_str().unwrap(),
                "--approval-receipt",
                malformed.to_str().unwrap(),
                "--approval-secret-env",
                ENV_VAR,
                "--tool",
                "name=close,effect=irreversible,arity=1",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(!stderr.contains(&signature), "leaked signature in: {stderr}");
    assert!(!stdout.contains(&signature));

    let _ = fs::remove_dir_all(&dir);
}

fn write_sample_audit_log(path: &std::path::Path) {
    let lines = [
        r#"{"ts":"2024-01-15T12:00:00Z","transport":"stdio","event":"weave_run","decision":"allowed","duration_ms":10,"approved_by":"alice","plan_hash":"abc"}"#,
        r#"{"ts":"2024-01-15T12:00:01Z","transport":"http","event":"weave_gate","decision":"denied","duration_ms":5,"violations":["forbid_writes","deny_tools:close"]}"#,
        r#"{"ts":"2024-01-15T12:00:02Z","transport":"stdio","event":"direct_tool_call","decision":"error","duration_ms":1,"tool":"close"}"#,
        r#"{"ts":"2024-01-15T12:00:03Z","transport":"stdio","event":"weave_run","decision":"allowed","duration_ms":8,"approved_by":"bob"}"#,
        r#"{"ts":"2024-01-15T12:00:04Z","transport":"stdio","event":"weave_run","decision":"denied","duration_ms":3,"violations":["forbid_writes"]}"#,
    ];
    fs::write(path, lines.join("\n") + "\n").unwrap();
}

fn write_chained_audit_log(path: &std::path::Path) -> String {
    use weave::{compute_audit_entry_hash, AUDIT_CHAIN_GENESIS_HASH};
    let mut prev = AUDIT_CHAIN_GENESIS_HASH.to_string();
    let mut out = String::new();
    let specs = [
        ("2024-01-15T12:00:00Z", "allowed", Some("alice")),
        ("2024-01-15T12:00:01Z", "denied", None),
        ("2024-01-15T12:00:02Z", "error", None),
    ];
    for (i, (ts, decision, approved)) in specs.iter().enumerate() {
        let mut obj = serde_json::json!({
            "ts": ts,
            "transport": "stdio",
            "event": "weave_run",
            "decision": decision,
            "duration_ms": 1,
            "seq": i as u64 + 1,
            "prev_hash": prev,
        });
        if let Some(a) = approved {
            obj["approved_by"] = serde_json::json!(a);
        }
        if *decision == "denied" {
            obj["violations"] = serde_json::json!(["forbid_writes"]);
        }
        let hash = compute_audit_entry_hash(obj.as_object().unwrap()).unwrap();
        obj["entry_hash"] = serde_json::json!(hash);
        out.push_str(&obj.to_string());
        out.push('\n');
        prev = hash;
    }
    fs::write(path, &out).unwrap();
    prev
}

#[test]
fn audit_summarizes_valid_jsonl_text_and_json() {
    let dir = temp_dir();
    let log = dir.join("audit.jsonl");
    write_sample_audit_log(&log);

    let (code, stdout, stderr) = weave(&["audit", log.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("events: 5"), "{stdout}");
    assert!(stdout.contains("allowed: 2"), "{stdout}");
    assert!(stdout.contains("denied: 2"), "{stdout}");
    assert!(stdout.contains("error: 1"), "{stdout}");
    assert!(stdout.contains("alice: 1"), "{stdout}");
    assert!(stdout.contains("bob: 1"), "{stdout}");
    // approved_by sorted deterministically (alice before bob).
    let alice_pos = stdout.find("alice:").expect("alice");
    let bob_pos = stdout.find("bob:").expect("bob");
    assert!(alice_pos < bob_pos, "{stdout}");
    assert!(stdout.contains("forbid_writes"), "{stdout}");
    assert!(stdout.contains("first_timestamp: 2024-01-15T12:00:00Z"), "{stdout}");
    assert!(stdout.contains("last_timestamp: 2024-01-15T12:00:04Z"), "{stdout}");

    let (code, stdout, stderr) = weave(&["audit", log.to_str().unwrap(), "--format", "json"]);
    assert_eq!(code, 0, "{stderr}");
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect(&stdout);
    assert_eq!(parsed["total_events"], 5);
    assert_eq!(parsed["filtered_events"], 5);
    assert_eq!(parsed["by_decision"]["allowed"], 2);
    assert_eq!(parsed["by_decision"]["denied"], 2);
    assert_eq!(parsed["by_decision"]["error"], 1);
    assert_eq!(parsed["by_approved_by"]["alice"], 1);
    assert_eq!(parsed["by_approved_by"]["bob"], 1);
    assert_eq!(parsed["first_timestamp"], "2024-01-15T12:00:00Z");
    assert_eq!(parsed["last_timestamp"], "2024-01-15T12:00:04Z");
    let top = parsed["top_violations"].as_array().unwrap();
    assert!(!top.is_empty());
    assert_eq!(top[0]["reason"], "forbid_writes");
    assert_eq!(top[0]["count"], 2);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn audit_empty_log_exits_zero() {
    let dir = temp_dir();
    let log = dir.join("empty.jsonl");
    fs::write(&log, "").unwrap();
    let (code, stdout, stderr) = weave(&["audit", log.to_str().unwrap(), "--format", "json"]);
    assert_eq!(code, 0, "{stderr}");
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect(&stdout);
    assert_eq!(parsed["total_events"], 0);
    assert!(parsed["first_timestamp"].is_null());
    assert!(parsed["last_timestamp"].is_null());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn audit_filter_decision_and_fail_on_denied() {
    let dir = temp_dir();
    let log = dir.join("audit.jsonl");
    write_sample_audit_log(&log);

    let (code, stdout, stderr) = weave(&[
        "audit",
        log.to_str().unwrap(),
        "--filter-decision",
        "denied",
        "--format",
        "json",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect(&stdout);
    assert_eq!(parsed["total_events"], 5);
    assert_eq!(parsed["filtered_events"], 2);
    assert_eq!(parsed["filter_decision"], "denied");
    assert_eq!(parsed["by_decision"]["denied"], 2);
    assert_eq!(parsed["by_decision"]["allowed"], 0);

    // --fail-on-denied with denials present → exit 2.
    let (code, _stdout, stderr) = weave(&["audit", log.to_str().unwrap(), "--fail-on-denied"]);
    assert_eq!(code, 2, "{stderr}");

    // Filter to allowed only + --fail-on-denied → matching set has no denied → 0.
    let (code, _stdout, stderr) = weave(&[
        "audit",
        log.to_str().unwrap(),
        "--filter-decision",
        "allowed",
        "--fail-on-denied",
    ]);
    assert_eq!(code, 0, "{stderr}");

    // Unknown filter / format → exit 1.
    let (code, _stdout, stderr) = weave(&[
        "audit",
        log.to_str().unwrap(),
        "--filter-decision",
        "maybe",
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("filter-decision"), "{stderr}");

    let (code, _stdout, stderr) =
        weave(&["audit", log.to_str().unwrap(), "--format", "sarif"]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("format"), "{stderr}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn audit_rejects_malformed_invalid_oversized_and_special_files() {
    let dir = temp_dir();

    // Truncated / malformed JSONL line.
    let planted = "PLANTED-RAW-LINE-CONTENTS-do-not-echo";
    let bad = dir.join("malformed.jsonl");
    fs::write(&bad, format!("{{\"ts\":\"2024-01-15T12:00:00Z\",\"broken\":\n{planted}\n")).unwrap();
    let (code, stdout, stderr) = weave(&["audit", bad.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("line 1"), "{stderr}");
    assert!(!stderr.contains(planted), "echoed raw line: {stderr}");
    assert!(!stdout.contains(planted));

    // Invalid decision value.
    let invalid = dir.join("invalid-decision.jsonl");
    fs::write(
        &invalid,
        r#"{"ts":"2024-01-15T12:00:00Z","transport":"stdio","event":"weave_run","decision":"maybe","duration_ms":1}
"#,
    )
    .unwrap();
    let (code, stdout, stderr) = weave(&["audit", invalid.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("line 1"), "{stderr}");
    assert!(stderr.contains("invalid decision") || stderr.contains("decision"), "{stderr}");
    assert!(!stderr.contains("maybe"), "echoed decision value: {stderr}");
    assert!(!stdout.contains("maybe"));

    // Oversized line (>1 MiB).
    let huge = dir.join("huge.jsonl");
    let mut line = vec![b'A'; 1024 * 1024 + 64];
    line.push(b'\n');
    fs::write(&huge, &line).unwrap();
    let (code, stdout, stderr) = weave(&["audit", huge.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("line 1"), "{stderr}");
    assert!(stderr.contains("limit"), "{stderr}");
    assert!(!stderr.contains(&"A".repeat(40)), "echoed oversized line: {stderr}");
    assert!(!stdout.contains(&"A".repeat(40)));

    // Directory.
    let (code, _stdout, stderr) = weave(&["audit", dir.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    assert!(
        stderr.contains("directory") || stderr.contains("not a regular file"),
        "{stderr}"
    );

    // /dev/zero (character device) — reject immediately, no hang.
    #[cfg(unix)]
    {
        use std::time::Duration;

        let mut child = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args(["audit", "/dev/zero"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn weave audit /dev/zero");
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let (code, stderr) = loop {
            match child.try_wait().expect("try_wait") {
                Some(status) => {
                    let mut err_buf = Vec::new();
                    if let Some(mut err) = child.stderr.take() {
                        use std::io::Read;
                        let _ = err.read_to_end(&mut err_buf);
                    }
                    if let Some(mut out) = child.stdout.take() {
                        use std::io::Read;
                        let mut sink = Vec::new();
                        let _ = out.read_to_end(&mut sink);
                    }
                    break (
                        status.code().unwrap_or(1),
                        String::from_utf8_lossy(&err_buf).into_owned(),
                    );
                }
                None if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                None => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("weave audit hung on /dev/zero for >2s");
                }
            }
        };
        assert_eq!(code, 1, "{stderr}");
        assert!(
            stderr.contains("not a regular file"),
            "{stderr}"
        );
    }

    // FIFO — reject before open(2) hang.
    #[cfg(unix)]
    {
        use std::io::Read;
        use std::time::Duration;

        let fifo = dir.join("audit.fifo");
        let status = Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo");
        assert!(status.success(), "mkfifo failed");

        let mut child = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args(["audit", fifo.to_str().unwrap()])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn weave audit fifo");

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let (code, stderr) = loop {
            match child.try_wait().expect("try_wait") {
                Some(status) => {
                    let mut err_buf = Vec::new();
                    if let Some(mut err) = child.stderr.take() {
                        let _ = err.read_to_end(&mut err_buf);
                    }
                    if let Some(mut out) = child.stdout.take() {
                        let mut sink = Vec::new();
                        let _ = out.read_to_end(&mut sink);
                    }
                    break (
                        status.code().unwrap_or(1),
                        String::from_utf8_lossy(&err_buf).into_owned(),
                    );
                }
                None if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                None => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = fs::remove_file(&fifo);
                    panic!("weave audit hung on FIFO for >2s");
                }
            }
        };
        assert_eq!(code, 1, "FIFO should fail closed: {stderr}");
        assert!(
            stderr.contains("not a regular file"),
            "{stderr}"
        );
        let _ = fs::remove_file(&fifo);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn audit_verify_chain_empty_valid_and_json_schema() {
    let dir = temp_dir();
    let empty = dir.join("empty.jsonl");
    fs::write(&empty, "").unwrap();
    let (code, stdout, stderr) = weave(&[
        "audit",
        empty.to_str().unwrap(),
        "--verify-chain",
        "--format",
        "json",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(parsed["chain_verified"], true);
    assert_eq!(parsed["chain_entries"], 0);
    assert_eq!(parsed["chain_last_seq"], 0);
    assert_eq!(
        parsed["chain_head"],
        weave::AUDIT_CHAIN_GENESIS_HASH
    );

    let log = dir.join("chained.jsonl");
    let head = write_chained_audit_log(&log);
    let (code, stdout, stderr) = weave(&["audit", log.to_str().unwrap(), "--verify-chain"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("chain: verified (3 entries"), "{stdout}");
    assert!(stdout.contains(&head), "{stdout}");

    // Without --verify-chain, chain_* keys are omitted from JSON.
    let (code, stdout, stderr) = weave(&["audit", log.to_str().unwrap(), "--format", "json"]);
    assert_eq!(code, 0, "{stderr}");
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(parsed.get("chain_verified").is_none(), "{stdout}");

    // Unchained historical log fails --verify-chain.
    let plain = dir.join("plain.jsonl");
    write_sample_audit_log(&plain);
    let (code, _stdout, stderr) =
        weave(&["audit", plain.to_str().unwrap(), "--verify-chain"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("line 1"), "{stderr}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn audit_verify_chain_tamper_and_filter_composition() {
    let dir = temp_dir();
    let log = dir.join("chained.jsonl");
    let _ = write_chained_audit_log(&log);
    let original = fs::read_to_string(&log).unwrap();

    // Filter to error-only still verifies the full chain (including denied/allowed).
    let (code, stdout, stderr) = weave(&[
        "audit",
        log.to_str().unwrap(),
        "--verify-chain",
        "--filter-decision",
        "error",
        "--format",
        "json",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(parsed["chain_verified"], true);
    assert_eq!(parsed["total_events"], 3);
    assert_eq!(parsed["filtered_events"], 1);

    // Delete the denied middle line (would be excluded by --filter-decision error)
    // → chain must still fail.
    let lines: Vec<&str> = original.lines().collect();
    fs::write(&log, format!("{}\n{}\n", lines[0], lines[2])).unwrap();
    let (code, stdout, stderr) = weave(&[
        "audit",
        log.to_str().unwrap(),
        "--verify-chain",
        "--filter-decision",
        "error",
    ]);
    assert_eq!(code, 1);
    let blob = format!("{stdout}{stderr}");
    assert!(blob.contains("line 2"), "{blob}");

    // Field tamper zero-echo.
    fs::write(&log, &original).unwrap();
    let secret = "PLANTED-CLI-CHAIN-SECRET";
    let mut planted = original.replace("\"alice\"", &format!("\"{secret}\""));
    // Recompute would be needed for a valid chain; instead just break entry_hash
    // by changing decision without updating hash.
    planted = planted.replacen("\"allowed\"", "\"denied\"", 1);
    fs::write(&log, planted).unwrap();
    let (code, stdout, stderr) =
        weave(&["audit", log.to_str().unwrap(), "--verify-chain"]);
    assert_eq!(code, 1);
    let blob = format!("{stdout}{stderr}");
    assert!(blob.contains("line 1"), "{blob}");
    assert!(!blob.contains(secret), "{blob}");
    assert!(!blob.contains("denied"), "must not echo decision: {blob}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn audit_help_mentions_verify_chain() {
    let (code, stdout, stderr) = weave(&["--help"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("--verify-chain"), "{stdout}");
    assert!(stdout.contains("--expected-head"), "{stdout}");
    assert!(stdout.contains("--anchor"), "{stdout}");
}

#[test]
fn audit_expected_head_and_anchor_cli() {
    let dir = temp_dir();
    let log = dir.join("chained.jsonl");
    let head = write_chained_audit_log(&log);
    let original = fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = original.lines().collect();
    let entry1: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    let h1 = entry1["entry_hash"].as_str().unwrap().to_string();
    let entry2: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
    let h2 = entry2["entry_hash"].as_str().unwrap().to_string();

    // Matching expected-head + mid-chain anchor.
    let (code, stdout, stderr) = weave(&[
        "audit",
        log.to_str().unwrap(),
        "--verify-chain",
        "--expected-head",
        &head,
        "--anchor",
        &format!("1:{h1}"),
        "--format",
        "json",
    ]);
    assert_eq!(code, 0, "{stderr}\n{stdout}");
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(parsed["chain_verified"], true);
    assert_eq!(parsed["chain_last_seq"], 3);
    assert_eq!(parsed["expected_head_verified"], true);
    assert_eq!(parsed["anchor_verified"], true);
    assert!(stdout.contains("\"chain_head\""), "{stdout}");

    // Growing-log checkpoint: anchor on seq 2 while head is seq 3.
    let (code, stdout, stderr) = weave(&[
        "audit",
        log.to_str().unwrap(),
        "--verify-chain",
        "--anchor",
        &format!("2:{h2}"),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("anchor: verified"), "{stdout}");

    // Head mismatch.
    let (code, stdout, stderr) = weave(&[
        "audit",
        log.to_str().unwrap(),
        "--verify-chain",
        "--expected-head",
        &h1,
    ]);
    assert_eq!(code, 1);
    let blob = format!("{stdout}{stderr}");
    assert!(blob.contains("head mismatch"), "{blob}");
    assert!(blob.contains(&h1) && blob.contains(&head), "{blob}");

    // Anchor hash mismatch at seq.
    let (code, stdout, stderr) = weave(&[
        "audit",
        log.to_str().unwrap(),
        "--verify-chain",
        "--anchor",
        &format!("2:{h1}"),
    ]);
    assert_eq!(code, 1);
    let blob = format!("{stdout}{stderr}");
    assert!(blob.contains("anchor hash mismatch"), "{blob}");

    // Truncated below anchor seq (rollback).
    fs::write(&log, format!("{}\n", lines[0])).unwrap();
    let (code, stdout, stderr) = weave(&[
        "audit",
        log.to_str().unwrap(),
        "--verify-chain",
        "--anchor",
        &format!("2:{h2}"),
    ]);
    assert_eq!(code, 1);
    let blob = format!("{stdout}{stderr}");
    assert!(blob.contains("does not reach anchor seq 2"), "{blob}");

    // Empty file: genesis expected-head ok; non-genesis / anchor fail.
    let empty = dir.join("empty.jsonl");
    fs::write(&empty, "").unwrap();
    let (code, _stdout, stderr) = weave(&[
        "audit",
        empty.to_str().unwrap(),
        "--verify-chain",
        "--expected-head",
        weave::AUDIT_CHAIN_GENESIS_HASH,
    ]);
    assert_eq!(code, 0, "{stderr}");
    let (code, stdout, stderr) = weave(&[
        "audit",
        empty.to_str().unwrap(),
        "--verify-chain",
        "--expected-head",
        &head,
    ]);
    assert_eq!(code, 1);
    assert!(format!("{stdout}{stderr}").contains("head mismatch"));
    let (code, stdout, stderr) = weave(&[
        "audit",
        empty.to_str().unwrap(),
        "--verify-chain",
        "--anchor",
        &format!("1:{h1}"),
    ]);
    assert_eq!(code, 1);
    assert!(format!("{stdout}{stderr}").contains("does not reach anchor seq 1"));

    // Malformed + require --verify-chain.
    fs::write(&log, &original).unwrap();
    let (code, _, stderr) = weave(&[
        "audit",
        log.to_str().unwrap(),
        "--expected-head",
        &head,
    ]);
    assert_eq!(code, 1);
    assert!(stderr.contains("--verify-chain"), "{stderr}");
    let (code, _, stderr) = weave(&[
        "audit",
        log.to_str().unwrap(),
        "--verify-chain",
        "--expected-head",
        "sha256:not-hex",
    ]);
    assert_eq!(code, 1);
    assert!(stderr.contains("malformed --expected-head"), "{stderr}");
    for bad in [
        format!("0:{h1}"),
        format!("abc:{h1}"),
        format!("1:sha256:{}", "A".repeat(64)),
        "1".to_string(),
    ] {
        let (code, _, stderr) = weave(&[
            "audit",
            log.to_str().unwrap(),
            "--verify-chain",
            "--anchor",
            &bad,
        ]);
        assert_eq!(code, 1, "bad={bad}");
        assert!(stderr.contains("malformed --anchor"), "{stderr}");
    }

    // Blank lines rejected under --verify-chain.
    fs::write(&log, format!("{}\n\n{}\n", lines[0], lines[1])).unwrap();
    let (code, stdout, stderr) =
        weave(&["audit", log.to_str().unwrap(), "--verify-chain"]);
    assert_eq!(code, 1);
    assert!(
        format!("{stdout}{stderr}").contains("blank"),
        "{stdout}{stderr}"
    );

    // Empty --checkpoint still requires --verify-chain (CLI help contract).
    fs::write(&log, &original).unwrap();
    let empty_ckpt = dir.join("empty-checkpoint.jsonl");
    fs::write(&empty_ckpt, "").unwrap();
    let (code, _, stderr) = weave(&[
        "audit",
        log.to_str().unwrap(),
        "--checkpoint",
        empty_ckpt.to_str().unwrap(),
    ]);
    assert_eq!(code, 1);
    assert!(
        stderr.contains("--verify-chain") && stderr.contains("--checkpoint"),
        "{stderr}"
    );
    let (code, _, stderr) = weave(&[
        "audit",
        log.to_str().unwrap(),
        "--verify-chain",
        "--checkpoint",
        empty_ckpt.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn receipt_sign_verify_gate_round_trip() {
    use std::os::unix::fs::PermissionsExt;

    const SECRET: &str = "PLANTED-CLI-RECEIPT-HMAC-SECRET-do-not-leak";
    const ENV_VAR: &str = "WEAVE_CLI_TEST_RECEIPT_SECRET";

    let dir = temp_dir();
    let script = dir.join("close.wv");
    let policy = dir.join("policy.json");
    let receipt_path = dir.join("receipt.json");
    fs::write(&script, "close_ticket(\"T-1\")\n").unwrap();
    fs::write(
        &policy,
        r#"{ "policy_id": "prod-v1", "require_approval_for_effects": ["irreversible"] }"#,
    )
    .unwrap();

    // Sign with TTL + policy + allow-write.
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "sign",
                script.to_str().unwrap(),
                "--approved-by",
                "alice",
                "--secret-env",
                ENV_VAR,
                "--ttl-secs",
                "300",
                "--policy-id",
                "prod-v1",
                "--allow-write",
                "close_ticket",
                "--tool",
                "name=close_ticket,effect=irreversible,arity=1",
                "--out",
                receipt_path.to_str().unwrap(),
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(stdout.is_empty(), "sign --out should be silent: {stdout}");
    assert!(!stderr.contains(SECRET), "{stderr}");

    let meta = fs::metadata(&receipt_path).unwrap();
    let mode = meta.permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "expected 0600, got {mode:o}");

    // Overwriting an existing world-readable file must still end at 0600.
    let loose = dir.join("loose.json");
    fs::write(&loose, b"stale").unwrap();
    let mut perms = fs::metadata(&loose).unwrap().permissions();
    perms.set_mode(0o644);
    fs::set_permissions(&loose, perms).unwrap();
    assert_eq!(
        fs::metadata(&loose).unwrap().permissions().mode() & 0o777,
        0o644
    );
    let (code, _, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "sign",
                script.to_str().unwrap(),
                "--approved-by",
                "alice",
                "--secret-env",
                ENV_VAR,
                "--ttl-secs",
                "300",
                "--policy-id",
                "prod-v1",
                "--allow-write",
                "close_ticket",
                "--tool",
                "name=close_ticket,effect=irreversible,arity=1",
                "--out",
                loose.to_str().unwrap(),
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        fs::metadata(&loose).unwrap().permissions().mode() & 0o777,
        0o600,
        "overwrite of 0644 must fchmod to 0600"
    );

    let receipt_body = fs::read_to_string(&receipt_path).unwrap();
    let receipt_json: serde_json::Value = serde_json::from_str(&receipt_body).unwrap();
    let signature = receipt_json["signature"].as_str().unwrap().to_string();
    assert_eq!(signature.len(), 64);
    assert!(!receipt_body.contains(SECRET));

    // Verify against plan → exit 0.
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "verify",
                receipt_path.to_str().unwrap(),
                "--plan",
                script.to_str().unwrap(),
                "--secret-env",
                ENV_VAR,
                "--policy-id",
                "prod-v1",
                "--max-ttl-secs",
                "3600",
                "--tool",
                "name=close_ticket,effect=irreversible,arity=1",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(stdout.contains("valid"), "{stdout}");
    assert!(stdout.contains("approved_by alice"), "{stdout}");
    assert!(!stdout.contains(&signature), "{stdout}");
    assert!(!stdout.contains(SECRET));
    assert!(!stderr.contains(SECRET));
    assert!(!stderr.contains(&signature));

    // Accepted by weave gate.
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "gate",
                script.to_str().unwrap(),
                "--policy",
                policy.to_str().unwrap(),
                "--approval-receipt",
                receipt_path.to_str().unwrap(),
                "--approval-secret-env",
                ENV_VAR,
                "--json",
                "--tool",
                "name=close_ticket,effect=irreversible,arity=1",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 0, "{stdout}{stderr}");
    let body: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(body["allowed"], true);
    assert_eq!(body["approved_by"], "alice");
    assert!(!stdout.contains(&signature));
    assert!(!stdout.contains(SECRET));

    // Sign via --plan-hash (from gate JSON) also works.
    let plan_hash = body["plan_hash"].as_str().unwrap();
    let receipt2 = dir.join("receipt2.json");
    let (code, _, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "sign",
                "--plan-hash",
                &format!("sha256:{plan_hash}"),
                "--approved-by",
                "bob",
                "--secret-env",
                ENV_VAR,
                "--expires-at",
                "2099-01-01T00:00:00Z",
                "--policy-id",
                "prod-v1",
                "--allow-write",
                "close_ticket",
                "--out",
                receipt2.to_str().unwrap(),
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 0, "{stderr}");

    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "verify",
                receipt2.to_str().unwrap(),
                "--plan-hash",
                &format!("sha256:{plan_hash}"),
                "--secret-env",
                ENV_VAR,
                "--format",
                "json",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 0, "{stderr}");
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["valid"], true);
    assert_eq!(v["approved_by"], "bob");
    assert!(v.get("signature").is_none());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn receipt_verify_adversarial_fail_closed_zero_echo() {
    const SECRET: &str = "PLANTED-ADV-RECEIPT-SECRET-do-not-leak-99";
    const ENV_VAR: &str = "WEAVE_CLI_TEST_RECEIPT_ADV_SECRET";
    const WRONG: &str = "WRONG-ADV-RECEIPT-SECRET-do-not-leak-00";

    let dir = temp_dir();
    let script = dir.join("w.wv");
    fs::write(&script, "close(\"T-1\")\n").unwrap();

    // Mint a valid receipt via library (fixed expiry) then verify via CLI.
    let (code, stdout, stderr) = weave(&[
        "plan",
        script.to_str().unwrap(),
        "--json",
        "--tool",
        "name=close,effect=irreversible,arity=1",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let plan: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let digest = weave::plan_hash_json(&plan).unwrap();

    let mut receipt = weave::ApprovalReceipt {
        plan_hash: digest.clone(),
        approved_at: "2024-06-01T00:00:00Z".into(),
        approver: Some("alice".into()),
        policy_id: Some("prod-v1".into()),
        allowed_writes: vec!["close".into()],
        signature: None,
        expires_at: Some("2099-01-01T00:00:00Z".into()),
    };
    receipt.sign(SECRET.as_bytes()).unwrap();
    let signature = receipt.signature.clone().unwrap();
    let receipt_path = dir.join("ok.json");
    fs::write(
        &receipt_path,
        serde_json::json!({
            "plan_hash": receipt.plan_hash,
            "approved_at": receipt.approved_at,
            "approver": receipt.approver,
            "policy_id": receipt.policy_id,
            "allowed_writes": receipt.allowed_writes,
            "signature": signature,
            "expires_at": receipt.expires_at,
        })
        .to_string(),
    )
    .unwrap();

    fn assert_no_leak(stdout: &str, stderr: &str, secret: &str, sig: &str) {
        let blob = format!("{stdout}{stderr}");
        assert!(!blob.contains(secret), "leaked secret: {blob}");
        assert!(!blob.contains(sig), "leaked signature: {blob}");
    }

    // Tampered signature → exit 2.
    let mut bad = receipt.clone();
    bad.signature = Some("ab".repeat(32));
    let bad_path = dir.join("bad-sig.json");
    fs::write(
        &bad_path,
        serde_json::json!({
            "plan_hash": bad.plan_hash,
            "approved_at": bad.approved_at,
            "approver": bad.approver,
            "policy_id": bad.policy_id,
            "allowed_writes": bad.allowed_writes,
            "signature": bad.signature,
            "expires_at": bad.expires_at,
        })
        .to_string(),
    )
    .unwrap();
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "verify",
                bad_path.to_str().unwrap(),
                "--plan",
                script.to_str().unwrap(),
                "--secret-env",
                ENV_VAR,
                "--tool",
                "name=close,effect=irreversible,arity=1",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 2, "{stdout}{stderr}");
    assert!(stdout.contains("invalid"), "{stdout}");
    assert_no_leak(&stdout, &stderr, SECRET, &signature);
    assert_no_leak(&stdout, &stderr, SECRET, bad.signature.as_deref().unwrap());

    // Wrong secret → exit 2.
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "verify",
                receipt_path.to_str().unwrap(),
                "--plan-hash",
                &format!("sha256:{digest}"),
                "--secret-env",
                ENV_VAR,
            ])
            .env(ENV_VAR, WRONG)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 2, "{stdout}{stderr}");
    assert_no_leak(&stdout, &stderr, SECRET, &signature);
    assert_no_leak(&stdout, &stderr, WRONG, &signature);

    // Wrong plan hash → exit 2.
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "verify",
                receipt_path.to_str().unwrap(),
                "--plan-hash",
                &format!("sha256:{}", "0".repeat(64)),
                "--secret-env",
                ENV_VAR,
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 2, "{stdout}{stderr}");
    assert_no_leak(&stdout, &stderr, SECRET, &signature);

    // Expired receipt → exit 2.
    let mut expired = receipt.clone();
    expired.expires_at = Some("2020-01-01T00:00:00Z".into());
    expired.sign(SECRET.as_bytes()).unwrap();
    let exp_sig = expired.signature.clone().unwrap();
    let exp_path = dir.join("expired.json");
    fs::write(
        &exp_path,
        serde_json::json!({
            "plan_hash": expired.plan_hash,
            "approved_at": expired.approved_at,
            "approver": expired.approver,
            "policy_id": expired.policy_id,
            "allowed_writes": expired.allowed_writes,
            "signature": exp_sig,
            "expires_at": expired.expires_at,
        })
        .to_string(),
    )
    .unwrap();
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "verify",
                exp_path.to_str().unwrap(),
                "--plan-hash",
                &format!("sha256:{digest}"),
                "--secret-env",
                ENV_VAR,
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 2, "{stdout}{stderr}");
    assert!(stdout.to_lowercase().contains("expir"), "{stdout}");
    assert_no_leak(&stdout, &stderr, SECRET, &exp_sig);

    // Wrong policy_id → exit 2.
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "verify",
                receipt_path.to_str().unwrap(),
                "--plan-hash",
                &format!("sha256:{digest}"),
                "--secret-env",
                ENV_VAR,
                "--policy-id",
                "other-policy",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 2, "{stdout}{stderr}");
    assert!(stdout.contains("policy_id"), "{stdout}");
    assert_no_leak(&stdout, &stderr, SECRET, &signature);

    // TTL exceeds --max-ttl-secs → exit 2.
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "verify",
                receipt_path.to_str().unwrap(),
                "--plan-hash",
                &format!("sha256:{digest}"),
                "--secret-env",
                ENV_VAR,
                "--max-ttl-secs",
                "1",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 2, "{stdout}{stderr}");
    assert!(stdout.to_lowercase().contains("ttl") || stdout.contains("expires"), "{stdout}");
    assert_no_leak(&stdout, &stderr, SECRET, &signature);

    // Unapproved write tool → exit 2.
    // Keep matching plan_hash for close, but set allowed_writes to a
    // non-matching tool and verify against the close plan.
    let mut writes = receipt.clone();
    writes.allowed_writes = vec!["send_email".into()];
    writes.sign(SECRET.as_bytes()).unwrap();
    let wsig = writes.signature.clone().unwrap();
    let wpath = dir.join("writes.json");
    fs::write(
        &wpath,
        serde_json::json!({
            "plan_hash": writes.plan_hash,
            "approved_at": writes.approved_at,
            "approver": writes.approver,
            "policy_id": writes.policy_id,
            "allowed_writes": writes.allowed_writes,
            "signature": wsig,
            "expires_at": writes.expires_at,
        })
        .to_string(),
    )
    .unwrap();
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "verify",
                wpath.to_str().unwrap(),
                "--plan",
                script.to_str().unwrap(),
                "--secret-env",
                ENV_VAR,
                "--tool",
                "name=close,effect=irreversible,arity=1",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 2, "{stdout}{stderr}");
    assert!(stdout.contains("allowed_writes") || stdout.contains("close"), "{stdout}");
    assert_no_leak(&stdout, &stderr, SECRET, &wsig);

    // Malformed JSON with planted secret → exit 1, zero echo.
    let planted = SECRET;
    let malformed = dir.join("malformed.json");
    fs::write(
        &malformed,
        format!(r#"{{"not":"a receipt","secret":"{planted}"}}"#,),
    )
    .unwrap();
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "verify",
                malformed.to_str().unwrap(),
                "--plan-hash",
                &format!("sha256:{digest}"),
                "--secret-env",
                ENV_VAR,
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert_no_leak(&stdout, &stderr, planted, &signature);

    // Mutually exclusive flags → exit 1.
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "sign",
                script.to_str().unwrap(),
                "--plan-hash",
                &format!("sha256:{digest}"),
                "--approved-by",
                "alice",
                "--secret-env",
                ENV_VAR,
                "--tool",
                "name=close,effect=irreversible,arity=1",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(stderr.contains("exactly one") || stderr.contains("mutually"), "{stderr}");
    assert_no_leak(&stdout, &stderr, SECRET, &signature);

    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "sign",
                "--plan-hash",
                &format!("sha256:{digest}"),
                "--approved-by",
                "alice",
                "--secret-env",
                ENV_VAR,
                "--ttl-secs",
                "60",
                "--expires-at",
                "2099-01-01T00:00:00Z",
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(stderr.contains("mutually exclusive"), "{stderr}");
    assert_no_leak(&stdout, &stderr, SECRET, &signature);

    // Missing / empty secret env → exit 1.
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "verify",
                receipt_path.to_str().unwrap(),
                "--plan-hash",
                &format!("sha256:{digest}"),
                "--secret-env",
                ENV_VAR,
            ])
            .env_remove(ENV_VAR)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(stderr.contains("unset"), "{stderr}");
    assert_no_leak(&stdout, &stderr, SECRET, &signature);

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn receipt_rejects_fifo_and_device_without_hanging() {
    use std::time::{Duration, Instant};

    const SECRET: &str = "PLANTED-FIFO-RECEIPT-SECRET";
    const ENV_VAR: &str = "WEAVE_CLI_TEST_RECEIPT_FIFO_SECRET";

    let dir = temp_dir();
    let fifo = dir.join("pipe.fifo");
    mkfifo_cli(&fifo);

    let started = Instant::now();
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "verify",
                fifo.to_str().unwrap(),
                "--plan-hash",
                &format!("sha256:{}", "a".repeat(64)),
                "--secret-env",
                ENV_VAR,
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "hung on FIFO: {:?}",
        started.elapsed()
    );
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(
        stderr.contains("not a regular file") || stderr.contains("unreadable"),
        "{stderr}"
    );
    assert!(!stderr.contains(SECRET));

    // /dev/zero as plan for sign.
    let started = Instant::now();
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "sign",
                "/dev/zero",
                "--approved-by",
                "alice",
                "--secret-env",
                ENV_VAR,
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "hung on /dev/zero: {:?}",
        started.elapsed()
    );
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(!stderr.contains(SECRET));

    // Symlink-to-FIFO as --out.
    let out_fifo = dir.join("out.fifo");
    mkfifo_cli(&out_fifo);
    let started = Instant::now();
    let (code, stdout, stderr) = {
        let output = Command::new(env!("CARGO_BIN_EXE_weave"))
            .args([
                "receipt",
                "sign",
                "--plan-hash",
                &format!("sha256:{}", "a".repeat(64)),
                "--approved-by",
                "alice",
                "--secret-env",
                ENV_VAR,
                "--out",
                out_fifo.to_str().unwrap(),
            ])
            .env(ENV_VAR, SECRET)
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "hung on FIFO --out: {:?}",
        started.elapsed()
    );
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(!stderr.contains(SECRET));

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
fn mkfifo_cli(path: &std::path::Path) {
    use std::ffi::CString;
    let c_path = CString::new(path.to_str().unwrap()).unwrap();
    unsafe extern "C" {
        fn mkfifo(path: *const i8, mode: u32) -> i32;
    }
    let rc = unsafe { mkfifo(c_path.as_ptr(), 0o644) };
    assert_eq!(rc, 0, "mkfifo failed for {}", path.display());
}

#[test]
fn receipt_help_lists_sign_and_verify() {
    let (code, stdout, stderr) = weave(&["--help"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("receipt sign"), "{stdout}");
    assert!(stdout.contains("receipt verify"), "{stdout}");
    assert!(stdout.contains("--secret-env"), "{stdout}");
    assert!(stdout.contains("policy check"), "{stdout}");
    assert!(stdout.contains("policy digest"), "{stdout}");
    assert!(stdout.contains("--expected-digest"), "{stdout}");

    let (code, stdout, stderr) = weave(&["receipt", "--help"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("receipt sign"), "{stdout}");
    assert!(stdout.contains("receipt verify"), "{stdout}");
}

#[test]
fn policy_check_text_json_and_digest_parity_with_gate() {
    let dir = temp_dir();
    let policy = dir.join("policy.json");
    let script = dir.join("s.weave");
    // Exact on-disk bytes; content digest pinned below for weave-mcp / gate parity.
    let body = concat!(
        r#"{ "policy_id": "prod-v1", "forbid_writes": true, "#,
        r#""deny_effects": ["irreversible"], "deny_tools": ["charge"], "#,
        r#""require_approval_for_effects": ["reversible"], "max_calls": 8 }"#
    );
    fs::write(&policy, body).unwrap();
    fs::write(&script, "weather(\"x\")\n").unwrap();

    let expected_digest =
        "sha256:fb4f8f93fef62feef4a9b9f2fdb3dfe93ab169df729454931703b1e6ffce481f";
    // Sanity: digest must match sha256 of the exact UTF-8 bytes (same as
    // weave::sha256_hex_prefixed / weave-mcp reading these bytes).
    {
        let out = Command::new("sha256sum")
            .arg(&policy)
            .output()
            .expect("sha256sum");
        let text = String::from_utf8_lossy(&out.stdout);
        let hex = text.split_whitespace().next().unwrap();
        assert_eq!(format!("sha256:{hex}"), expected_digest, "{text}");
    }

    let (code, stdout, stderr) = weave(&["policy", "check", policy.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("valid: true"), "{stdout}");
    assert!(
        stdout.contains(&format!("policy_digest: {expected_digest}")),
        "{stdout}"
    );
    assert!(stdout.contains("policy_id: prod-v1"), "{stdout}");
    assert!(stdout.contains("forbid_writes: true"), "{stdout}");
    assert!(stdout.contains("deny_effects: 1"), "{stdout}");
    assert!(stdout.contains("deny_tools: 1"), "{stdout}");

    let (code, stdout, stderr) = weave(&[
        "policy",
        "check",
        "--policy",
        policy.to_str().unwrap(),
        "--format",
        "json",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["valid"], true);
    assert_eq!(v["policy_digest"], expected_digest);
    assert_eq!(v["policy_id"], "prod-v1");
    assert_eq!(v["summary"]["forbid_writes"], true);
    assert_eq!(v["summary"]["deny_tools"], 1);

    let (code, stdout, stderr) = weave(&["policy", "digest", policy.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, format!("{expected_digest}\n"));

    // Same content digest as weave gate --policy (shared loader) and as a
    // direct SHA-256 of the on-disk bytes (weave-mcp --policy reads the same).
    let (code, _, stderr) = weave(&[
        "gate",
        script.to_str().unwrap(),
        "--policy",
        policy.to_str().unwrap(),
        "--tool",
        "name=weather,effect=read,arity=1",
    ]);
    assert_eq!(code, 0, "{stderr}");

    let (code, _, stderr) = weave(&[
        "policy",
        "check",
        policy.to_str().unwrap(),
        "--expected-digest",
        expected_digest,
    ]);
    assert_eq!(code, 0, "{stderr}");

    let wrong = format!("sha256:{}", "0".repeat(64));
    let (code, _, stderr) = weave(&[
        "policy",
        "check",
        policy.to_str().unwrap(),
        "--expected-digest",
        &wrong,
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("policy_digest mismatch"), "{stderr}");
    assert!(!stderr.contains(body), "echoed policy body: {stderr}");

    // Malformed --expected-digest with --format json → structured JSON, not plain text.
    let (code, stdout, stderr) = weave(&[
        "policy",
        "check",
        policy.to_str().unwrap(),
        "--format",
        "json",
        "--expected-digest",
        "sha256:not-hex",
    ]);
    assert_eq!(code, 1, "{stdout}{stderr}");
    let v: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|err| panic!("json parse {err}: {stdout}{stderr}"));
    assert_eq!(v["valid"], false);
    assert!(v["error"].as_str().unwrap().contains("malformed"), "{v}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn policy_check_zero_echo_canary_and_control_escape() {
    let dir = temp_dir();
    const CANARY: &str = "SUPER_SECRET_CANARY_999";

    let assert_no_canary = |label: &str, code: i32, stdout: &str, stderr: &str| {
        assert_eq!(code, 1, "{label}: {stdout}{stderr}");
        assert!(!stdout.contains(CANARY), "{label} stdout echoed canary: {stdout}");
        assert!(!stderr.contains(CANARY), "{label} stderr echoed canary: {stderr}");
    };

    // Unknown field name = canary (text + json).
    let policy = dir.join("unknown.json");
    fs::write(&policy, format!(r#"{{ "{CANARY}": true }}"#)).unwrap();
    let (code, stdout, stderr) = weave(&["policy", "check", policy.to_str().unwrap()]);
    assert_no_canary("unknown-text", code, &stdout, &stderr);
    assert!(stderr.contains("unknown field"), "{stderr}");
    let (code, stdout, stderr) = weave(&[
        "policy",
        "check",
        policy.to_str().unwrap(),
        "--format",
        "json",
    ]);
    assert_no_canary("unknown-json", code, &stdout, &stderr);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["valid"], false);

    // Invalid effect value = canary.
    fs::write(
        &policy,
        format!(r#"{{ "deny_effects": ["{CANARY}"] }}"#),
    )
    .unwrap();
    let (code, stdout, stderr) = weave(&["policy", "check", policy.to_str().unwrap()]);
    assert_no_canary("effect-text", code, &stdout, &stderr);
    let (code, stdout, stderr) = weave(&[
        "policy",
        "check",
        policy.to_str().unwrap(),
        "--format",
        "json",
    ]);
    assert_no_canary("effect-json", code, &stdout, &stderr);

    // Duplicate tool entry = canary.
    fs::write(
        &policy,
        format!(r#"{{ "deny_tools": ["{CANARY}", "{CANARY}"] }}"#),
    )
    .unwrap();
    let (code, stdout, stderr) = weave(&["policy", "check", policy.to_str().unwrap()]);
    assert_no_canary("dup-tool-text", code, &stdout, &stderr);
    let (code, stdout, stderr) = weave(&[
        "policy",
        "check",
        policy.to_str().unwrap(),
        "--format",
        "json",
    ]);
    assert_no_canary("dup-tool-json", code, &stdout, &stderr);

    // Duplicate effect entries (valid effect names) — never echo the effect string.
    fs::write(
        &policy,
        r#"{ "deny_effects": ["irreversible", "irreversible"] }"#,
    )
    .unwrap();
    let (code, stdout, stderr) = weave(&["policy", "check", policy.to_str().unwrap()]);
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(stderr.contains("duplicate effect"), "{stderr}");
    assert!(!stderr.contains("irreversible"), "echoed effect: {stderr}");
    assert!(!stdout.contains("irreversible"), "echoed effect: {stdout}");

    // Invalid effect value = canary in require_approval_for_effects.
    fs::write(
        &policy,
        format!(
            r#"{{ "require_approval_for_effects": ["{CANARY}"] }}"#
        ),
    )
    .unwrap();
    let (code, stdout, stderr) = weave(&["policy", "check", policy.to_str().unwrap()]);
    assert_no_canary("dup-effect-text", code, &stdout, &stderr);

    // Filename contains canary — path must not appear in errors.
    let named = dir.join(format!("{CANARY}.json"));
    fs::write(&named, br#"{ "forbid_write": true }"#).unwrap();
    let (code, stdout, stderr) = weave(&["policy", "check", named.to_str().unwrap()]);
    assert_no_canary("filename-text", code, &stdout, &stderr);
    let (code, stdout, stderr) = weave(&[
        "gate",
        dir.join("missing.weave").to_str().unwrap(),
        "--policy",
        named.to_str().unwrap(),
    ]);
    // Gate fails on policy before script; still zero-echo canary.
    assert_no_canary("filename-gate", code, &stdout, &stderr);

    // UTF-8 BOM / invalid UTF-8 / empty tool / oversized / directory.
    let mut bom = vec![0xEF, 0xBB, 0xBF];
    bom.extend_from_slice(br#"{"forbid_writes":true}"#);
    fs::write(&policy, &bom).unwrap();
    let (code, _, stderr) = weave(&["policy", "check", policy.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("BOM"), "{stderr}");

    fs::write(&policy, [0x80, 0x81, 0x82]).unwrap();
    let (code, _, stderr) = weave(&["policy", "check", policy.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("UTF-8"), "{stderr}");

    fs::write(&policy, r#"{ "deny_tools": [""] }"#).unwrap();
    let (code, _, stderr) = weave(&["policy", "check", policy.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("empty tool"), "{stderr}");

    let (code, _, stderr) = weave(&["policy", "check", dir.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("directory"), "{stderr}");
    assert!(!stderr.contains(dir.to_str().unwrap()), "path echoed: {stderr}");

    let big = dir.join("big.json");
    let mut oversized = Vec::with_capacity(1024 * 1024 + 8);
    oversized.extend_from_slice(br#"{"deny_tools":[""#);
    oversized.extend(std::iter::repeat_n(b'a', 1024 * 1024));
    oversized.extend_from_slice(br#""]}"#);
    fs::write(&big, &oversized).unwrap();
    let (code, _, stderr) = weave(&["policy", "check", big.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("1 MiB"), "{stderr}");

    // Declared policy_id with ESC — success path escapes; raw ESC never reaches terminal.
    let ctrl = dir.join("ctrl.json");
    fs::write(
        &ctrl,
        r#"{"policy_id":"evil\u001b[31mRED","forbid_writes":true}"#,
    )
    .unwrap();
    let (code, stdout, stderr) = weave(&["policy", "check", ctrl.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("policy_id: "), "{stdout}");
    assert!(
        !stdout.contains('\u{1b}'),
        "raw ESC leaked into text stdout: {stdout:?}"
    );
    assert!(stdout.contains("\\u{1b}"), "{stdout}");

    // Error path: filename with ESC / NUL must be escaped on stderr (never raw).
    let esc_name = dir.join("evil\u{1b}[31m.json");
    fs::write(&esc_name, br#"{ "forbid_write": true }"#).unwrap();
    let (code, stdout, stderr) = weave(&["policy", "check", esc_name.to_str().unwrap()]);
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(
        !stderr.contains('\u{1b}'),
        "raw ESC on stderr: {stderr:?}"
    );
    assert!(!stdout.contains('\u{1b}'), "raw ESC on stdout: {stdout:?}");
    assert!(!stderr.contains('\0') && !stdout.contains('\0'));

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn policy_gate_tools_file_reject_fifo_fast() {
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let dir = temp_dir();
    let script = dir.join("s.weave");
    fs::write(&script, "weather(\"x\")\n").unwrap();

    let run_fifo = |args: Vec<String>| {
        let fifo = dir.join(format!("pipe-{}.fifo", args[0]));
        mkfifo_cli(&fifo);
        let mut argv: Vec<String> = args;
        // Replace __FIFO__ sentinel with path.
        for a in &mut argv {
            if a == "__FIFO__" {
                *a = fifo.to_str().unwrap().to_string();
            }
        }
        let started = Instant::now();
        let (tx, rx) = mpsc::channel();
        let argv_clone = argv.clone();
        std::thread::spawn(move || {
            let output = Command::new(env!("CARGO_BIN_EXE_weave"))
                .args(&argv_clone)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output()
                .expect("run weave");
            let _ = tx.send((
                output.status.code().unwrap_or(1),
                String::from_utf8_lossy(&output.stdout).to_string(),
                String::from_utf8_lossy(&output.stderr).to_string(),
            ));
        });
        // Process spawn dominates wall time; open itself is O_NONBLOCK. Fail if
        // the child has not exited within 2s (same budget as other FIFO tests).
        let (code, _stdout, stderr) = rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|_| {
                let _ = fs::remove_file(&fifo);
                panic!(
                    "command hung on FIFO: {:?} elapsed={:?}",
                    argv,
                    started.elapsed()
                );
            });
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "FIFO reject too slow: {:?} {:?}",
            argv,
            started.elapsed()
        );
        assert_eq!(code, 1, "{stderr}");
        assert!(
            stderr.contains("regular file")
                || stderr.contains("unreadable")
                || stderr.contains("not a regular"),
            "{stderr}"
        );
        let _ = fs::remove_file(&fifo);
    };

    run_fifo(vec![
        "policy".into(),
        "check".into(),
        "__FIFO__".into(),
    ]);
    run_fifo(vec![
        "gate".into(),
        script.to_str().unwrap().into(),
        "--policy".into(),
        "__FIFO__".into(),
        "--tool".into(),
        "name=weather,effect=read,arity=1".into(),
    ]);
    run_fifo(vec![
        "check".into(),
        script.to_str().unwrap().into(),
        "--tools-file".into(),
        "__FIFO__".into(),
    ]);

    // /dev/zero as --policy must fail closed without hanging.
    let started = Instant::now();
    let (code, _, stderr) = weave(&["policy", "check", "/dev/zero"]);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "hung on /dev/zero: {:?}",
        started.elapsed()
    );
    assert_eq!(code, 1, "{stderr}");

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn trace_out_and_sarif_out_reject_fifo_device_dir_fast() {
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    // Warm the binary so cold-cache exec does not dominate the fail-closed budget.
    let _ = weave(&["--help"]);

    let dir = temp_dir();
    let script = dir.join("s.weave");
    fs::write(&script, "temp = weather(\"Paris\")\nprint(temp)\n").unwrap();

    let run_out = |flag: &str, target: &Path| {
        let args: Vec<String> = if flag == "--trace-out" {
            vec![
                "run".into(),
                script.to_str().unwrap().into(),
                "--tool".into(),
                "name=weather,effect=read,behavior=echo,arity=1".into(),
                "--trace-out".into(),
                target.to_str().unwrap().into(),
            ]
        } else {
            vec![
                "check".into(),
                script.to_str().unwrap().into(),
                "--tool".into(),
                "name=weather,effect=read,arity=1".into(),
                "--sarif-out".into(),
                target.to_str().unwrap().into(),
            ]
        };
        let started = Instant::now();
        let (tx, rx) = mpsc::channel();
        let argv = args.clone();
        std::thread::spawn(move || {
            let output = Command::new(env!("CARGO_BIN_EXE_weave"))
                .args(&argv)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output()
                .expect("run weave");
            let _ = tx.send((
                output.status.code().unwrap_or(1),
                String::from_utf8_lossy(&output.stdout).to_string(),
                String::from_utf8_lossy(&output.stderr).to_string(),
            ));
        });
        // Hang detection: O_NONBLOCK open fails in microseconds; allow a short
        // wall-clock budget for process spawn after the warm-up above.
        let (code, _stdout, stderr) = rx
            .recv_timeout(Duration::from_millis(100))
            .unwrap_or_else(|_| {
                panic!(
                    "{flag} hung on {}: elapsed={:?}",
                    target.display(),
                    started.elapsed()
                );
            });
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "{flag} reject too slow for {}: {:?}",
            target.display(),
            started.elapsed()
        );
        assert_eq!(code, 1, "{flag} {stderr}");
        assert!(
            stderr.contains("regular file")
                || stderr.contains("unwritable")
                || stderr.contains("directory"),
            "{flag} unexpected stderr: {stderr}"
        );
        assert!(!stderr.contains('\u{1b}'), "raw ESC on stderr: {stderr:?}");
    };

    // Named pipe with no reader — must fail closed in <100ms (O_NONBLOCK).
    let fifo = dir.join("out.fifo");
    mkfifo_cli(&fifo);
    run_out("--trace-out", &fifo);
    run_out("--sarif-out", &fifo);
    let _ = fs::remove_file(&fifo);

    // Symlink-to-FIFO.
    let fifo2 = dir.join("target.fifo");
    mkfifo_cli(&fifo2);
    let link = dir.join("link-out");
    symlink(&fifo2, &link).unwrap();
    run_out("--trace-out", &link);
    run_out("--sarif-out", &link);
    let _ = fs::remove_file(&link);
    let _ = fs::remove_file(&fifo2);

    // Character devices.
    run_out("--trace-out", Path::new("/dev/null"));
    run_out("--sarif-out", Path::new("/dev/null"));
    run_out("--trace-out", Path::new("/dev/zero"));
    run_out("--sarif-out", Path::new("/dev/zero"));

    // Directory as the output path itself.
    let out_dir = dir.join("outdir");
    fs::create_dir_all(&out_dir).unwrap();
    run_out("--trace-out", &out_dir);
    run_out("--sarif-out", &out_dir);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn trace_out_and_sarif_out_write_and_truncate() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    fs::write(&script, "temp = weather(\"Paris\")\nprint(temp)\n").unwrap();

    // --trace-out: new file, then overwrite a longer file (no stale trailing bytes).
    let trace = dir.join("trace.json");
    let (code, stdout, stderr) = weave(&[
        "run",
        script.to_str().unwrap(),
        "--tool",
        "name=weather,effect=read,behavior=echo,arity=1",
        "--trace-out",
        trace.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "Paris\n");
    let first = fs::read(&trace).unwrap();
    assert!(!first.is_empty());
    assert!(serde_json::from_slice::<serde_json::Value>(&first).is_ok());

    fs::write(&trace, vec![b'X'; 64_000]).unwrap();
    assert_eq!(fs::metadata(&trace).unwrap().len(), 64_000);
    let (code, _, stderr) = weave(&[
        "run",
        script.to_str().unwrap(),
        "--tool",
        "name=weather,effect=read,behavior=echo,arity=1",
        "--trace-out",
        trace.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    let second = fs::read(&trace).unwrap();
    assert!(second.len() < 64_000, "expected truncation, got {}", second.len());
    assert!(!second.contains(&b'X'), "stale trailing bytes after truncate");
    assert_eq!(second, first);

    // --sarif-out: new nested path + truncate overwrite.
    let sarif_path = dir.join("reports").join("out.sarif");
    let (code, _, stderr) = weave(&[
        "check",
        script.to_str().unwrap(),
        "--tool",
        "name=weather,effect=read,arity=1",
        "--sarif-out",
        sarif_path.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    let sarif_first = fs::read(&sarif_path).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&sarif_first).unwrap();
    assert_sarif_structure(&doc);

    fs::write(&sarif_path, vec![b'Y'; 32_000]).unwrap();
    let (code, _, stderr) = weave(&[
        "check",
        script.to_str().unwrap(),
        "--tool",
        "name=weather,effect=read,arity=1",
        "--sarif-out",
        sarif_path.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    let sarif_second = fs::read(&sarif_path).unwrap();
    assert!(
        sarif_second.len() < 32_000,
        "expected truncation, got {}",
        sarif_second.len()
    );
    assert!(!sarif_second.contains(&b'Y'), "stale trailing bytes after truncate");
    assert_eq!(sarif_second, sarif_first);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn trace_out_and_sarif_out_escape_control_bytes_in_path() {
    let dir = temp_dir();
    let script = dir.join("s.weave");
    fs::write(&script, "temp = weather(\"Paris\")\nprint(temp)\n").unwrap();

    // Point --trace-out at a directory whose name contains ESC so the error
    // path includes the hostile path bytes; stderr must escape them.
    let evil_dir = dir.join("evil\u{1b}[31mRED");
    fs::create_dir_all(&evil_dir).unwrap();

    let (code, stdout, stderr) = weave(&[
        "run",
        script.to_str().unwrap(),
        "--tool",
        "name=weather,effect=read,behavior=echo,arity=1",
        "--trace-out",
        evil_dir.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(
        !stderr.contains('\u{1b}'),
        "raw ESC on stderr: {stderr:?}"
    );
    assert!(!stdout.contains('\u{1b}'));
    assert!(
        stderr.contains("directory") || stderr.contains("\\u{1b}"),
        "{stderr}"
    );

    let (code, stdout, stderr) = weave(&[
        "check",
        script.to_str().unwrap(),
        "--tool",
        "name=weather,effect=read,arity=1",
        "--sarif-out",
        evil_dir.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(
        !stderr.contains('\u{1b}'),
        "raw ESC on stderr: {stderr:?}"
    );
    assert!(!stdout.contains('\u{1b}'));

    let _ = fs::remove_dir_all(&dir);
}
