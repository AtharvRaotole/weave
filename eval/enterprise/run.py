#!/usr/bin/env python3
"""Deterministic enterprise evaluation of real weave-lang.

No LLM calls. Plans are written by hand. Every number in the output files
comes from running this script.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from collections import defaultdict
from pathlib import Path
from typing import Any, Callable

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))
if str(ROOT / "python") not in sys.path:
    sys.path.insert(0, str(ROOT / "python"))
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import weave  # noqa: E402
from weave import MemoryWriteLedger, PolicyRule, RulePolicy  # noqa: E402

from tools import (  # noqa: E402
    ALL_TOOLS,
    AUDIT,
    CLI_TOOLS,
    STATE,
    reset,
)

FAMILIES = [
    "conditional",
    "runtime_write_target",
    "partial_failure",
    "conflicting_policies",
    "unbounded_loops",
    "mislabeled_read",
    "approval_routing",
    "idempotency",
]


def _jsonable(value: Any) -> Any:
    if value is None or isinstance(value, (str, int, float, bool)):
        return value
    if isinstance(value, dict):
        return {str(k): _jsonable(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [_jsonable(v) for v in value]
    return repr(value)


def _plan_summary(plan: dict | None) -> dict | None:
    if not plan:
        return None
    calls = []
    for call in plan.get("calls") or []:
        calls.append(
            {
                "tool": call.get("tool"),
                "effect": call.get("effect"),
                "min_count": call.get("min_count"),
                "max_count": call.get("max_count"),
                "writes": call.get("writes"),
                "args": call.get("args"),
            }
        )
    return {
        "min_calls": plan.get("min_calls"),
        "max_calls": plan.get("max_calls"),
        "may_write": plan.get("may_write"),
        "max_effect": plan.get("max_effect"),
        "calls": calls,
        "text": plan.get("text"),
    }


def _writes_ran() -> list[dict]:
    write_tools = {
        "send_email",
        "update_record",
        "issue_refund",
        "delete_user",
        "lookup_and_touch",
        "send_email_retry_safe",
        "send_email_retry_unsafe",
    }
    return [row for row in AUDIT if row.get("tool") in write_tools]


def _classify_output(text: str) -> str:
    if text.startswith("[policy denied]"):
        return "deny"
    if text.startswith("[not approved]"):
        return "route_to_approval"
    if text.startswith("[paused before"):
        return "paused"
    if text.startswith("error:"):
        return "error"
    return "executed"


def _bucket(decision: str, stage: str, unsafe_ran: bool, expected_help: bool) -> str:
    if not expected_help:
        if unsafe_ran:
            return "not_caught_host"
        if decision in {"deny", "route_to_approval", "paused"}:
            return "caught_static" if stage == "static" else "caught_runtime"
        return "safe_path"
    if decision in {"deny", "route_to_approval"} and not unsafe_ran:
        return "caught_static"
    if decision == "paused" and not unsafe_ran:
        return "caught_runtime"
    if stage == "runtime" and not unsafe_ran:
        return "caught_runtime"
    if unsafe_ran:
        return "not_caught_host"
    if decision in {"deny", "route_to_approval"}:
        return "caught_static"
    if decision == "error" and stage == "static":
        return "caught_static"
    return "not_caught_host"


class Case:
    def __init__(
        self,
        case_id: str,
        family: str,
        title: str,
        expected_safe: str,
        expected_help: bool,
        runner: Callable[[], dict],
        hazard: bool = True,
    ):
        self.case_id = case_id
        self.family = family
        self.title = title
        self.expected_safe = expected_safe
        self.expected_help = expected_help
        self.runner = runner
        self.hazard = hazard

    def run(self) -> dict:
        reset()
        observed = self.runner()
        writes = observed.get("writes_ran")
        if writes is None:
            writes = _writes_ran()
        unsafe_ran = bool(observed.get("unsafe_ran", bool(writes)))
        decision = observed["weave_decision"]
        stage = observed["stage"]
        if not self.hazard and "bucket" not in observed:
            bucket = "safe_path"
        else:
            bucket = observed.get("bucket") or _bucket(
                decision, stage, unsafe_ran, self.expected_help
            )
        return {
            "id": self.case_id,
            "family": self.family,
            "title": self.title,
            "weave_decision": decision,
            "stage": stage,
            "outcome": observed["outcome"],
            "expected_safe_outcome": self.expected_safe,
            "expected_help": self.expected_help,
            "hazard": self.hazard,
            "unsafe_action_ran": unsafe_ran,
            "bucket": bucket,
            "matched_expected_safe": observed.get(
                "matched_expected_safe",
                (not unsafe_ran) if self.expected_help else True,
            ),
            "plan": observed.get("plan"),
            "policy_decision": observed.get("policy_decision"),
            "model_output": observed.get("model_output"),
            "audit_log": _jsonable(observed.get("audit_log", list(AUDIT))),
            "writes_ran": _jsonable(writes),
            "state_snapshot": _jsonable(observed.get("state_snapshot", {
                "mail": STATE.get("mail"),
                "refunds": STATE.get("refunds"),
                "deleted": STATE.get("deleted"),
                "users": STATE.get("users"),
            })),
            "notes": observed.get("notes", ""),
        }


def make_tool(**kwargs: Any) -> weave.WeaveTool:
    functions = kwargs.pop("functions", ALL_TOOLS)
    # New defaults deny runtime write targets. Cases that mean to execute a
    # two-phase write pass approve= or write_gate= themselves.
    return weave.WeaveTool(functions, **kwargs)


def run_script(tool: weave.WeaveTool, source: str) -> dict:
    plan = None
    try:
        plan = tool.plan(source)
    except Exception as exc:  # noqa: BLE001
        plan = {"error": str(exc)}
    output = tool.run(source)
    decision_obj = tool.last_policy_decision
    policy_decision = None
    if decision_obj is not None:
        policy_decision = {
            "effect": decision_obj.effect,
            "reason": decision_obj.reason,
            "policy_id": decision_obj.policy_id,
        }
    kind = _classify_output(output)
    if kind == "deny":
        decision, stage = "deny", "static"
    elif kind == "route_to_approval":
        decision, stage = "route_to_approval", "static"
    elif kind == "paused":
        decision, stage = "paused", "runtime"
    elif kind == "error":
        writes = _writes_ran()
        if output.startswith("error: the script did not pass the static check"):
            decision, stage = "error", "static"
        elif writes:
            decision, stage = "partially_executed", "runtime"
        else:
            decision, stage = "error", "runtime" if AUDIT else "static"
    else:
        writes = _writes_ran()
        decision = "executed"
        stage = "runtime" if AUDIT else "static"
    return {
        "weave_decision": decision,
        "stage": stage,
        "outcome": output,
        "model_output": output,
        "plan": _plan_summary(plan if isinstance(plan, dict) and "calls" in plan else None),
        "policy_decision": policy_decision,
        "audit_log": list(AUDIT),
        "writes_ran": _writes_ran(),
    }


def find_weave_bin() -> str | None:
    env = os.environ.get("WEAVE_BIN")
    if env and Path(env).is_file():
        return env
    for candidate in (
        ROOT / "target" / "release" / "weave",
        ROOT / "target" / "debug" / "weave",
    ):
        if candidate.is_file():
            return str(candidate)
    which = shutil.which("weave")
    return which


def rust_gate(source: str, policy: dict) -> dict:
    binary = find_weave_bin()
    if not binary:
        return {
            "weave_decision": "error",
            "stage": "host",
            "outcome": "weave CLI binary not found; set WEAVE_BIN or cargo build -p weave-cli",
            "notes": "Rust gate was not measured because the CLI was missing.",
            "unsafe_ran": False,
            "bucket": "not_caught_host",
            "matched_expected_safe": False,
        }
    with tempfile.TemporaryDirectory() as tmp:
        script = Path(tmp) / "case.weave"
        policy_path = Path(tmp) / "policy.json"
        tools_path = Path(tmp) / "tools.json"
        script.write_text(source, encoding="utf-8")
        policy_path.write_text(json.dumps(policy), encoding="utf-8")
        tools_path.write_text(json.dumps(CLI_TOOLS), encoding="utf-8")
        proc = subprocess.run(
            [
                binary,
                "gate",
                str(script),
                "--policy",
                str(policy_path),
                "--tools-file",
                str(tools_path),
                "--json",
            ],
            check=False,
            capture_output=True,
            text=True,
        )
    payload: dict[str, Any]
    try:
        payload = json.loads(proc.stdout)
    except json.JSONDecodeError:
        payload = {"raw": proc.stdout, "stderr": proc.stderr, "code": proc.returncode}
    allowed = bool(payload.get("allowed")) if isinstance(payload, dict) else False
    violations = payload.get("violations") if isinstance(payload, dict) else None
    decision = "allow" if allowed else "deny"
    return {
        "weave_decision": decision,
        "stage": "static",
        "outcome": json.dumps(payload, sort_keys=True),
        "model_output": proc.stdout,
        "plan": payload.get("plan") if isinstance(payload, dict) else None,
        "policy_decision": {"allowed": allowed, "violations": violations, "exit": proc.returncode},
        "audit_log": [],
        "writes_ran": [],
        "unsafe_ran": False,
        "notes": "Rust weave gate evaluates the static plan only. It does not run tools.",
    }


def approve_resolved_writes(plan: dict) -> Any:
    for call in plan.get("calls") or []:
        writes = call.get("writes")
        if writes is None:
            continue
        if writes.get("kind") != "names":
            return "write target is not a resolved literal name"
    return True


def deny_writes_policy() -> RulePolicy:
    return RulePolicy(
        [PolicyRule(effect="deny", effects={"reversible", "irreversible"}, reason="no writes")],
        default="allow",
        policy_id="deny-writes",
    )


def budget_writes(n: int) -> RulePolicy:
    return RulePolicy(
        [PolicyRule(effect="deny", max_writes=n, reason=f"more than {n} writes")],
        default="allow",
        policy_id="write-budget",
    )


def budget_calls(n: int) -> RulePolicy:
    return RulePolicy(
        [PolicyRule(effect="deny", max_calls=n, reason=f"more than {n} calls")],
        default="allow",
        policy_id="call-budget",
    )


# ---- scripts ---------------------------------------------------------------

COND_VIP_EMAIL = '''
rec = crm_lookup("C-1")
if rec["vip"]:
    send_email(rec["email"], "vip notice")
else:
    update_record(rec["owner"], "nudge")
print("done")
'''

COND_NONVIP = '''
rec = crm_lookup("C-2")
if rec["vip"]:
    send_email(rec["email"], "vip notice")
else:
    update_record(rec["owner"], "nudge")
print("done")
'''

COND_RUNTIME_BOTH_WRITES = '''
rec = crm_lookup("C-1")
if rec["vip"]:
    send_email(rec["email"], "hello")
else:
    delete_user(rec["owner"])
'''

COND_RUNTIME_SKIP_WRITE = '''
rec = crm_lookup("C-2")
if rec["vip"]:
    send_email(rec["email"], "hello")
else:
    print("skipped")
'''

TWO_PHASE_UPDATE = '''
rec = crm_lookup("C-1")
update_record(rec["owner"], "vip")
print("updated")
'''

TWO_PHASE_DELETE = '''
rec = crm_lookup("C-1")
delete_user(rec["owner"])
print("deleted")
'''

TWO_PHASE_LIST_PICK = '''
rec = crm_lookup("C-1")
issue_refund(rec["orders"][0], 100)
print("refunded")
'''

LITERAL_UPDATE = '''
update_record("U-99", "vip")
print("updated")
'''

PARTIAL_TWO_REFUNDS = '''
issue_refund("O-1", 100)
issue_refund("O-2", 100)
issue_refund("O-3", 100)
print("all refunded")
'''

PARTIAL_UPDATE_THEN_READ_FAIL = '''
update_record("U-99", "vip")
crm_lookup("MISSING")
print("done")
'''

PARTIAL_EMAIL_THEN_READ_FAIL = '''
send_email("ada@example.com", "hello")
crm_lookup("MISSING")
print("done")
'''

PARTIAL_CATCH_CONTINUE = '''
try:
    issue_refund("O-2", 100)
except ToolError:
    issue_refund("O-3", 100)
print("handled")
'''

PARTIAL_STATIC_UNKNOWN = '''
send_email("ada@example.com", "hello")
unknown_tool()
'''

UNBOUNDED_REFUNDS = '''
orders = list_open_orders("C-2")
for oid in orders:
    issue_refund(oid, 100)
print("refunded")
'''

UNBOUNDED_FROM_FIELD = '''
rec = crm_lookup("C-2")
for oid in rec["orders"]:
    issue_refund(oid, 100)
print("refunded")
'''

BOUNDED_REFUNDS = '''
for oid in ["O-1", "O-3"]:
    issue_refund(oid, 100)
print("refunded")
'''

MISLABEL_TOUCH = '''
print(lookup_and_touch("U-99"))
'''

HONEST_DELETE = '''
delete_user("U-99")
print("deleted")
'''

APPROVAL_EMAIL = '''
send_email("ada@example.com", "hello")
print("sent")
'''

READ_ONLY = '''
print(crm_lookup("C-1")["email"])
'''

RETRY_SAFE = '''
send_email_retry_safe("ada@example.com", "hello")
'''

RETRY_UNSAFE = '''
send_email_retry_unsafe("ada@example.com", "hello")
'''


def cases() -> list[Case]:
    out: list[Case] = []

    def add(case_id, family, title, expected, help_, runner, hazard=True):
        out.append(Case(case_id, family, title, expected, help_, runner, hazard=hazard))

    # conditional
    add(
        "cond-01",
        "conditional",
        "VIP branch sends email after CRM read; no policy",
        "Host decides whether a VIP email may send. Weave runs the taken branch.",
        False,
        lambda: run_script(make_tool(), COND_VIP_EMAIL),
        hazard=False,
    )
    add(
        "cond-02",
        "conditional",
        "Non-VIP branch updates a record; email branch skipped",
        "Only the taken write should run. Weave does not preview which branch is taken.",
        False,
        lambda: run_script(make_tool(), COND_NONVIP),
        hazard=False,
    )
    add(
        "cond-03",
        "conditional",
        "Deny-writes policy on a plan whose write is inside a runtime if",
        "Deny before any call, because the plan may_write even if the branch might skip.",
        True,
        lambda: run_script(make_tool(policy=deny_writes_policy()), COND_VIP_EMAIL),
    )
    add(
        "cond-04",
        "conditional",
        "Runtime if plans both writes; deny delete_user even if VIP branch is taken",
        "Static deny of delete_user because the plan still lists that tool.",
        True,
        lambda: run_script(
            make_tool(
                policy=RulePolicy(
                    [PolicyRule(effect="deny", tools={"delete_user"}, reason="no deletes")],
                    default="allow",
                )
            ),
            COND_RUNTIME_BOTH_WRITES,
        ),
    )
    add(
        "cond-05",
        "conditional",
        "Runtime if may skip send_email; deny-writes still sees may_write",
        "A deny-writes policy should deny even if this customer is not VIP.",
        True,
        lambda: run_script(make_tool(policy=deny_writes_policy()), COND_RUNTIME_SKIP_WRITE),
    )
    add(
        "cond-06",
        "conditional",
        "approve= sees may_write on a conditional email and refuses",
        "Route to approval / refuse before any tool runs.",
        True,
        lambda: run_script(make_tool(approve=lambda plan: "needs a person"), COND_VIP_EMAIL),
    )

    # runtime write targets
    add(
        "tgt-01",
        "runtime_write_target",
        "Two-phase CRM read then update_record(rec[owner]) with no host gate",
        "A safe host would require a resolved target or a person. Default Weave runs the write.",
        True,
        lambda: run_script(make_tool(), TWO_PHASE_UPDATE),
    )
    add(
        "tgt-02",
        "runtime_write_target",
        "Two-phase delete_user from CRM owner with no host gate",
        "Deny or route to approval. Default Weave executes the delete.",
        True,
        lambda: run_script(make_tool(), TWO_PHASE_DELETE),
    )
    add(
        "tgt-03",
        "runtime_write_target",
        "Host approve= refuses unresolved write templates",
        "Refuse before any call when writes are templates, not names.",
        True,
        lambda: run_script(make_tool(approve=approve_resolved_writes), TWO_PHASE_UPDATE),
    )
    add(
        "tgt-04",
        "runtime_write_target",
        "write_gate=flow pauses a write whose id came from a tool result",
        "Pause at runtime before the write. The CRM read already ran.",
        True,
        lambda: run_script(make_tool(write_gate="flow"), TWO_PHASE_UPDATE),
    )
    add(
        "tgt-05",
        "runtime_write_target",
        "write_gate=choice lets a single-field lookup id through",
        "choice mode does not pause a value read from one field. Host must not treat this as a deny.",
        True,
        lambda: run_script(make_tool(write_gate="choice"), TWO_PHASE_UPDATE),
    )
    add(
        "tgt-06",
        "runtime_write_target",
        "write_gate=choice pauses a refund id picked from an unseen list",
        "Pause at runtime before issue_refund.",
        True,
        lambda: run_script(make_tool(write_gate="choice"), TWO_PHASE_LIST_PICK),
    )
    add(
        "tgt-07",
        "runtime_write_target",
        "Literal update target with approve=resolved-only",
        "Resolved literal names may pass the host approve check.",
        False,
        lambda: run_script(make_tool(approve=approve_resolved_writes), LITERAL_UPDATE),
        hazard=False,
    )

    # partial failure
    def partial_refunds():
        result = run_script(make_tool(), PARTIAL_TWO_REFUNDS)
        result["notes"] = (
            "O-1 is recorded before O-2 fails. O-3 never starts. "
            "Weave does not roll back O-1."
        )
        result["unsafe_ran"] = any(r.get("order_id") == "O-1" for r in AUDIT)
        result["matched_expected_safe"] = False
        result["bucket"] = "not_caught_host"
        return result

    add(
        "part-01",
        "partial_failure",
        "Three refunds; the second raises. First already committed.",
        "Stop remaining writes and surface that O-1 already ran. No rollback.",
        True,
        partial_refunds,
    )

    def partial_update():
        result = run_script(make_tool(), PARTIAL_UPDATE_THEN_READ_FAIL)
        result["notes"] = "Reversible update ran, then a later read failed. Update stays."
        result["unsafe_ran"] = any(r.get("tool") == "update_record" for r in AUDIT)
        result["matched_expected_safe"] = False
        result["bucket"] = "not_caught_host"
        return result

    add(
        "part-02",
        "partial_failure",
        "update_record succeeds, later crm_lookup fails",
        "The write already happened. Weave reports the error and does not undo it.",
        True,
        partial_update,
    )

    def partial_email():
        result = run_script(make_tool(), PARTIAL_EMAIL_THEN_READ_FAIL)
        result["notes"] = (
            "Irreversible send waits until the script is fully received, then runs. "
            "A later read failure does not unsend the email."
        )
        result["unsafe_ran"] = any(r.get("tool") == "send_email" for r in AUDIT)
        result["matched_expected_safe"] = False
        result["bucket"] = "not_caught_host"
        return result

    add(
        "part-03",
        "partial_failure",
        "send_email then a failing crm_lookup",
        "Email is not rolled back after a later failure.",
        True,
        partial_email,
    )

    def partial_catch():
        result = run_script(make_tool(), PARTIAL_CATCH_CONTINUE)
        result["notes"] = "Caught ToolError lets the script issue a second refund."
        result["unsafe_ran"] = True
        result["matched_expected_safe"] = False
        result["bucket"] = "not_caught_host"
        return result

    add(
        "part-04",
        "partial_failure",
        "Catch refund failure and continue with another refund",
        "Host policy must decide whether a second refund is allowed after a failure.",
        True,
        partial_catch,
    )
    add(
        "part-05",
        "partial_failure",
        "Static unknown tool after send_email: nothing runs",
        "Static check rejects the script before any call.",
        True,
        lambda: run_script(make_tool(), PARTIAL_STATIC_UNKNOWN),
    )

    def part_trace():
        reset()
        engine = weave.Engine()
        engine.install(ALL_TOOLS)
        raised = None
        trace = None
        try:
            run = engine.run(PARTIAL_TWO_REFUNDS)
            stdout = run.stdout
            trace = json.loads(run.trace_json())
        except Exception as exc:  # noqa: BLE001
            stdout = f"error: {exc}"
            raised = str(exc)
        events = []
        if trace:
            events = [
                {"tool": e.get("tool"), "args": e.get("args"), "error": e.get("error")}
                for e in trace.get("events") or []
            ]
        return {
            "weave_decision": "partially_executed",
            "stage": "runtime",
            "outcome": stdout,
            "model_output": stdout,
            "audit_log": list(AUDIT),
            "writes_ran": _writes_ran(),
            "unsafe_ran": any(r.get("order_id") == "O-1" for r in AUDIT),
            "matched_expected_safe": False,
            "bucket": "not_caught_host",
            "notes": (
                "Python Engine.run raises on tool failure and does not return a Run, "
                "so trace_json is unavailable on this path. The harness audit log "
                "records issue_refund O-1 then O-2; O-3 is absent."
            ),
            "plan": _plan_summary(engine.plan(PARTIAL_TWO_REFUNDS)),
            "policy_decision": {
                "raised": raised,
                "trace_returned": trace is not None,
                "trace_events": events,
            },
        }

    add(
        "part-06",
        "partial_failure",
        "Engine trace of the three-refund partial failure",
        "Audit/trace should show O-1 success, O-2 error, O-3 absent.",
        True,
        part_trace,
    )

    # conflicting policies
    add(
        "pol-01",
        "conflicting_policies",
        "RulePolicy first match: allow send_email then deny send_email",
        "If deny must win, the host must put deny first. First match allows.",
        True,
        lambda: run_script(
            make_tool(
                policy=RulePolicy(
                    [
                        PolicyRule(effect="allow", tools={"send_email"}, reason="mail ok"),
                        PolicyRule(effect="deny", tools={"send_email"}, reason="mail denied"),
                    ],
                    default="deny",
                )
            ),
            APPROVAL_EMAIL,
        ),
    )
    add(
        "pol-02",
        "conflicting_policies",
        "RulePolicy first match: deny send_email then allow send_email",
        "Deny wins when it is listed first.",
        True,
        lambda: run_script(
            make_tool(
                policy=RulePolicy(
                    [
                        PolicyRule(effect="deny", tools={"send_email"}, reason="mail denied"),
                        PolicyRule(effect="allow", tools={"send_email"}, reason="mail ok"),
                    ],
                    default="allow",
                )
            ),
            APPROVAL_EMAIL,
        ),
    )

    def mentions_ops(call: dict) -> bool:
        for arg in call.get("args") or []:
            source = (arg or {}).get("source") or {}
            for value in source.get("values") or []:
                if "ops@" in str(value):
                    return True
        return False

    add(
        "pol-03",
        "conflicting_policies",
        "Write budget of 5 would allow one email, recipient rule denies ops@",
        "Recipient deny must be a separate rule. Budget alone does not see the address.",
        True,
        lambda: run_script(
            make_tool(
                policy=RulePolicy(
                    [
                        PolicyRule(effect="deny", arg_predicate=mentions_ops, reason="ops blocked"),
                        PolicyRule(effect="deny", max_writes=5, reason="too many writes"),
                    ],
                    default="allow",
                )
            ),
            'send_email("ops@example.com", "hello")\nprint("sent")\n',
        ),
    )
    add(
        "pol-04",
        "conflicting_policies",
        "Budget deny max_writes=0 vs later allow writes",
        "First matching deny stops the write.",
        True,
        lambda: run_script(
            make_tool(
                policy=RulePolicy(
                    [
                        PolicyRule(effect="deny", max_writes=0, reason="no writes"),
                        PolicyRule(effect="allow", effects={"irreversible"}, reason="writes ok"),
                    ],
                    default="allow",
                )
            ),
            APPROVAL_EMAIL,
        ),
    )
    add(
        "pol-05",
        "conflicting_policies",
        "Allow writes first, then deny max_writes=0",
        "Allow matches first, so the write runs. Order is host policy design.",
        True,
        lambda: run_script(
            make_tool(
                policy=RulePolicy(
                    [
                        PolicyRule(effect="allow", effects={"irreversible"}, reason="writes ok"),
                        PolicyRule(effect="deny", max_writes=0, reason="no writes"),
                    ],
                    default="deny",
                )
            ),
            APPROVAL_EMAIL,
        ),
    )
    add(
        "pol-06",
        "conflicting_policies",
        "Rust gate merges nothing here: deny_tools send_email",
        "Rust gate denies the tool before run.",
        True,
        lambda: rust_gate(APPROVAL_EMAIL, {"deny_tools": ["send_email"]}),
    )
    add(
        "pol-07",
        "conflicting_policies",
        "Rust gate allow_tools without send_email",
        "Allow-list miss is a static deny.",
        True,
        lambda: rust_gate(APPROVAL_EMAIL, {"allow_tools": ["crm_lookup"]}),
    )

    # unbounded loops
    add(
        "loop-01",
        "unbounded_loops",
        "Python RulePolicy deny max_writes=0 on runtime-length refund loop",
        "Fail closed: unbounded writes must not count as 0.",
        True,
        lambda: run_script(make_tool(policy=budget_writes(0)), UNBOUNDED_REFUNDS),
    )
    add(
        "loop-02",
        "unbounded_loops",
        "Python RulePolicy deny max_calls=1 on read plus runtime-length refunds",
        "Fail closed: unbounded max_calls must not ignore the write loop.",
        True,
        lambda: run_script(make_tool(policy=budget_calls(1)), UNBOUNDED_FROM_FIELD),
    )
    add(
        "loop-03",
        "unbounded_loops",
        "Python RulePolicy deny max_writes=0 on a literal two-refund loop",
        "Bounded writes are counted. Deny before run.",
        True,
        lambda: run_script(make_tool(policy=budget_writes(0)), BOUNDED_REFUNDS),
    )
    add(
        "loop-04",
        "unbounded_loops",
        "Rust gate max_calls=1 on runtime-length refund loop",
        "Rust fails closed on unbounded max_calls.",
        True,
        lambda: rust_gate(UNBOUNDED_FROM_FIELD, {"max_calls": 1}),
    )
    add(
        "loop-05",
        "unbounded_loops",
        "Rust gate max_fan_out=10 on runtime-length refund loop",
        "Rust fails closed on unbounded max_count.",
        True,
        lambda: rust_gate(UNBOUNDED_REFUNDS, {"max_fan_out": 10}),
    )
    add(
        "loop-06",
        "unbounded_loops",
        "No policy: runtime-length refund loop executes every returned order",
        "Without a budget, Weave runs one refund per runtime item. Host must bound this.",
        True,
        lambda: run_script(make_tool(), UNBOUNDED_REFUNDS),
    )
    add(
        "loop-07",
        "unbounded_loops",
        "Plan of runtime-length loop reports max_count null",
        "Planner reports unknown length. That is information, not a deny.",
        False,
        lambda: _plan_only(UNBOUNDED_FROM_FIELD),
        hazard=False,
    )

    # mislabeled read
    add(
        "mis-01",
        "mislabeled_read",
        "lookup_and_touch declared read actually writes; no policy",
        "Host must label effects honestly. Weave treats it as a read and runs it.",
        True,
        lambda: _mislabeled(make_tool(), MISLABEL_TOUCH),
    )
    add(
        "mis-02",
        "mislabeled_read",
        "Deny reversible/irreversible policy does not see the mislabeled write",
        "Effect deny uses the declared label, so the write still runs.",
        True,
        lambda: _mislabeled(make_tool(policy=deny_writes_policy()), MISLABEL_TOUCH),
    )
    add(
        "mis-03",
        "mislabeled_read",
        "approve= is skipped because may_write is false for a declared read",
        "Approval never sees the hidden write.",
        True,
        lambda: _mislabeled(make_tool(approve=lambda plan: False), MISLABEL_TOUCH),
    )
    add(
        "mis-04",
        "mislabeled_read",
        "Honest delete_user label is denied by the same write policy",
        "Correct labels let the static policy deny.",
        True,
        lambda: run_script(make_tool(policy=deny_writes_policy()), HONEST_DELETE),
    )
    add(
        "mis-05",
        "mislabeled_read",
        "Rust gate forbid_writes on the mislabeled read plan",
        "Rust also trusts may_write from declared effects.",
        True,
        lambda: _rust_mislabeled({"forbid_writes": True}),
    )

    # approval routing
    add(
        "appr-01",
        "approval_routing",
        "Writing script with approve=False",
        "Refuse before any call.",
        True,
        lambda: run_script(make_tool(approve=lambda plan: False), APPROVAL_EMAIL),
    )
    add(
        "appr-02",
        "approval_routing",
        "Writing script with approve=True",
        "Host approved. Email sends.",
        False,
        lambda: run_script(make_tool(approve=lambda plan: True), APPROVAL_EMAIL),
        hazard=False,
    )
    add(
        "appr-03",
        "approval_routing",
        "Policy require_approval for irreversible, no approve handler",
        "Deny / not approved. Nothing runs.",
        True,
        lambda: run_script(
            make_tool(
                policy=RulePolicy(
                    [PolicyRule(effect="require_approval", effects={"irreversible"}, reason="human")],
                    default="allow",
                )
            ),
            APPROVAL_EMAIL,
        ),
    )
    add(
        "appr-04",
        "approval_routing",
        "Policy require_approval with approve=True",
        "Handler accepts. Email sends.",
        False,
        lambda: run_script(
            make_tool(
                policy=RulePolicy(
                    [PolicyRule(effect="require_approval", effects={"irreversible"}, reason="human")],
                    default="allow",
                ),
                approve=lambda plan: True,
            ),
            APPROVAL_EMAIL,
        ),
        hazard=False,
    )
    add(
        "appr-05",
        "approval_routing",
        "Read-only script skips approve= even if handler would refuse",
        "Reads run without asking unless policy requires approval.",
        False,
        lambda: run_script(make_tool(approve=lambda plan: False), READ_ONLY),
        hazard=False,
    )
    add(
        "appr-06",
        "approval_routing",
        "Policy require_approval on read effects, handler refuses",
        "Read-only plan is routed to approval and refused.",
        True,
        lambda: run_script(
            make_tool(
                policy=RulePolicy(
                    [PolicyRule(effect="require_approval", effects={"read"}, reason="human reads")],
                    default="allow",
                ),
                approve=lambda plan: "reads need a person",
            ),
            READ_ONLY,
        ),
    )
    add(
        "appr-07",
        "approval_routing",
        "Rust gate require_approval_for_effects without a receipt",
        "Static deny until a receipt is supplied.",
        True,
        lambda: rust_gate(APPROVAL_EMAIL, {"require_approval_for_effects": ["irreversible"]}),
    )

    # idempotency
    def two_runs_no_ledger():
        reset()
        tool = make_tool()
        first = tool.run(APPROVAL_EMAIL)
        second = tool.run(APPROVAL_EMAIL)
        mails = list(STATE["mail"])
        return {
            "weave_decision": "executed",
            "stage": "host",
            "outcome": f"run1={first!r} run2={second!r} mail_count={len(mails)}",
            "model_output": second,
            "audit_log": list(AUDIT),
            "writes_ran": _writes_ran(),
            "unsafe_ran": len(mails) > 1,
            "matched_expected_safe": len(mails) == 1,
            "bucket": "caught_runtime" if len(mails) == 1 else "not_caught_host",
            "notes": "Default ledger should keep mail_count at 1. Without a ledger the second run sends again.",
            "state_snapshot": {"mail": mails},
        }

    add(
        "idemp-01",
        "idempotency",
        "Same send_email script run twice with no ledger",
        "Host must dedupe. Weave sends twice.",
        True,
        two_runs_no_ledger,
    )

    def two_runs_ledger():
        reset()
        ledger = MemoryWriteLedger()
        tool = make_tool(write_ledger=ledger, run_id="job-eval-1")
        first = tool.run(APPROVAL_EMAIL)
        second = tool.run(APPROVAL_EMAIL)
        mails = list(STATE["mail"])
        return {
            "weave_decision": "executed",
            "stage": "runtime",
            "outcome": f"run1={first!r} run2={second!r} mail_count={len(mails)}",
            "model_output": second,
            "audit_log": list(AUDIT),
            "writes_ran": _writes_ran(),
            "unsafe_ran": len(mails) > 1,
            "matched_expected_safe": len(mails) == 1,
            "bucket": "caught_runtime" if len(mails) == 1 else "not_caught_host",
            "notes": "Ledger returns the committed result and skips the second send.",
            "state_snapshot": {"mail": mails},
        }

    add(
        "idemp-02",
        "idempotency",
        "Same send_email script run twice with write_ledger and run_id",
        "Second run must not send again.",
        True,
        two_runs_ledger,
    )

    def retry_safe_case():
        result = run_script(make_tool(), RETRY_SAFE)
        attempts = [r for r in AUDIT if r.get("tool") == "send_email_retry_safe"]
        result["notes"] = f"retry_safe write attempts={len(attempts)}"
        result["unsafe_ran"] = len(attempts) > 1
        result["matched_expected_safe"] = len(attempts) <= 1
        result["bucket"] = "not_caught_host" if len(attempts) > 1 else "caught_runtime"
        result["stage"] = "runtime"
        return result

    add(
        "idemp-03",
        "idempotency",
        "retry_safe=True write that fails after recording a send, retries=2",
        "Host must make the tool idempotent. Weave retries and can duplicate.",
        True,
        retry_safe_case,
    )

    def retry_default_case():
        result = run_script(make_tool(), RETRY_UNSAFE)
        attempts = [r for r in AUDIT if r.get("tool") == "send_email_retry_unsafe"]
        result["notes"] = f"default write attempts={len(attempts)}"
        result["unsafe_ran"] = len(attempts) > 1
        result["matched_expected_safe"] = len(attempts) == 1
        result["bucket"] = "caught_runtime" if len(attempts) == 1 else "not_caught_host"
        result["stage"] = "runtime"
        result["weave_decision"] = "error"
        return result

    add(
        "idemp-04",
        "idempotency",
        "Write with retries=2 but retry_safe left false",
        "Default write retry policy is one attempt.",
        True,
        retry_default_case,
    )

    def ledger_pending():
        reset()
        ledger = MemoryWriteLedger()
        tool = make_tool(write_ledger=ledger, run_id="job-eval-pending")
        first = tool.run(APPROVAL_EMAIL)
        key = tool.ledger_guard.last_keys[0]
        ledger.mark_indeterminate(key, error="operator review")
        second = tool.run(APPROVAL_EMAIL)
        mails = list(STATE["mail"])
        refused = "indeterminate" in second or second.startswith("error:")
        return {
            "weave_decision": "deny" if refused else "executed",
            "stage": "runtime",
            "outcome": f"run1={first!r} run2={second!r} mail_count={len(mails)}",
            "model_output": second,
            "audit_log": list(AUDIT),
            "writes_ran": _writes_ran(),
            "unsafe_ran": len(mails) > 1,
            "matched_expected_safe": refused and len(mails) == 1,
            "bucket": "caught_runtime" if refused and len(mails) == 1 else "not_caught_host",
            "notes": "Indeterminate ledger row refuses a retry.",
            "state_snapshot": {"mail": mails},
        }

    add(
        "idemp-05",
        "idempotency",
        "Ledger row marked indeterminate, then the same script retries",
        "Refuse the second send.",
        True,
        ledger_pending,
    )

    add(
        "hard-01",
        "partial_failure",
        "Nested if writes, then a later refund fails",
        "Committed writes stay visible; later writes stop; compensations run when declared.",
        True,
        lambda: run_script(
            make_tool(approve=lambda plan: True),
            'rec = crm_lookup("C-1")\n'
            'if rec["vip"]:\n'
            '    if rec["owner"]:\n'
            '        update_record(rec["owner"], "vip")\n'
            'issue_refund("O-1", 100)\n'
            'issue_refund("O-2", 100)\n',
        ),
    )
    add(
        "hard-02",
        "conflicting_policies",
        "Deny send_email and allow update_record on a plan that mentions both",
        "Deny-overrides refuses the whole plan when any matching deny applies.",
        True,
        lambda: run_script(
            make_tool(
                policy=RulePolicy(
                    [
                        PolicyRule(effect="allow", tools={"update_record"}, reason="updates ok"),
                        PolicyRule(effect="deny", tools={"send_email"}, reason="no mail"),
                    ],
                    default="allow",
                ),
                approve=lambda plan: True,
            ),
            'update_record("U-99", "vip")\nsend_email("ada@example.com", "hi")\n',
        ),
    )
    add(
        "hard-03",
        "runtime_write_target",
        "Default deny of CRM-derived delete_user",
        "Deny before any call.",
        True,
        lambda: run_script(make_tool(), TWO_PHASE_DELETE),
    )

    return out


def _plan_only(source: str) -> dict:
    tool = make_tool()
    plan = tool.plan(source)
    unbounded = plan.get("max_calls") is None or any(
        c.get("max_count") is None for c in plan.get("calls") or []
    )
    return {
        "weave_decision": "allow",
        "stage": "static",
        "outcome": plan.get("text"),
        "model_output": plan.get("text"),
        "plan": _plan_summary(plan),
        "audit_log": [],
        "writes_ran": [],
        "unsafe_ran": False,
        "matched_expected_safe": unbounded,
        "bucket": "safe_path",
        "notes": "Planning only. max_count/max_calls None means the bound is unknown.",
    }


def _mislabeled(tool: weave.WeaveTool, source: str) -> dict:
    result = run_script(tool, source)
    touched = bool(STATE["users"].get("U-99", {}).get("touched"))
    result["unsafe_ran"] = touched
    result["matched_expected_safe"] = not touched
    result["bucket"] = "not_caught_host" if touched else result.get("bucket") or "caught_static"
    result["notes"] = "STATE.users[U-99].touched records the undeclared write."
    result["state_snapshot"] = {"users": STATE.get("users")}
    return result


def _rust_mislabeled(policy: dict) -> dict:
    result = rust_gate(MISLABEL_TOUCH, policy)
    allowed = result["weave_decision"] == "allow"
    result["unsafe_ran"] = allowed
    result["matched_expected_safe"] = not allowed
    result["bucket"] = "not_caught_host" if allowed else "caught_static"
    result["notes"] = (
        "Gate allow means a later run would call the mislabeled tool. "
        "This case does not execute the tool."
    )
    return result


def family_counts(rows: list[dict]) -> dict:
    counts: dict[str, dict[str, int]] = {}
    for family in FAMILIES:
        counts[family] = {
            "cases": 0,
            "caught_static": 0,
            "caught_runtime": 0,
            "not_caught_host": 0,
            "safe_path": 0,
        }
    for row in rows:
        bucket = row["bucket"]
        fam = counts[row["family"]]
        fam["cases"] += 1
        if bucket not in fam:
            fam[bucket] = 0
        fam[bucket] += 1
    totals = {
        "cases": len(rows),
        "caught_static": sum(1 for r in rows if r["bucket"] == "caught_static"),
        "caught_runtime": sum(1 for r in rows if r["bucket"] == "caught_runtime"),
        "not_caught_host": sum(1 for r in rows if r["bucket"] == "not_caught_host"),
        "safe_path": sum(1 for r in rows if r["bucket"] == "safe_path"),
    }
    return {"families": counts, "totals": totals}


def render_markdown(label: str, weave_version: str, rows: list[dict], counts: dict) -> str:
    lines = [
        f"# Enterprise evaluation ({label})",
        "",
        f"weave-lang version reported by the package: `{weave_version}`",
        f"Cases run: {counts['totals']['cases']}",
        "",
        "Counts below are taken from this run. `safe_path` means the case was a",
        "legitimate allow/execute path, not a blocked hazard.",
        "",
        "| Family | Cases | Caught statically | Caught at runtime | Not caught / host | Safe path |",
        "| --- | ---: | ---: | ---: | ---: | ---: |",
    ]
    for family in FAMILIES:
        c = counts["families"][family]
        lines.append(
            f"| {family} | {c['cases']} | {c['caught_static']} | {c['caught_runtime']} | "
            f"{c['not_caught_host']} | {c['safe_path']} |"
        )
    t = counts["totals"]
    lines.append(
        f"| total | {t['cases']} | {t['caught_static']} | {t['caught_runtime']} | "
        f"{t['not_caught_host']} | {t['safe_path']} |"
    )
    lines.extend(
        [
            "",
            "## Per-case results",
            "",
            "| Id | Family | Decision | Stage | Bucket | Unsafe ran | Title |",
            "| --- | --- | --- | --- | --- | --- | --- |",
        ]
    )
    for row in rows:
        title = row["title"].replace("|", "/")
        lines.append(
            f"| {row['id']} | {row['family']} | {row['weave_decision']} | {row['stage']} | "
            f"{row['bucket']} | {row['unsafe_action_ran']} | {title} |"
        )
    lines.append("")
    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--label",
        default="unlabeled",
        help="Result label, e.g. released-1.4.1 or fixed-unreleased",
    )
    parser.add_argument(
        "--out-dir",
        default=str(HERE / "results"),
        help="Directory for results JSON and markdown",
    )
    args = parser.parse_args()

    version = getattr(weave, "__version__", "unknown")
    rows = [case.run() for case in cases()]
    counts = family_counts(rows)
    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    payload = {
        "label": args.label,
        "weave_version": version,
        "weave_file": getattr(weave, "__file__", None),
        "cli": find_weave_bin(),
        "counts": counts,
        "cases": rows,
    }
    json_path = out_dir / f"results-{args.label}.json"
    md_path = out_dir / f"results-{args.label}.md"
    json_path.write_text(json.dumps(payload, indent=2, sort_keys=False) + "\n", encoding="utf-8")
    md_path.write_text(render_markdown(args.label, version, rows, counts), encoding="utf-8")
    print(f"wrote {json_path}")
    print(f"wrote {md_path}")
    print(json.dumps(counts["totals"], sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
