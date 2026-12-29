use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use weave::{CancelToken, Effect, Engine, IsolatedJob, PredictedCall, ToolSpec, Value};

fn reg(engine: &mut Engine, name: &str, effect: Effect, calls: Arc<Mutex<Vec<String>>>, delay: Duration) {
    let label = name.to_string();
    let logged = label.clone();
    engine.register(name, ToolSpec::effect(effect).with_arity(1), move |args, _kwargs| {
        calls.lock().unwrap().push(format!("{logged}:{}", args[0]));
        if !delay.is_zero() {
            thread::sleep(delay);
        }
        Ok(Value::str(format!("out-{label}-{}", args[0].as_str().unwrap_or("?"))))
    });
}

#[test]
fn arithmetic_fstring_if_and_for() {
    let mut engine = Engine::new();
    engine.register("fetch", ToolSpec::effect(Effect::Read).with_arity(1), |args, _| {
        Ok(Value::str(format!("v:{}", args[0].as_str().unwrap())))
    });
    let result = engine
        .run(
            r#"
city = "Paris"
temp = fetch(city)
label = f"{city} is {temp}"
if temp.startswith("v:"):
    shown = label.upper()
else:
    shown = "missing"
total = 0
for n in [1, 2, 3]:
    total = total + n
pair = {"city": city, "n": total}
"#,
        )
        .unwrap();
    assert_eq!(result.bindings["shown"], Value::str("PARIS IS V:PARIS"));
    assert_eq!(result.bindings["total"], Value::int(6));
    assert_eq!(
        result.bindings["pair"],
        Value::Dict(vec![
            (Value::str("city"), Value::str("Paris")),
            (Value::str("n"), Value::int(6)),
        ])
    );
}

#[test]
fn string_affix_lists_match_any_string_and_reject_bad_arguments() {
    for method in ["startswith", "endswith"] {
        for (argument, expected) in [
            ("\"aba\"", true),
            ("[\"no\", \"aba\"]", true),
            ("[\"no\", \"missing\"]", false),
            ("[]", false),
            ("[\"\"]", true),
        ] {
            let source = format!("answer = \"aba\".{method}({argument})\n");
            let result = Engine::new().run(&source).unwrap();
            assert_eq!(result.bindings["answer"], Value::Bool(expected), "{source}");
        }
        for argument in ["[1]", "[\"no\", 1]", "1", "None", "\"a\", 1"] {
            let source = format!("answer = \"aba\".{method}({argument})\n");
            let error = Engine::new().run(&source).unwrap_err().to_string();
            assert!(error.contains(method), "{error}");
            assert!(!error.contains('\n'), "{error}");
        }
        let zero = Engine::new()
            .run(&format!("answer = \"aba\".{method}()\n"))
            .unwrap_err()
            .to_string();
        assert!(zero.contains(&format!("{method}() takes 1 argument")), "{zero}");
        assert!(!zero.contains("slice"), "{zero}");
        let extra = Engine::new()
            .run(&format!("answer = \"aba\".{method}(\"a\", 0)\n"))
            .unwrap_err()
            .to_string();
        assert!(extra.contains("start/end slices are not supported"), "{extra}");
    }
}

#[test]
fn static_errors_are_short() {
    let mut engine = Engine::new();
    engine.register("fetch", ToolSpec::effect(Effect::Read).with_arity(1), |_, _| Ok(Value::Null));
    let errors = engine.check("import os\nserch(\"x\")\nprint(missing)\n");
    let text = errors.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("\n");
    assert!(text.contains("`import` is not supported"), "{text}");
    assert!(text.contains("unknown tool `serch`"), "{text}");
    assert!(text.contains("did you mean `fetch`"), "{text}");
    assert!(text.contains("name `missing` is used before assignment"), "{text}");
    let arity = engine.check("fetch(\"a\", \"b\")\n");
    assert!(arity[0].to_string().contains("takes 1 argument"));
}

#[test]
fn namespaced_tool_calls_point_at_the_bare_name() {
    // Seen live: GPT-4.1 wrote `functions.get_order(oid)` (its JSON tool-calling namespace).
    let mut engine = Engine::new();
    engine.register("fetch", ToolSpec::effect(Effect::Read).with_arity(1), |_, _| Ok(Value::Null));
    let errors = engine.check("x = functions.fetch(\"a\")\nwhile True:\n  pass\n");
    let text = errors.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("\n");
    assert!(text.contains("`functions.fetch` is not defined"), "{text}");
    assert!(text.contains("call `fetch(...)` without the `functions.` prefix"), "{text}");
    assert!(!text.contains("used before assignment"), "{text}");
    // `max(..., key=lambda ...)` (seen on the held-out suite) now runs; a
    // lambda anywhere else says where lambdas are supported.
    assert!(engine.check("pairs = [[1, \"a\"]]\nbest = max(pairs, key=lambda p: p[0])\n").is_empty());
    let errors = engine.check("f = [lambda p: p]\n");
    let text = errors.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("\n");
    assert!(text.contains("only supported as `key=`"), "{text}");
    assert!(text.contains("write a `def` helper"), "{text}");
    let plain = Engine::new();
    let sorted = plain.run("p = [[3, \"b\"], [1, \"a\"], [1, \"0\"]]\ns = sorted(p)\nm = max(p)\n").unwrap();
    assert_eq!(sorted.bindings["s"].to_string(), "[[1, '0'], [1, 'a'], [3, 'b']]");
    assert_eq!(sorted.bindings["m"].to_string(), "[3, 'b']");
    // Methods on values are still checked as before.
    let ok = engine.check("x = fetch(\"a\")\ny = x.get(\"k\")\n");
    assert!(ok.is_empty(), "{ok:?}");
}

