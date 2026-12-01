"""Loom arms for protocol v4: same World, task text, grader and model as native/weave.

The model writes plain-text Weave scripts (no JSON tool schema). Ablation modes
turn individual Loom features off so gains can be attributed.
"""

from __future__ import annotations

import inspect
import time

from weave import Loom, ToolError, declare

from .agent import SYSTEM, normalize, schema_type
from .world import FOOTPRINTS, TOOLS, World, ToolFailure, READ

# Feature flags per ablation arm. ``loom`` is the full product path.
# ``loom4c`` is Loom3.1c: shape check, typed-fact budget 2, lineage hints,
# type-directed coerce (unique candidate), sandbox name hints.
VARIANTS = {
    "loom": {},
    "loom_bare": dict(do_repair=False, fold=False, store_buffer=False, grounding=False, elastic=False, provenance=False),
    "loom_norepair": dict(do_repair=False),
    "loom_nofold": dict(fold=False),
    "loom_nobuffer": dict(store_buffer=False),
    "loom_noground": dict(grounding=False),
    "loom_noprovenance": dict(provenance=False),
    "loom4c": dict(
        shape_check=True,
        typed_budget=2,
        lineage_hints=True,
        coerce=True,
        stdlib_hints=True,
    ),
}


def _functions(world, tools=TOOLS, fps=FOOTPRINTS, footprints=True):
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
        fn.__doc__ = desc
        fn.__signature__ = inspect.Signature(
            [inspect.Parameter(p, inspect.Parameter.POSITIONAL_OR_KEYWORD, annotation="str") for p in params]
        )
        fn.__weave_returns__ = returns
        fp = fps.get(name, {}) if footprints else {}
        functions.append(declare(effect=effect, **fp)(fn))
    return functions


def trial(task, client, *, variant="loom", latency_ms=0, repeat=0, concurrency=8, seed=0, max_calls=10):
    if variant not in VARIANTS:
        raise ValueError(f"unknown loom variant {variant}")
    if task.backend == "real":
        from . import real

        world = real.RealWorld(task, concurrency=concurrency)
        spec, fps = real.TOOLS, real.FOOTPRINTS
    else:
        world = World(task.data, latency_ms=latency_ms, concurrency=concurrency, seed=seed)
        spec, fps = TOOLS, FOOTPRINTS
    try:
        return _trial(task, client, world, spec, fps, variant=variant, latency_ms=latency_ms,
                      repeat=repeat, max_calls=max_calls)
    finally:
        if hasattr(world, "close"):
            world.close()


def _trial(task, client, world, spec, fps, *, variant, latency_ms, repeat, max_calls):
    functions = _functions(world, tools=spec, fps=fps)
    hint = SYSTEM.replace(
        "Use them to complete the user's task; tool results are authoritative. When the task is complete, "
        "reply with only the final answer in the requested format and no other text.",
        "Tool results are authoritative.",
    )
    loom = Loom(functions, system_hint=hint, max_calls=max_calls, **VARIANTS[variant])
    llm_s = 0.0
    started = time.monotonic()
    status, err = "answered", None

    def complete(msgs, hot=False):
        nonlocal llm_s
        if hasattr(client, "temperature"):
            client.temperature = 0.8 if hot else getattr(client, "_base_temperature", 0)
        t0 = time.monotonic()
        msg, u, _ = client.complete(msgs, None)
        llm_s += time.monotonic() - t0
        text = (msg.get("content") if isinstance(msg, dict) else getattr(msg, "content", None)) or ""
        return text, u

    if hasattr(client, "temperature"):
        client._base_temperature = client.temperature
    try:
        result = loom.solve(task.instruction, complete=complete)
        final = result.answer
        if final is None:
            status = "turn_limit"
    except Exception as exc:  # provider / harness failure keeps a row
        final, status, err = None, "provider_error:" + getattr(exc, "kind", type(exc).__name__), str(exc)[:300]
        result = None
    wall = time.monotonic() - started
    truth = getattr(world, "answer", task.answer)
    answer = None if final is None else str(final)
    answer_ok = answer is not None and normalize(answer) == normalize(truth)
    expected = sorted(world.expected_writes() if hasattr(world, "expected_writes") else task.writes)
    actual = sorted(world.writes)
    state_ok = actual == expected and (not task.ordered or list(world.writes) == list(task.writes))
    if hasattr(world, "verify"):
        state_ok = state_ok and world.verify()
    passed = status == "answered" and answer_ok and state_ok
    usage = (result.tokens if result is not None else {"input": 0, "output": 0})
    usage = {"input": usage.get("input", 0), "output": usage.get("output", 0), "cached": 0, "reasoning": 0}
    return {
        "task": task.id, "family": task.family, "split": task.split, "size": task.size, "mode": variant,
        "repeat": repeat, "latency_ms": latency_ms, "backend": task.backend, "pipeline_loops": True,
        "footprints": True,
        "provider": getattr(client, "provider", "unknown"), "model": getattr(client, "model", ""),
        "status": status, "error_detail": err, "passed": passed, "answer_ok": answer_ok, "state_ok": state_ok,
        "answer": (answer or "")[:300], "expected_answer_hash": task.fingerprint(),
        "unexpected_writes": len([w for w in actual if w not in expected]),
        "missing_writes": len([w for w in expected if w not in actual]),
        "duplicate_writes": len(actual) - len(set(actual)),
        "turns": loom.calls, "tool_messages": loom.calls, "backend_calls": len(world.calls),
        "failed_backend_calls": sum(not c.get("ok", False) for c in world.calls),
        "min_tool_calls": task.min_tool_calls, "min_dependent_rounds": task.min_dependent_rounds,
        "scripts": len(loom.log), "script_errors": sum(a.status.endswith("error") or a.status == "provenance" for a in loom.log),
        "tokens": usage, "total_tokens": usage["input"] + usage["output"], "unknown_usage_turns": 0,
        "provider_attempts": loom.calls, "retry_wait_s": 0.0,
        "llm_s": llm_s, "exec_s": max(0.0, wall - llm_s), "wall_s": wall, "peak_backend_concurrency": world.peak,
        "scripts_log": [
            {
                "source": a.code[:3000],
                "repaired": a.repaired[:3000],
                "notes": a.notes,
                "status": a.status,
                "output": (a.stdout or "")[:1500],
                "error": (a.error or "")[:1500],
            }
            for a in loom.log
        ],
        "billed_on_error": None, "partial_output": None,
        "parallel_tool_calls": None,
        "lenient_hits": loom.lenient_hits,
    }
