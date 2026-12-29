"""One trial: a model drives either native tool calling or Weave's run_weave tool.

Fairness contract (see docs/paper/methodology): identical system prompt, task
text, tool descriptions (both include the return shape), backend, latency,
concurrency cap and generation settings. Native mode gets real parallel tool
calls (reads in one turn run concurrently; a write is a barrier). Weave mode
is the product as shipped: ``weave.WeaveTool`` with its own listing, printed
output and error hints. The trial ends when the model replies without a tool
call; that reply is graded together with the backend's actual write log.
"""

from __future__ import annotations

from concurrent.futures import ThreadPoolExecutor
import inspect
import json
import re
import time

from .providers import ProviderError, normalize_finish_reason
from .world import FOOTPRINTS, TOOLS, World, ToolFailure, READ

SYSTEM = ("You are an operations agent with access to tools. Use them to complete the user's task; tool results are "
          "authoritative. When the task is complete, reply with only the final answer in the requested format and "
          "no other text.")

MAX_TURNS = 16


def schema_type(schema):
    from weave.agent_tool import schema_type as render

    return render(schema)


def native_tools(tools=TOOLS):
    out = []
    for name, (effect, params, returns, desc) in tools.items():
        out.append({"type": "function", "function": {
            "name": name,
            "description": f"{desc} Effect: {effect}. Returns: {schema_type(returns)}",
            "parameters": {"type": "object", "properties": {p: {"type": t} for p, t in params.items()},
                           "required": list(params), "additionalProperties": False},
        }})
    return out


def weave_tool(world, *, pipeline_loops=True, footprints=True, tools=TOOLS, fps=FOOTPRINTS, compact=False):
    from weave import ToolError, WeaveTool, declare

    functions = []
    for name, (effect, params, returns, desc) in tools.items():
        def make(name=name, order=tuple(params)):
            def fn(*args, **kwargs):
                if len(args) > len(order):
                    raise ToolError(f"{name} takes {len(order)} arguments")
                kwargs.update(zip(order, args))
                try:
                    return world.call(name, kwargs)
                except ToolFailure as exc:
                    raise ToolError(str(exc)) from None
            return fn
        fn = make()
        fn.__name__ = name
        fn.__doc__ = f"{desc}"
        fn.__signature__ = inspect.Signature([inspect.Parameter(p, inspect.Parameter.POSITIONAL_OR_KEYWORD,
                                                                annotation="str") for p in params])
        fn.__weave_returns__ = returns
        fp = fps.get(name, {}) if footprints else {}
        functions.append(declare(effect=effect, **fp)(fn))
    # Benchmark tasks write to ids returned by reads. That is the host opt-in,
    # not a change to the WeaveTool default.
    tool = WeaveTool(
        functions,
        max_wall_time_ms=60_000,
        max_output_chars=20_000,
        compact=compact,
        allow_runtime_write_targets=True,
    )
    if not pipeline_loops:
        tool.engine.set_limits(pipeline_loops=False)
    return tool


def normalize(text):
    t = (text or "").strip()
    t = re.sub(r"^```[a-z]*\s*|\s*```$", "", t).strip()
    t = t.strip("`'\" ").rstrip(".").strip()
    t = re.sub(r"\s*,\s*", ",", t)
    return t.casefold()


def run_native_calls(world, calls, tools=TOOLS):
    """Reads in one turn run concurrently; a write waits for earlier calls and blocks later ones."""
    results = [None] * len(calls)

    def one(i):
        call = calls[i]
        fn = call.get("function", {})
        try:
            args = json.loads(fn.get("arguments") or "{}")
            if not isinstance(args, dict):
                raise ValueError
        except ValueError:
            results[i] = json.dumps({"error": "arguments are not a JSON object"})
            return
        try:
            results[i] = json.dumps(world.call(fn.get("name"), args))
        except ToolFailure as exc:
            results[i] = json.dumps({"error": str(exc)})

    with ThreadPoolExecutor(max_workers=16) as pool:
        group = []
        for i, call in enumerate(calls):
            name = call.get("function", {}).get("name")
            if tools.get(name, (READ,))[0] == READ:
                group.append(pool.submit(one, i))
            else:
                for f in group:
                    f.result()
                group = []
                one(i)
        for f in group:
            f.result()
    return results