#[test]
fn independent_reads_overlap() {
    let mut engine = Engine::new();
    let delay = Duration::from_millis(150);
    let calls = Arc::new(Mutex::new(Vec::new()));
    reg(&mut engine, "slow", Effect::Read, calls.clone(), delay);
    let started = Instant::now();
    let result = engine
        .run(
            r#"
a = slow("a")
b = slow("b")
c = slow("c")
print(a)
print(b)
print(c)
"#,
        )
        .unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(350),
        "parallel reads took {elapsed:?}, expected them to overlap"
    );
    assert_eq!(
        result.stdout(),
        "out-slow-a\nout-slow-b\nout-slow-c\n"
    );
    let replay = engine.replay(
        r#"
a = slow("a")
b = slow("b")
c = slow("c")
print(a)
print(b)
print(c)
"#,
        &result.trace,
    ).unwrap();
    assert_eq!(replay.stdout(), result.stdout());
    assert_eq!(replay.bindings, result.bindings);
    assert_eq!(replay.trace, result.trace);
    assert!(calls.lock().unwrap().len() == 3, "replay must not call tools");
}

#[test]
fn sequential_baseline_is_slower_than_weave() {
    let delay = Duration::from_millis(80);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let sequential = {
        let calls = calls.clone();
        let run_one = |label: &str| {
            calls.lock().unwrap().push(label.to_string());
            thread::sleep(delay);
            format!("out-{label}")
        };
        let started = Instant::now();
        let _ = (run_one("a"), run_one("b"), run_one("c"));
        started.elapsed()
    };
    calls.lock().unwrap().clear();
    let mut engine = Engine::new();
    reg(&mut engine, "slow", Effect::Read, calls, delay);
    let started = Instant::now();
    engine
        .run("a = slow(\"a\")\nb = slow(\"b\")\nc = slow(\"c\")\n")
        .unwrap();
    let parallel = started.elapsed();
    assert!(
        parallel * 2 < sequential,
        "weave {parallel:?} was not faster than sequential {sequential:?}"
    );
}

#[test]
fn irreversible_waits_until_finish_and_stays_ordered() {
    let mut engine = Engine::new();
    let log = Arc::new(Mutex::new(Vec::new()));
    let read_log = log.clone();
    engine.register("read", ToolSpec::effect(Effect::Read).with_arity(1), move |args, _| {
        read_log
            .lock()
            .unwrap()
            .push(format!("read:{}", args[0].as_str().unwrap()));
        Ok(Value::str("data"))
    });
    let send_log = log.clone();
    engine.register("send", ToolSpec::effect(Effect::Irreversible).with_arity(1), move |args, _| {
        send_log
            .lock()
            .unwrap()
            .push(format!("send:{}", args[0].as_str().unwrap()));
        Ok(Value::Null)
    });
    let mut session = engine.session();
    session.push("x = read(\"a\")\n").unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && log.lock().unwrap().is_empty() {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(log.lock().unwrap().as_slice(), ["read:a"], "read should start before finish");
    session.push("send(\"b\")\n").unwrap();
    thread::sleep(Duration::from_millis(80));
    assert_eq!(log.lock().unwrap().as_slice(), ["read:a"], "irreversible must wait for finish");
    let result = session.finish().unwrap();
    assert_eq!(log.lock().unwrap().as_slice(), ["read:a", "send:b"]);
    assert_eq!(result.trace.events.len(), 2);
    assert_eq!(result.trace.events[1].effect, "irreversible");
}

#[test]
fn short_circuit_skips_the_second_call() {
    let mut engine = Engine::new();
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = calls.clone();
    engine.register("flag", ToolSpec::effect(Effect::Pure).with_arity(0), move |_, _| {
        seen.lock().unwrap().push("flag".into());
        Ok(Value::Bool(false))
    });
    let seen = calls.clone();
    engine.register("later", ToolSpec::effect(Effect::Pure).with_arity(0), move |_, _| {
        seen.lock().unwrap().push("later".into());
        Ok(Value::int(1))
    });
    let result = engine.run("x = flag() and later()\n").unwrap();
    assert_eq!(result.bindings["x"], Value::Bool(false));
    assert_eq!(calls.lock().unwrap().as_slice(), ["flag"]);
    assert_eq!(result.trace.events.len(), 1);
}

#[test]
fn parallel_for_overlaps_reads() {
    let mut engine = Engine::new();
    let delay = Duration::from_millis(120);
    let calls = Arc::new(Mutex::new(Vec::new()));
    reg(&mut engine, "slow", Effect::Read, calls, delay);
    let started = Instant::now();
    let result = engine
        .run(
            r#"
for city in ["a", "b", "c"]:
    print(slow(city))
"#,
        )
        .unwrap();
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_millis(300), "loop took {elapsed:?}");
    assert_eq!(result.stdout(), "out-slow-a\nout-slow-b\nout-slow-c\n");
}

#[test]
fn replay_detects_divergence() {
    let mut engine = Engine::new();
    engine.register("fetch", ToolSpec::effect(Effect::Read).with_arity(1), |args, _| {
        Ok(Value::str(args[0].as_str().unwrap()))
    });
    let result = engine.run("x = fetch(\"a\")\n").unwrap();
    let err = engine.replay("x = fetch(\"b\")\n", &result.trace).unwrap_err();
    assert!(err.to_string().contains("replay diverged"), "{err}");
}

