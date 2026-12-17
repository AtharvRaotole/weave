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
    let allowed = ["calls", "min_calls", "max_calls", "stages", "max_effect", "may_write"];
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
        stderr.contains("unknown deny_effects") || stderr.contains("ireversible"),
        "{stderr}"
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