def _fanout_results(task, calls):
    """Check coverage independently of the reported sum and skip count."""
    delays = task.data["stock_delays_ms"]
    slow = max(delays, key=delays.get)
    reads = [c for c in calls if c["name"] == "get_stock"]
    completed = [c for c in reads if c.get("ok") and "finished" in c]
    slow_end = next((c["finished"] for c in completed if c["args"]["sku"] == slow), None)
    failed = sorted(c["args"]["sku"] for c in reads if c.get("ok") is False and "finished" in c)
    expected_failures = sorted(k for k, sku in task.data["skus"].items() if sku["discontinued"])
    correct = (sorted(c["args"]["sku"] for c in reads) == sorted(delays)
               and failed == expected_failures and len(completed) + len(failed) == len(delays))
    return {"lookups": len(reads), "successful": len(completed), "failed": len(failed),
            "slow_success": slow_end is not None, "slow_ms": delays[slow],
            "finished_before_slow": (sum(c.get("finished", slow_end) < slow_end for c in reads)
                                     if slow_end is not None else None),
            "coverage_ok": correct}


def trial(task, mode, client, *, latency_ms, repeat=0, concurrency=8, pipeline_loops=True, footprints=True, seed=0,
          parallel_tool_calls=None, compact=False):
    if task.backend == "real":
        from . import real
        world = real.RealWorld(task, concurrency=concurrency)
        spec, fps = real.TOOLS, real.FOOTPRINTS
    else:
        world = World(task.data, latency_ms=latency_ms, concurrency=concurrency, seed=seed)
        spec, fps = TOOLS, FOOTPRINTS
    try:
        return _trial(task, mode, client, world, spec, fps, latency_ms=latency_ms, repeat=repeat,
                      pipeline_loops=pipeline_loops, footprints=footprints, parallel_tool_calls=parallel_tool_calls,
                      compact=compact)
    finally:
        if hasattr(world, "close"):
            world.close()