#[test]
fn streaming_runs_completed_statement_before_the_rest_arrives() {
    let mut engine = Engine::new();
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    engine.register("go", ToolSpec::effect(Effect::Read).with_arity(0), move |_, _| {
        seen.lock().unwrap().push("go");
        Ok(Value::int(1))
    });
    let mut session = engine.session();
    session.push("x = go()\n").unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && log.lock().unwrap().is_empty() {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(log.lock().unwrap().as_slice(), ["go"]);
    let result = session.finish().unwrap();
    assert_eq!(result.bindings["x"], Value::int(1));
}

#[test]
fn untagged_tool_is_irreversible() {
    let mut engine = Engine::new();
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    engine.register("send", ToolSpec::default().with_arity(0), move |_, _: BTreeMap<String, Value>| {
        seen.lock().unwrap().push("send");
        Ok(Value::Null)
    });
    let mut session = engine.session();
    session.push("send()\n").unwrap();
    thread::sleep(Duration::from_millis(50));
    assert!(log.lock().unwrap().is_empty());
    session.finish().unwrap();
    assert_eq!(log.lock().unwrap().as_slice(), ["send"]);
}

#[test]
fn reversible_runs_before_program_completes() {
    let mut engine = Engine::new();
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    engine.register("undoable", ToolSpec::effect(Effect::Reversible).with_arity(0), move |_, _| {
        seen.lock().unwrap().push("undoable");
        Ok(Value::int(7))
    });
    let mut session = engine.session();
    session.push("x = undoable()\n").unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && log.lock().unwrap().is_empty() {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(log.lock().unwrap().as_slice(), ["undoable"]);
    let result = session.finish().unwrap();
    assert_eq!(result.bindings["x"], Value::int(7));
    assert_eq!(result.trace.events[0].effect, "reversible");
}

#[test]
fn errors_include_a_fix_hint() {
    let mut engine = Engine::new();
    engine.register("fetch", ToolSpec::effect(Effect::Read).with_arity(1), |_, _| Ok(Value::Null));
    let text = engine
        .check("serch(\"x\")\nprint(missing)\n")
        .into_iter()
        .map(|d| d.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("L1:C1:"), "{text}");
    assert!(text.contains("hint: did you mean `fetch`?"), "{text}");
    assert!(text.contains("hint: assign `missing`"), "{text}");
}

#[test]
fn try_except_catches_tool_errors_and_replays() {
    let mut engine = Engine::new();
    engine.register("fetch", ToolSpec::effect(Effect::Read).with_arity(1), |args, _| {
        let key = args[0].as_str().unwrap();
        if key == "missing" {
            Err("not found".into())
        } else {
            Ok(Value::str(key))
        }
    });
    let source = r#"
try:
    value = fetch("missing")
except ToolError as err:
    value = "fallback"
    reason = err
"#;
    let result = engine.run(source).unwrap();
    assert_eq!(result.bindings["value"], Value::str("fallback"));
    assert!(result.bindings["reason"].as_str().unwrap().contains("not found"));
    let replayed = engine.replay(source, &result.trace).unwrap();
    assert_eq!(replayed.bindings["value"], result.bindings["value"]);
    assert_eq!(replayed.bindings["reason"], result.bindings["reason"]);
}

#[test]
fn bare_except_catches_runtime_errors() {
    let engine = Engine::new();
    let result = engine
        .run("try:\n    bad = [1][3]\nexcept:\n    bad = 0\n")
        .unwrap();
    assert_eq!(result.bindings["bad"], Value::int(0));
}

#[test]
fn tool_timeout_and_retry_are_honored() {
    let mut engine = Engine::new();
    engine.register(
        "slow",
        ToolSpec::effect(Effect::Pure).with_arity(0).with_timeout(Duration::from_millis(30)),
        |_, _| {
            thread::sleep(Duration::from_millis(200));
            Ok(Value::int(1))
        },
    );
    let started = Instant::now();
    let err = engine.run("slow()\n").unwrap_err();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(150) && err.to_string().contains("timed out"),
        "elapsed={elapsed:?} err={err}"
    );
    assert!(err.to_string().contains("hint:"), "{err}");

    let mut engine = Engine::new();
    let tries = Arc::new(Mutex::new(0u32));
    let seen = tries.clone();
    engine.register(
        "flaky",
        ToolSpec::effect(Effect::Pure).with_arity(0).with_retries(2),
        move |_, _| {
            let mut n = seen.lock().unwrap();
            *n += 1;
            if *n < 3 {
                Err("not yet".into())
            } else {
                Ok(Value::int(9))
            }
        },
    );
    let result = engine.run("x = flaky()\n").unwrap();
    assert_eq!(result.bindings["x"], Value::int(9));
    assert_eq!(*tries.lock().unwrap(), 3);
}

#[test]
fn cancel_prevents_irreversible_tool() {
    let mut engine = Engine::new();
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    engine.register("send", ToolSpec::default().with_arity(0), move |_, _| {
        seen.lock().unwrap().push("sent");
        Ok(Value::Null)
    });
    let mut session = engine.session();
    session.push("send()\n").unwrap();
    thread::sleep(Duration::from_millis(40));
    session.cancel();
    let err = session.finish().unwrap_err();
    assert!(err.to_string().contains("cancelled"), "{err}");
    assert!(log.lock().unwrap().is_empty(), "cancelled send still ran");
}

#[test]
fn async_timeout_drops_the_in_flight_call() {
    let mut engine = Engine::new();
    let dropped = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    let dropped_flag = dropped.clone();
    let finished_flag = finished.clone();
    engine.register_async(
        "slow",
        ToolSpec::effect(Effect::Read).with_arity(0).with_timeout(Duration::from_millis(40)),
        move |_args, _kwargs, token: CancelToken| {
            let dropped_flag = dropped_flag.clone();
            let finished_flag = finished_flag.clone();
            async move {
                struct Mark(Arc<AtomicBool>);
                impl Drop for Mark {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let _mark = Mark(dropped_flag);
                tokio::select! {
                    _ = token.cancelled() => Err("cancelled".into()),
                    _ = tokio::time::sleep(Duration::from_millis(400)) => {
                        finished_flag.store(true, Ordering::SeqCst);
                        Ok(Value::int(1))
                    }
                }
            }
        },
    );
    let started = Instant::now();
    let err = engine.run("slow()\n").unwrap_err();
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_millis(200), "elapsed={elapsed:?} err={err}");
    assert!(err.to_string().contains("timed out"), "{err}");
    assert!(dropped.load(Ordering::SeqCst), "async call was not dropped");
    assert!(!finished.load(Ordering::SeqCst), "async call ran to completion");
}

#[test]
fn cooperative_timeout_signals_the_token() {
    let mut engine = Engine::new();
    let saw_cancel = Arc::new(AtomicBool::new(false));
    let flag = saw_cancel.clone();
    engine.register_cooperative(
        "slow",
        ToolSpec::effect(Effect::Read).with_arity(0).with_timeout(Duration::from_millis(40)),
        move |_args, _kwargs, token: CancelToken| {
            let started = std::time::Instant::now();
            while started.elapsed() < Duration::from_millis(400) {
                if token.is_cancelled() {
                    flag.store(true, Ordering::SeqCst);
                    return Err("stopped".into());
                }
                thread::sleep(Duration::from_millis(5));
            }
            Ok(Value::int(1))
        },
    );
    let started = Instant::now();
    let err = engine.run("slow()\n").unwrap_err();
    assert!(started.elapsed() < Duration::from_millis(200), "{err}");
    let deadline = Instant::now() + Duration::from_millis(200);
    while Instant::now() < deadline && !saw_cancel.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(saw_cancel.load(Ordering::SeqCst), "tool never observed cancellation");
}

#[test]
fn extra_builtins_and_methods() {
    let engine = Engine::new();
    let result = engine
        .run(
            r#"
nums = [3, 1, 2]
ordered = sorted(nums)
total = sum(nums)
pairs = list(zip(ordered, reversed(ordered)))
title = "paris".title()
found = title.find("is")
items = {"b": 1, "a": 2}.items()
"#,
        )
        .unwrap();
    assert_eq!(result.bindings["ordered"], Value::List(vec![Value::int(1), Value::int(2), Value::int(3)]));
    assert_eq!(result.bindings["total"], Value::int(6));
    assert_eq!(result.bindings["title"], Value::str("Paris"));
    assert_eq!(result.bindings["found"], Value::int(3));
    assert_eq!(
        result.bindings["pairs"],
        Value::List(vec![
            Value::List(vec![Value::int(1), Value::int(3)]),
            Value::List(vec![Value::int(2), Value::int(2)]),
            Value::List(vec![Value::int(3), Value::int(1)]),
        ])
    );
    match &result.bindings["items"] {
        Value::List(rows) => assert_eq!(rows.len(), 2),
        other => panic!("items was {other}"),
    }
}

#[test]
fn isolated_timeout_kills_the_job() {
    let mut engine = Engine::new();
    let killed = Arc::new(AtomicBool::new(false));
    let flag = killed.clone();
    engine.register_isolated(
        "slow",
        ToolSpec::effect(Effect::Read).with_arity(0).with_timeout(Duration::from_millis(40)),
        move |_args, _kwargs| {
            let flag = flag.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            let rx = Arc::new(Mutex::new(rx));
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(400));
                let _ = tx.send(Ok(Value::str("late")));
            });
            let wait_rx = rx.clone();
            Ok(IsolatedJob::new(
                move || {
                    wait_rx
                        .lock()
                        .expect("rx")
                        .recv()
                        .unwrap_or_else(|_| Err("worker gone".into()))
                },
                move || flag.store(true, Ordering::SeqCst),
            ))
        },
    );
    let started = Instant::now();
    let err = engine.run("slow()\n").unwrap_err();
    assert!(started.elapsed() < Duration::from_millis(200), "{err} elapsed={:?}", started.elapsed());
    assert!(err.to_string().contains("timed out"), "{err}");
    assert!(killed.load(Ordering::SeqCst), "kill was not called");
}

