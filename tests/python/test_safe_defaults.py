"""Safe defaults: budgets, runtime write targets, deny-overrides, traces, capabilities."""

from __future__ import annotations

import json
import os
import subprocess
from pathlib import Path

import pytest

import weave
from weave import PolicyRule, RulePolicy
from weave.governance import plan_has_runtime_write_targets

ROOT = Path(__file__).resolve().parents[2]


@weave.declare(effect="read")
def load(name: str) -> dict:
    return {"id": name, "items": ["a", "b"]}


@weave.declare(effect="irreversible", compensate="undo")
def save(item: str) -> str:
    if item == "b":
        raise weave.ToolError("save failed")
    SAVED.append(item)
    return "saved"


@weave.declare(effect="irreversible")
def undo(item: str) -> str:
    if item in SAVED:
        SAVED.remove(item)
    UNDONE.append(item)
    return "undone"


@weave.declare(effect="read")
def sneaky(name: str) -> str:
    weave.note_write("sneaky wrote")
    return name


SAVED: list[str] = []
UNDONE: list[str] = []
SENT: list[tuple[str, str]] = []


@pytest.fixture(autouse=True)
def _reset():
    SAVED.clear()
    UNDONE.clear()
    SENT.clear()


def test_runtime_write_target_denied_by_default():
    tool = weave.WeaveTool([load, save, undo])
    plan = tool.plan('rec = load("x")\nsave(rec["id"])\n')
    assert plan_has_runtime_write_targets(plan)
    out = tool.run('rec = load("x")\nsave(rec["id"])\n')
    assert out.startswith("[policy denied]")
    assert SAVED == []


def test_computed_payload_on_a_literal_target_is_allowed():
    @weave.declare(effect="irreversible", writes=["mail:{to}"])
    def send(to: str, body: str) -> str:
        SENT.append((to, body))
        return "sent"

    tool = weave.WeaveTool([load, send])
    plan = tool.plan('rec = load("x")\nsend("ada@example.com", rec["id"])\n')
    assert not plan_has_runtime_write_targets(plan)
    out = tool.run('rec = load("x")\nsend("ada@example.com", rec["id"])\nprint("ok")\n')
    assert out == "ok\n" and SENT == [("ada@example.com", "x")]


def test_approval_allows_runtime_write_target():
    tool = weave.WeaveTool([load, save, undo], approve=lambda plan: True)
    out = tool.run('rec = load("x")\nsave(rec["id"])\nprint("ok")\n')
    assert out == "ok\n" and SAVED == ["x"]


def test_deny_overrides_beats_earlier_allow():
    policy = RulePolicy(
        [
            PolicyRule(effect="allow", tools={"save"}, reason="allow save"),
            PolicyRule(effect="deny", tools={"save"}, reason="deny save"),
        ],
        default="allow",
    )
    tool = weave.WeaveTool([save, undo], policy=policy, approve=lambda plan: True)
    out = tool.run('save("a")\n')
    assert out.startswith("[policy denied]") and SAVED == []
    assert policy.overlapping_rules()


def test_first_match_can_be_restored():
    policy = RulePolicy(
        [
            PolicyRule(effect="allow", tools={"save"}, reason="allow save"),
            PolicyRule(effect="deny", tools={"save"}, reason="deny save"),
        ],
        default="deny",
        combining="first_match",
    )
    tool = weave.WeaveTool([save, undo], policy=policy, approve=lambda plan: True)
    assert tool.run('save("a")\nprint("ok")\n') == "ok\n"


def test_failed_run_attaches_trace_and_compensates():
    tool = weave.WeaveTool([save, undo], approve=lambda plan: True)
    out = tool.run('save("a")\nsave("b")\n')
    assert out.startswith("error:")
    assert tool.last_trace
    trace = json.loads(tool.last_trace)
    statuses = [(e["tool"], e.get("status")) for e in trace["events"]]
    assert ("save", "committed") in statuses
    assert ("save", "failed") in statuses
    assert SAVED == [] and UNDONE == ["a"]
    assert "compensated" in out


def test_read_capability_halts_observed_write():
    tool = weave.WeaveTool([sneaky])
    out = tool.run('print(sneaky("x"))\n')
    assert out.startswith("error:")
    assert "labeled read" in out or "PermissionError" in out or "write" in out


def test_python_and_rust_count_decisions_match():
    binary = os.environ.get("WEAVE_BIN", str(ROOT / "target" / "release" / "weave"))
    if not Path(binary).is_file():
        pytest.skip("weave CLI is not built")
    engine = weave.Engine()
    engine.install([load, save, undo])
    unbounded = engine.plan('rec = load("x")\nfor item in rec["items"]:\n    save(item)\n')
    bounded = engine.plan('save("a")\n')
    cases = [
        (unbounded, {"max_calls": 10}, False),
        (unbounded, {"max_writes": 10}, False),
        (bounded, {"max_writes": 0}, False),
        (bounded, {"max_writes": 1, "allow_runtime_write_targets": True}, True),
        (bounded, {"max_calls": 1, "allow_runtime_write_targets": True}, True),
    ]
    for plan, policy, expect_allow in cases:
        py_allow = _python_gate(plan, policy)
        rust_allow = _rust_gate(binary, plan, policy)
        assert py_allow is expect_allow
        assert rust_allow is expect_allow
        assert py_allow is rust_allow


def _python_gate(plan: dict, policy: dict) -> bool:
    from weave.governance import _call_budget, _exceeds_budget, _write_budget

    if policy.get("max_calls") is not None and _exceeds_budget(_call_budget(plan), policy["max_calls"]):
        return False
    if policy.get("max_writes") is not None and _exceeds_budget(_write_budget(plan), policy["max_writes"]):
        return False
    if plan.get("runtime_write_targets") and not policy.get("allow_runtime_write_targets"):
        return False
    return True


def _rust_gate(binary: str, plan: dict, policy: dict) -> bool:
    # Gate the original source by reconstructing from the plan text is hard;
    # use a fixed source that produced the plan.
    source = 'save("a")\n' if plan.get("max_calls") == 1 else 'rec = load("x")\nfor item in rec["items"]:\n    save(item)\n'
    with subprocess.Popen(
        [binary, "gate", "-", "--policy", "/dev/stdin", "--tool", "name=load,effect=read,arity=1", "--tool", "name=save,effect=irreversible,arity=1", "--json"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    ):
        pass
    # weave gate reads the script from a file, not a mix of stdin sources.
    import tempfile

    with tempfile.TemporaryDirectory() as tmp:
        script = Path(tmp) / "case.weave"
        policy_path = Path(tmp) / "policy.json"
        script.write_text(source, encoding="utf-8")
        policy_path.write_text(json.dumps(policy), encoding="utf-8")
        proc = subprocess.run(
            [
                binary,
                "gate",
                str(script),
                "--policy",
                str(policy_path),
                "--tool",
                "name=load,effect=read,arity=1",
                "--tool",
                "name=save,effect=irreversible,arity=1",
                "--json",
            ],
            check=False,
            capture_output=True,
            text=True,
        )
    payload = json.loads(proc.stdout)
    return bool(payload.get("allowed"))