def _trial(task, mode, client, world, spec, fps, *, latency_ms, repeat, pipeline_loops, footprints,
           parallel_tool_calls=None, compact=False):
    messages = [{"role": "system", "content": SYSTEM}, {"role": "user", "content": task.instruction}]
    if mode == "native":
        tools = native_tools(spec)
    else:
        wt = weave_tool(world, pipeline_loops=pipeline_loops, footprints=footprints, tools=spec, fps=fps,
                        compact=compact)
        tools = [wt.chat_tool()]
        # The product's recommended request settings (WeaveTool.request_options): one script per turn.
        if hasattr(client, "parallel_tool_calls"):
            client.parallel_tool_calls = wt.request_options.get("parallel_tool_calls", True)
    if parallel_tool_calls is not None and hasattr(client, "parallel_tool_calls"):
        client.parallel_tool_calls = parallel_tool_calls  # round-5 ablation arms override either default
    usage = {"input": 0, "output": 0, "cached": 0, "reasoning": 0}
    unknown_usage = 0
    turns = scripts = script_errors = tool_messages = 0
    llm_s = exec_s = retry_wait = 0.0
    attempts_n = 0
    finish_reason = "unknown"
    final_output_empty = None
    status, answer, error_detail = "turn_limit", None, None
    script_log = []
    billed_on_error, partial_output = None, None
    started = time.monotonic()
    try:
        while turns < MAX_TURNS:
            turns += 1
            t0 = time.monotonic()
            msg, u, attempts = client.complete(messages, tools)
            llm_s += time.monotonic() - t0
            attempts_n += len(attempts)
            terminal_attempt = attempts[-1] if attempts else {}
            finish_reason = normalize_finish_reason(terminal_attempt.get("finish_reason"))
            if finish_reason == "unknown":
                finish_reason = normalize_finish_reason(terminal_attempt.get("done_reason"))
            retry_wait += sum(a.get("wait_s") or 0 for a in attempts)
            if u is None:
                unknown_usage += 1
            else:
                for k in usage:
                    usage[k] += u[k]
            calls = msg.get("tool_calls") or []
            assistant = {"role": "assistant", "content": msg.get("content")}
            if calls:
                assistant["tool_calls"] = calls
            if msg.get("_raw") is not None:
                assistant["_raw"] = msg["_raw"]  # Responses API items, replayed verbatim
            messages.append(assistant)
            if not calls:
                answer = msg.get("content") or ""
                final_output_empty = isinstance(answer, str) and not answer.strip()
                status = "answered"
                break
            t1 = time.monotonic()
            if mode == "native":
                outputs = run_native_calls(world, calls, spec)
            else:
                # Product path: WeaveTool.handle_many runs read-only scripts of one turn concurrently.
                known = [c for c in calls if c.get("function", {}).get("name") == wt.name]
                handled = iter(m["content"] for m in wt.handle_many(known))
                outputs = []
                for call in calls:
                    fn = call.get("function", {})
                    if fn.get("name") != wt.name:
                        outputs.append(f"error: the only tool is {wt.name}")
                        script_errors += 1
                        continue
                    scripts += 1
                    out = next(handled)
                    if out.startswith("error:"):
                        script_errors += 1
                    script_log.append({"turn": turns, "source": _source(fn.get("arguments")), "output": out[:2000]})
                    outputs.append(out)
            exec_s += time.monotonic() - t1
            for call, out in zip(calls, outputs):
                tool_messages += 1
                messages.append({"role": "tool", "tool_call_id": call.get("id"), "content": out})
    except Exception as exc:  # provider failure keeps the row (and its cost) in every denominator
        status = "provider_error:" + getattr(exc, "kind", type(exc).__name__)
        error_detail = str(exc)[:300]
        final_output_empty = None
        finish_reason = "unknown"
        if isinstance(exc, ProviderError):
            finish_reason = ("transport" if exc.kind == "transport"
                             else normalize_finish_reason(exc.finish_reason))
        billed = getattr(exc, "usage", None)
        if billed:  # e.g. an incomplete (max_output_tokens) response: billed although unusable
            for k in usage:
                usage[k] += billed[k]
            billed_on_error = billed
        partial_output = getattr(exc, "partial", None)
    wall = time.monotonic() - started
    truth = getattr(world, "answer", task.answer)
    answer_ok = answer is not None and normalize(answer) == normalize(truth)
    expected = sorted(world.expected_writes() if hasattr(world, "expected_writes") else task.writes)
    actual = sorted(world.writes)
    state_ok = actual == expected and (not task.ordered or list(world.writes) == list(task.writes))
    if hasattr(world, "verify"):
        state_ok = state_ok and world.verify()
    details = {}
    if task.family == "slow_failure":
        details["fanout"] = _fanout_results(task, world.calls)
        state_ok = state_ok and details["fanout"]["coverage_ok"]
    passed = status == "answered" and answer_ok and state_ok
    return {
        **details,
        "task": task.id, "family": task.family, "split": task.split, "size": task.size, "mode": mode,
        "repeat": repeat, "latency_ms": latency_ms, "backend": task.backend, "pipeline_loops": pipeline_loops, "footprints": footprints and mode == "weave",
        "provider": client.provider, "model": client.model,
        "status": status, "error_detail": error_detail, "passed": passed, "answer_ok": answer_ok, "state_ok": state_ok,
        "answer": (answer or "")[:300], "expected_answer_hash": task.fingerprint(),
        "unexpected_writes": len([w for w in actual if w not in expected]),
        "missing_writes": len([w for w in expected if w not in actual]),
        "duplicate_writes": len(actual) - len(set(actual)),
        "turns": turns, "tool_messages": tool_messages, "backend_calls": len(world.calls),
        "failed_backend_calls": sum(not c.get("ok", False) for c in world.calls),
        "min_tool_calls": task.min_tool_calls, "min_dependent_rounds": task.min_dependent_rounds,
        "scripts": scripts, "script_errors": script_errors,
        "tokens": usage, "total_tokens": usage["input"] + usage["output"], "unknown_usage_turns": unknown_usage,
        "provider_attempts": attempts_n, "retry_wait_s": retry_wait,
        "finish_reason": finish_reason, "final_output_empty": final_output_empty,
        "llm_s": llm_s, "exec_s": exec_s, "wall_s": wall, "peak_backend_concurrency": world.peak,
        "scripts_log": script_log,
        "billed_on_error": billed_on_error, "partial_output": partial_output,
        "parallel_tool_calls": getattr(client, "parallel_tool_calls", None),
    }


def _source(arguments):
    try:
        return json.loads(arguments or "{}").get("source", "")[:4000]
    except (ValueError, AttributeError):
        return (arguments or "")[:4000]