#[test]
fn speculation_serves_pure_calls_and_rejects_irreversible() {
    let mut engine = Engine::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    engine.register("search", ToolSpec::effect(Effect::Pure).with_arity(1), move |args, _| {
        seen.fetch_add(1, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(30));
        Ok(args[0].clone())
    });
    engine.register("pay", ToolSpec::effect(Effect::Irreversible).with_arity(1), |_args, _| {
        Ok(Value::str("paid"))
    });
    let cache = engine.speculate(&[
        PredictedCall::new("search", vec![Value::str("q")]),
        PredictedCall::new("pay", vec![Value::str("x")]),
        PredictedCall::new("missing", vec![Value::str("x")]),
    ]);
    let result = engine
        .run_with("a = search(\"q\")\nb = search(\"z\")\nprint(a)\n", Some(&cache))
        .unwrap();
    assert_eq!(result.stdout(), "q\n");
    let stats = result.speculation.expect("stats");
    assert_eq!(stats.started, 1, "{stats:?}");
    assert_eq!(stats.hits, 1, "{stats:?}");
    assert_eq!(stats.misses, 1, "{stats:?}");
    assert_eq!(stats.wasted, 0, "{stats:?}");
    assert_eq!(stats.rejected, 2, "{stats:?}");
    assert_eq!(stats.hit_rate(), 0.5);
    assert_eq!(calls.load(Ordering::SeqCst), 2, "a hit must not call the tool again");
}

#[test]
fn augmented_assignment_in_a_loop_is_carried() {
    let engine = Engine::new();
    let src = "n = 0\nfor a in range(3):\n    n += 1\nk = 0\nfor a in range(3):\n    for b in range(4):\n        k += 1\nprint(n, k)\n";
    assert_eq!(engine.run(src).unwrap().stdout(), "3 12\n");
}

#[test]
fn list_append_and_extend_on_a_name_accumulate_in_loops() {
    let mut engine = Engine::new();
    engine.register("priority", ToolSpec::effect(Effect::Read).with_arity(1), |args, _| {
        let id = args[0].as_str().unwrap();
        Ok(Value::str(if id == "t8" || id == "t16" { "high" } else { "low" }))
    });
    let source = r#"
high = []
for t in ["t4", "t8", "t15", "t16"]:
    if priority(t) == "high":
        high.append(t)
high.extend(["x"])
out = ",".join(high)
"#;
    let result = engine.run(source).unwrap();
    assert_eq!(result.bindings["out"], Value::str("t8,t16,x"));
    let replayed = engine.replay(source, &result.trace).unwrap();
    assert_eq!(replayed.bindings["out"], result.bindings["out"]);
}

#[test]
fn append_on_a_non_name_is_still_an_error() {
    let engine = Engine::new();
    let err = engine.run("d = {\"k\": []}\nd[\"k\"].append(1)\n").unwrap_err();
    assert!(err.to_string().contains("append"), "{err}");
}

#[test]
fn parse_json_reads_tool_text() {
    let mut engine = Engine::new();
    engine.register("read", ToolSpec::effect(Effect::Read).with_arity(1), |_, _| {
        Ok(Value::str(r#"{"name": "weave", "version": "1.4.2", "tags": [1, 2.5, null, true]}"#))
    });
    let result = engine
        .run("cfg = parse_json(read(\"config.json\"))\nv = \"v\" + cfg[\"version\"]\nn = len(cfg[\"tags\"])\n")
        .unwrap();
    assert_eq!(result.bindings["v"], Value::str("v1.4.2"));
    assert_eq!(result.bindings["n"], Value::int(4));
    let err = engine.run("x = parse_json(\"{bad\")\n").unwrap_err();
    assert!(err.to_string().contains("invalid JSON"), "{err}");
    let caught = engine.run("try:\n    x = parse_json(\"[\")\nexcept:\n    x = 0\n").unwrap();
    assert_eq!(caught.bindings["x"], Value::int(0));
}

#[test]
fn str_splitlines() {
    let engine = Engine::new();
    let result = engine.run("xs = \"a\\r\\nb\\n\\nc\\n\".splitlines()\n").unwrap();
    assert_eq!(
        result.bindings["xs"],
        Value::List(vec![Value::str("a"), Value::str("b"), Value::str(""), Value::str("c")])
    );
}

fn run_src(engine: &Engine, src: &str) -> weave::RunResult {
    engine.run(src).unwrap_or_else(|e| panic!("{e}\n---\n{src}"))
}

#[test]
fn break_and_continue_follow_python() {
    let engine = Engine::new();
    let r = run_src(&engine, "out = []\nfor x in [1, 2, 3, 4, 5, 6]:\n    if x % 2 == 0:\n        continue\n    if x > 4:\n        break\n    out.append(x)\n");
    assert_eq!(r.bindings["out"], Value::List(vec![Value::int(1), Value::int(3)]));
    assert!(r.bindings.keys().all(|k| !k.starts_with("__weave_")), "{:?}", r.bindings.keys());
    // Nested loops: inner break leaves only the inner loop.
    let r = run_src(&engine, "pairs = []\nfor a in [1, 2, 3]:\n    if a == 3:\n        break\n    for b in [10, 20, 30]:\n        if b == 20:\n            break\n        pairs.append(a * b)\n");
    assert_eq!(r.bindings["pairs"], Value::List(vec![Value::int(10), Value::int(20)]));
    // Break inside try, continue inside except.
    let r = run_src(&engine, "n = 0\nfor s in [\"1\", \"x\", \"3\", \"stop\", \"5\"]:\n    try:\n        if s == \"stop\":\n            break\n        n += int(s)\n    except:\n        continue\nprint(n)\n");
    assert_eq!(r.stdout(), "4\n");
    // Prints after a break never happen.
    let r = run_src(&engine, "for i in range(5):\n    print(i)\n    if i == 1:\n        break\n    print(\"after\", i)\n");
    assert_eq!(r.stdout(), "0\nafter 0\n1\n");
}

#[test]
fn break_outside_a_loop_is_a_static_error() {
    let engine = Engine::new();
    let err = engine.check("break\n");
    assert!(err.iter().any(|d| d.to_string().contains("`break` outside a loop")), "{err:?}");
    let err = engine.check("if True:\n    continue\n");
    assert!(err.iter().any(|d| d.to_string().contains("`continue` outside a loop")), "{err:?}");
}

#[test]
fn loops_with_break_stop_calling_tools_and_replay() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let calls = Arc::new(AtomicUsize::new(0));
    let mut engine = Engine::new();
    let c = calls.clone();
    engine.register("page", ToolSpec::effect(Effect::Read).with_arity(1), move |args, _| {
        c.fetch_add(1, Ordering::SeqCst);
        let n = match &args[0] { Value::Int(n) => *n, _ => 0 };
        Ok(Value::str(if n == 3 { "# Title" } else { "text" }))
    });
    let src = "heading = \"\"\nfor n in range(10):\n    line = page(n)\n    if line.startswith(\"# \"):\n        heading = line[2:]\n        break\nprint(heading)\n";
    let r = run_src(&engine, src);
    assert_eq!(r.stdout(), "Title\n");
    assert_eq!(calls.load(Ordering::SeqCst), 4, "iterations after break must not call tools");
    let replayed = engine.replay(src, &r.trace).unwrap();
    assert_eq!(replayed.stdout(), "Title\n");
}

#[test]
fn str_split_and_rsplit_with_maxsplit_match_python() {
    let engine = Engine::new();
    let cases: &[(&str, &[&str])] = &[
        ("\"a,b,c,d\".split(\",\")", &["a", "b", "c", "d"]),
        ("\"a,b,c,d\".rsplit(\",\")", &["a", "b", "c", "d"]),
        ("\"a,b,c,d\".split(\",\", 1)", &["a", "b,c,d"]),
        ("\"a,b,c,d\".rsplit(\",\", 1)", &["a,b,c", "d"]),
        ("\"a,b,c,d\".split(\",\", 0)", &["a,b,c,d"]),
        ("\"a,b,c,d\".rsplit(\",\", 0)", &["a,b,c,d"]),
        ("\"a,b,c,d\".split(\",\", -1)", &["a", "b", "c", "d"]),
        ("\"a,b,c,d\".rsplit(\",\", -1)", &["a", "b", "c", "d"]),
        ("\"  a  b \\t c  \".split()", &["a", "b", "c"]),
        ("\"  a  b \\t c  \".rsplit()", &["a", "b", "c"]),
        ("\"  a  b \\t c  \".split(None, 1)", &["a", "b \t c  "]),
        ("\"  a  b \\t c  \".rsplit(None, 1)", &["  a  b", "c"]),
        ("\"  a  b \\t c  \".split(None, 0)", &["a  b \t c  "]),
        ("\"  a  b \\t c  \".rsplit(None, 0)", &["  a  b \t c"]),
        ("\"k=v=w\".split(\"=\", 1)", &["k", "v=w"]),
        ("\"k=v=w\".rsplit(\"=\", 1)", &["k=v", "w"]),
        ("\"a::b::c\".split(\"::\", 5)", &["a", "b", "c"]),
        ("\"a::b::c\".rsplit(\"::\", 5)", &["a", "b", "c"]),
        ("\"\".split(\",\")", &[""]),
        ("\"\".rsplit(\",\")", &[""]),
        ("\"   \".split()", &[]),
        ("\"   \".rsplit()", &[]),
    ];
    for (expr, want) in cases {
        let result = run_src(&engine, &format!("xs = {expr}\n"));
        let want = Value::List(want.iter().map(|s| Value::str(*s)).collect());
        assert_eq!(result.bindings["xs"], want, "{expr}");
    }
}

#[test]
fn split_accepts_sep_and_maxsplit_keywords() {
    let engine = Engine::new();
    let result = run_src(
        &engine,
        "a = \"[FILE] my notes.txt\".split(maxsplit=1)\nb = \"k=v=w\".rsplit(sep=\"=\", maxsplit=1)\nc = \"x,y\".split(sep=\",\")\n",
    );
    assert_eq!(result.bindings["a"], Value::List(vec![Value::str("[FILE]"), Value::str("my notes.txt")]));
    assert_eq!(result.bindings["b"], Value::List(vec![Value::str("k=v"), Value::str("w")]));
    assert_eq!(result.bindings["c"], Value::List(vec![Value::str("x"), Value::str("y")]));
    let err = engine.run("a = \"x\".split(limit=1)\n").unwrap_err().to_string();
    assert!(err.contains("unexpected keyword argument `limit`"), "{err}");
    let err = engine.run("a = \"x\".strip(chars=\"x\")\n").unwrap_err().to_string();
    assert!(err.contains("does not take keyword arguments"), "{err}");
}

#[test]
fn single_character_tool_argument_failure_hints_at_splitlines() {
    let mut engine = Engine::new();
    engine.register("read", ToolSpec::effect(Effect::Read).with_arity(1), |args, _kwargs| match args.first() {
        Some(Value::Str(p)) if p.len() > 1 => Ok(Value::str("ok")),
        _ => Err("no such file".to_string()),
    });
    let err = engine.run("paths = \"/a\\n/b\"\nfor p in paths:\n    print(read(p))\n").unwrap_err().to_string();
    assert!(err.contains("splitlines"), "{err}");
    let err = engine.run("print(read(\"\"))\n").unwrap_err().to_string();
    assert!(!err.contains("splitlines"), "{err}");
}

#[test]
fn parallel_loop_keeps_the_last_conditional_assignment() {
    let engine = Engine::new();
    let cases = [
        ("c = \"\"\nfor x in [1, 2]:\n    if x == 1:\n        c = \"a\"\nprint(c)\n", "a\n"),
        ("c = \"\"\nfor x in [1, 2, 3]:\n    if x != 2:\n        c = str(x)\nprint(c)\n", "3\n"),
        ("c = \"\"\nfor x in [1, 2, 3]:\n    if x == 9:\n        c = \"z\"\nprint(c)\n", "\n"),
        ("c = \"\"\nfor a in [1]:\n    for obs in [\"lives in London\", \"x\"]:\n        if \"lives in\" in obs:\n            c = obs.rsplit(\" \", 1)[-1]\nprint(c)\n", "London\n"),
        ("c = 0\nfor x in [1, 2]:\n    try:\n        if x == 1:\n            c = 5\n    except:\n        pass\nprint(c)\n", "5\n"),
    ];
    for (src, want) in cases {
        assert_eq!(run_src(&engine, src).stdout(), want, "{src}");
    }
}

#[test]
fn parallel_loop_last_assignment_wins_across_windows() {
    // Parallel for windows of 64; last iteration that assigns must win across
    // window boundaries (Python semantics), not the first window's value.
    let engine = Engine::new();
    let cases = [
        // Unconditional assignment past one window.
        ("x = -1\nfor i in range(70):\n    x = i\nprint(x)\n", "69\n"),
        // Conditional assignment only in an earlier window.
        ("x = -1\nfor i in range(130):\n    if i < 100:\n        x = i\nprint(x)\n", "99\n"),
        // Conditional assignment across multiple windows.
        ("x = -1\nfor i in range(70):\n    if i % 2 == 0:\n        x = i\nprint(x)\n", "68\n"),
        // First assigned only in a later window.
        ("x = -1\nfor i in range(70):\n    if i >= 65:\n        x = i\nprint(x)\n", "69\n"),
    ];
    for (src, want) in cases {
        assert_eq!(run_src(&engine, src).stdout(), want, "{src}");
    }
}

#[test]
fn str_strip_chars_and_is_predicates_match_python() {
    let engine = Engine::new();
    let cases: &[(&str, &str)] = &[
        ("\"  x  \".strip()", "[x]"),
        ("\"..x.,\".strip(\".,\")", "[x]"),
        ("\"xxhixx\".lstrip(\"x\")", "[hixx]"),
        ("\"London.\".rstrip(\".\")", "[London]"),
        ("\" a \".rstrip(None)", "[ a]"),
        ("\"ab1\".isalnum()", "[True]"),
        ("\"a-b\".isalnum()", "[False]"),
        ("\"\".isalnum()", "[False]"),
        ("\"a1\".isalpha()", "[False]"),
        ("\" \\t\".isspace()", "[True]"),
        ("\"ABC1\".isupper()", "[True]"),
        ("\"AbC\".isupper()", "[False]"),
        ("\"abc!\".islower()", "[True]"),
        ("\"123\".islower()", "[False]"),
    ];
    for (expr, want) in cases {
        let result = run_src(&engine, &format!("print(f\"[{{{expr}}}]\")\n"));
        assert_eq!(result.stdout(), format!("{want}\n"), "{expr}");
    }
}

#[test]
fn errors_inside_try_are_caught_under_nested_blocks() {
    // A statement nested in an `if` or loop inside `try` used to be recorded as
    // a top-level root too, so its error could escape the handler when the
    // branch launched before the run finished. Seen in about 2 of 5000 release
    // runs; this loop does not reliably reproduce it in a debug build.
    let engine = Engine::new();
    let src = "n = 0\nfor s in [\"1\", \"x\", \"3\", \"stop\", \"5\"]:\n    try:\n        if s == \"stop\":\n            break\n        n += int(s)\n    except:\n        continue\nprint(n)\n";
    for _ in 0..1000 {
        assert_eq!(run_src(&engine, src).stdout(), "4\n");
    }
}

#[test]
fn audited_value_ingress_and_unicode_find() {
    let mut engine = Engine::new();
    let limits = weave::Limits { max_value_size: 64, ..Default::default() };
    engine.set_limits(limits);
    for n in [63, 64, 65, 4096] {
        let src = format!("x = {:?}\n", "a".repeat(n));
        assert_eq!(engine.run(&src).is_ok(), n <= 64, "literal {n}");
        engine.register("large", ToolSpec::effect(Effect::Read), move |_, _| Ok(Value::str("a".repeat(n))));
        assert_eq!(engine.run("x = large()\n").is_ok(), n <= 64, "tool {n}");
    }
    let out = Engine::new().run("print(\"éx\".find(\"x\"))\nprint(\"éx\"[\"éx\".find(\"x\"):])\n").unwrap();
    assert_eq!(out.stdout(), "1\nx\n");
}

#[test]
fn failure_boundaries_skip_later_writes_and_keep_completed_bindings() {
    use std::sync::{Arc, Mutex};
    let writes = Arc::new(Mutex::new(Vec::new()));
    let log = writes.clone();
    let mut e = Engine::new();
    e.register("write", ToolSpec::effect(Effect::Irreversible), move |_, _| {
        log.lock().unwrap().push(1); Ok(Value::Null)
    });
    e.register("fail", ToolSpec::effect(Effect::Read), |_, _| Err("expected".into()));
    for src in [
        "try:\n    x = 1 / 0\n    write()\nexcept:\n    print(\"caught\")\n",
        "try:\n    if True:\n        x = 1 / 0\n        write()\nexcept:\n    print(\"caught\")\n",
        "try:\n    for i in [1, 2]:\n        x = 1 / 0\n        write()\nexcept:\n    print(\"caught\")\n",
        "try:\n    write(1 / 0)\nexcept:\n    print(\"caught\")\n",
        "try:\n    fail()\n    write()\nexcept ToolError:\n    print(\"caught\")\n",
    ] {
        assert_eq!(e.run(src).unwrap().stdout(), "caught\n", "{src}");
        assert!(writes.lock().unwrap().is_empty(), "{src}");
    }
    assert!(e.run("x = 1 / 0\nwrite()\n").is_err());
    assert!(writes.lock().unwrap().is_empty());
    let r = e.run("x=0\ntry:\n    x=1\n    fail()\nexcept ToolError:\n    print(x)\nprint(x)\n").unwrap();
    assert_eq!(r.stdout(), "1\n1\n");
}

#[test]
fn suppressed_calls_do_not_leave_replay_identity_holes() {
    let mut e = Engine::new();
    e.register("write", ToolSpec::effect(Effect::Irreversible), |_, _| panic!("skipped write ran"));
    e.register("read", ToolSpec::effect(Effect::Read), |_, _| Ok(Value::int(7)));
    let src = "try:\n    if True:\n        x=1/0\n        write()\nexcept:\n    print(\"caught\")\nprint(read())\n";
    let r = e.run(src).unwrap();
    assert_eq!(r.stdout(), "caught\n7\n");
    assert_eq!(r.trace.events.len(), 1);
    assert_eq!(e.replay(src, &r.trace).unwrap().stdout(), r.stdout());
}

#[test]
fn nested_compound_try_keeps_completed_assignments() {
    let mut e = Engine::new();
    e.register("fail", ToolSpec::effect(Effect::Read), |_, _| Err("expected".into()));
    for (source, expected) in [
        ("x=0\ntry:\n    if True:\n        x=1\n        fail()\nexcept ToolError:\n    print(x)\nprint(x)\n", "1\n1\n"),
        ("x=0\ntry:\n    for i in [1,2,3]:\n        x=i\n        if i==2:\n            fail()\nexcept ToolError:\n    print(x)\nprint(x)\n", "2\n2\n"),
        ("x=0\ntry:\n    try:\n        x=1\n        fail()\n    except ToolError:\n        x=2\n        fail()\nexcept ToolError:\n    print(x)\nprint(x)\n", "2\n2\n"),
    ] {
        let out=e.run(source).unwrap();
        assert_eq!(out.stdout(),expected);
        assert_eq!(e.replay(source,&out.trace).unwrap().stdout(),expected);
    }
}

#[test]
fn write_retries_require_explicit_host_idempotency_support() {
    for effect in [Effect::Pure, Effect::Read, Effect::Reversible, Effect::Irreversible] {
        for safe in [false, true] {
            let mut engine = Engine::new();
            let tries = Arc::new(Mutex::new(0u32));
            let seen = tries.clone();
            engine.register("flaky", ToolSpec::effect(effect).with_retries(2).with_retry_safe(safe), move |_, _| {
                *seen.lock().unwrap() += 1;
                Err("completion uncertain".into())
            });
            assert!(engine.run("flaky()\n").is_err());
            let expected = if effect == Effect::Irreversible || (effect >= Effect::Reversible && !safe) {
                1
            } else {
                3
            };
            assert_eq!(*tries.lock().unwrap(), expected);
        }
    }
}

#[test]
fn raise_stops_a_slow_condition_before_an_independent_irreversible_write() {
    // The write does not depend on the raise's condition by dataflow; it must
    // still never be issued, even though the read that decides is slow.
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mut engine = Engine::new();
    reg(&mut engine, "check", Effect::Read, calls.clone(), Duration::from_millis(80));
    reg(&mut engine, "cancel", Effect::Irreversible, calls.clone(), Duration::ZERO);
    let err = engine
        .run("status = check(\"o1\")\nif status != \"ok\":\n    raise ValueError(\"order is \" + status)\ncancel(\"o1\")\n")
        .unwrap_err();
    assert!(err.to_string().contains("ValueError: order is out-check-o1"), "{err}");
    assert_eq!(*calls.lock().unwrap(), vec!["check:'o1'".to_string()]);
}

#[test]
fn except_classes_catch_only_their_kind() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mut engine = Engine::new();
    engine.register("boom", ToolSpec::effect(Effect::Read).with_arity(0), |_, _| Err("down".into()));
    reg(&mut engine, "log", Effect::Irreversible, calls.clone(), Duration::ZERO);
    let ok = engine
        .run("d = {\"a\": 1}\ntry:\n    v = d[\"b\"]\nexcept KeyError:\n    v = 0\nfor k in d:\n    log(k)\n")
        .unwrap();
    assert_eq!(ok.bindings["v"], Value::int(0));
    // A tool failure is not a KeyError, so it escapes and the later write never runs.
    let err = engine.run("try:\n    boom()\nexcept KeyError:\n    pass\nlog(\"after\")\n").unwrap_err();
    assert!(err.to_string().contains("down"), "{err}");
    assert_eq!(*calls.lock().unwrap(), vec!["log:'a'".to_string()]);
}

#[test]
fn inline_clauses_check_run_and_replay_at_every_stream_boundary() {
    let engine = Engine::new();
    let cases = [
        ("try: print(1/0)\nexcept: print('caught')", "caught\n"),
        ("if False: print(1)\nelse: print(2)", "2\n"),
        ("if False: pass\n# wait\nelif True: print(3)\nelse: pass\n", "3\n"),
        ("if False:\n    pass\nelif False: pass\nelse:\n    print(4)", "4\n"),
        ("try: print('ok')\r\nexcept Exception:\r\n    print(5)\r\n", "ok\n"),
        ("print(6)\nif True: print('✓')\nprint(7)", "6\n✓\n7\n"),
    ];
    for (source, expected) in cases {
        assert!(engine.check(source).is_empty());
        let result = engine.run(source).unwrap();
        assert_eq!(result.stdout(), expected);
        assert_eq!(engine.replay(source, &result.trace).unwrap().stdout(), expected);
        for split in (0..=source.len()).filter(|i| source.is_char_boundary(*i)) {
            let mut session = engine.session();
            session.push(&source[..split]).unwrap();
            session.push(&source[split..]).unwrap();
            assert_eq!(session.finish().unwrap().stdout(), expected, "{source:?} split at {split}");
        }
    }
}
