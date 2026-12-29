"""Plan-level policy, approval receipts, and idempotent write ledger. Offline."""

from __future__ import annotations

import json
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

import pytest

import weave
from weave.governance import (
    ApprovalReceipt,
    CedarPolicy,
    IndeterminateWriteError,
    LedgerGuard,
    MemoryWriteLedger,
    OpaPolicy,
    PolicyDecision,
    PolicyRule,
    RulePolicy,
    SqliteWriteLedger,
    args_hash,
    canonical_json,
    evaluate_policy,
    idempotency_key,
    issue_receipt,
    parse_rfc3339_utc_secs,
    plan_hash,
    verify_receipt,
)

_FIXTURES = Path(__file__).resolve().parents[1] / "fixtures"
_RFC3339_VECTORS = _FIXTURES / "rfc3339_vectors.json"
_CLI_SIGNED_RECEIPT = _FIXTURES / "cli_signed_receipt.json"

CALLS: list = []


@weave.declare(effect="read", arity=1)
def get_ticket(ticket_id: str) -> dict:
    """Load a ticket."""
    CALLS.append(("get_ticket", ticket_id))
    return {"id": ticket_id, "owner": "ana"}


@weave.declare(effect="reversible", writes=["ticket:{0}"])
def close_ticket(ticket_id: str, note: str = "") -> str:
    """Close a ticket."""
    CALLS.append(("close_ticket", ticket_id, note))
    return f"closed:{ticket_id}"


@weave.declare(effect="irreversible")
def send_email(to: str, body: str) -> str:
    """Send an email."""
    CALLS.append(("send_email", to, body))
    return "sent"


@weave.declare(effect="irreversible")
def refund(order_id: str, amount: int) -> dict:
    """Issue a refund."""
    CALLS.append(("refund", order_id, amount))
    return {"ok": True, "order_id": order_id, "amount": amount}


@pytest.fixture(autouse=True)
def _reset():
    CALLS.clear()


def _plan_for(source: str) -> dict:
    tool = weave.WeaveTool([get_ticket, close_ticket, send_email, refund])
    return tool.plan(source)


# ---- RulePolicy ------------------------------------------------------------


def test_rule_policy_allow_deny_and_require_approval():
    plan = _plan_for('send_email("a", "b")\n')
    allow = RulePolicy(
        [PolicyRule(effect="allow", tools={"send_email"}, reason="mail ok")],
        default="deny",
        policy_id="mail",
    )
    assert allow.evaluate(plan).effect == "allow"

    deny = RulePolicy(
        [PolicyRule(effect="deny", effects={"irreversible"}, reason="no irreversible")],
        default="allow",
    )
    decision = deny.evaluate(plan)
    assert decision.effect == "deny" and "irreversible" in decision.reason

    need = RulePolicy(
        [PolicyRule(effect="require_approval", tools={"send_email"}, reason="human")],
        default="allow",
    )
    assert need.evaluate(plan).effect == "require_approval"


def test_rule_policy_max_writes_calls_and_arg_predicate():
    plan = _plan_for('close_ticket("T-1")\nsend_email("a", "hi")\n')
    over_writes = RulePolicy(
        [PolicyRule(effect="deny", max_writes=0, reason="too many writes")],
        default="allow",
    )
    assert over_writes.evaluate(plan).effect == "deny"

    over_calls = RulePolicy(
        [PolicyRule(effect="deny", max_calls=1, reason="too many calls")],
        default="allow",
    )
    assert over_calls.evaluate(plan).effect == "deny"

    def mentions_ops(call: dict) -> bool:
        for arg in call.get("args") or []:
            source = (arg or {}).get("source") or {}
            for value in source.get("values") or []:
                if "ops@" in value:
                    return True
        return False

    pred = RulePolicy(
        [PolicyRule(effect="deny", arg_predicate=mentions_ops, reason="ops blocked")],
        default="allow",
    )
    blocked = _plan_for('send_email("ops@example.com", "x")\n')
    assert pred.evaluate(blocked).effect == "deny"
    assert pred.evaluate(_plan_for('send_email("user@example.com", "x")\n')).effect == "allow"


def test_rule_policy_unbounded_budgets_fail_closed():
    """A runtime-length write loop must not count as 0 writes or 0 extra calls."""

    @weave.declare(effect="read")
    def list_ids() -> list:
        CALLS.append(("list_ids",))
        return ["T-1", "T-2"]

    tool = weave.WeaveTool([get_ticket, close_ticket, send_email, refund, list_ids])
    unbounded = tool.plan(
        "ids = list_ids()\n"
        "for ticket_id in ids:\n"
        "    close_ticket(ticket_id)\n"
    )
    assert unbounded["max_calls"] is None
    write_calls = [c for c in unbounded["calls"] if c["tool"] == "close_ticket"]
    assert write_calls and write_calls[0]["max_count"] is None

    deny_writes = RulePolicy(
        [PolicyRule(effect="deny", max_writes=0, reason="too many writes")],
        default="allow",
    )
    assert deny_writes.evaluate(unbounded).effect == "deny"

    deny_calls = RulePolicy(
        [PolicyRule(effect="deny", max_calls=1, reason="too many calls")],
        default="allow",
    )
    assert deny_calls.evaluate(unbounded).effect == "deny"

    # A bounded plan still uses the numeric upper bound.
    bounded = _plan_for('close_ticket("T-1")\n')
    assert deny_writes.evaluate(bounded).effect == "deny"
    allow_one = RulePolicy(
        [PolicyRule(effect="deny", max_writes=1, reason="too many writes")],
        default="allow",
    )
    assert allow_one.evaluate(bounded).effect == "allow"

    CALLS.clear()
    governed = weave.WeaveTool(
        [close_ticket, list_ids],
        policy=deny_writes,
    )
    out = governed.run(
        "ids = list_ids()\n"
        "for ticket_id in ids:\n"
        "    close_ticket(ticket_id)\n"
    )
    assert out.startswith("[policy denied]")
    assert CALLS == []


def test_rule_policy_default_deny_and_mapping_rules():
    plan = _plan_for('print(get_ticket("T-1")["owner"])\n')
    assert RulePolicy([], default="deny").evaluate(plan).effect == "deny"
    assert RulePolicy([], default="allow").evaluate(plan).effect == "allow"
    mapped = RulePolicy([{"effect": "allow", "tools": ["get_ticket"]}], default="deny")
    assert mapped.evaluate(plan).effect == "allow"


def test_policy_errors_fail_closed_and_redact():
    SECRET = "sk-PLANTED-policy-secret"

    def boom(plan, context=None):
        raise RuntimeError(f"opa token {SECRET}")

    plan = _plan_for('send_email("a", "b")\n')
    decision = evaluate_policy(boom, plan, debug=False)
    assert decision.effect == "deny"
    assert SECRET not in decision.reason
    assert "RuntimeError" in decision.reason
    assert SECRET in evaluate_policy(boom, plan, debug=True).reason


# ---- OPA / Cedar -----------------------------------------------------------


def test_opa_policy_http_payload_and_decision():
    seen = {}

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):  # noqa: N802
            length = int(self.headers.get("Content-Length", "0"))
            body = json.loads(self.rfile.read(length))
            seen["input"] = body["input"]
            payload = json.dumps({"result": {"effect": "allow", "reason": "ok", "policy_id": "http-opa"}}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def log_message(self, *_args):
            return

    server = HTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        url = f"http://127.0.0.1:{server.server_port}/v1/data/weave/allow"
        policy = OpaPolicy(url=url, timeout_s=2.0)
        plan = _plan_for('send_email("a", "b")\n')
        decision = policy.evaluate(plan, {"tenant": "acme"})
        assert decision.effect == "allow" and decision.policy_id == "http-opa"
        assert seen["input"]["plan"]["may_write"] is True
        assert seen["input"]["plan"]["plan_hash"] == plan_hash(plan)
        assert seen["input"]["context"]["tenant"] == "acme"
    finally:
        server.shutdown()


def test_opa_policy_fail_closed_on_unreachable():
    policy = OpaPolicy(url="http://127.0.0.1:9/v1/data/x", timeout_s=0.2)
    decision = policy.evaluate(_plan_for('send_email("a", "b")\n'))
    assert decision.effect == "deny" and decision.metadata.get("failed")


def test_cedar_policy_request_shape_and_mock_evaluator():
    seen = {}

    def evaluator(request):
        seen["request"] = request
        return "Allow"

    policy = CedarPolicy(evaluator=evaluator, policy_id="cedar-test")
    plan = _plan_for('close_ticket("T-1")\nsend_email("a", "b")\n')
    decision = policy.evaluate(plan, {"role": "ops"})
    assert decision.effect == "allow"
    req = seen["request"]
    assert req["principal"].startswith("User::")
    assert "close_ticket" in req["context"]["tools"] and "send_email" in req["context"]["tools"]
    assert req["context"]["context"]["role"] == "ops"
    assert req["context"]["plan_hash"] == plan_hash(plan)


def test_cedar_policy_caller_context_cannot_clobber_plan_fields():
    seen = {}

    def evaluator(request):
        seen["request"] = request
        return "Allow"

    policy = CedarPolicy(evaluator=evaluator)
    plan = _plan_for('send_email("a", "b")\n')
    digest = plan_hash(plan)
    decision = policy.evaluate(
        plan,
        {"may_write": False, "plan_hash": "forged", "calls": [], "role": "attacker"},
    )
    assert decision.effect == "allow"
    ctx = seen["request"]["context"]
    assert ctx["may_write"] is True
    assert ctx["plan_hash"] == digest
    assert ctx["calls"] and ctx["calls"][0]["tool"] == "send_email"
    assert ctx["context"]["may_write"] is False
    assert ctx["context"]["plan_hash"] == "forged"
    assert ctx["context"]["role"] == "attacker"


def test_cedar_policy_fail_closed_without_evaluator():
    decision = CedarPolicy().evaluate(_plan_for('send_email("a", "b")\n'))
    assert decision.effect == "deny" and "Cedar evaluation failed" in decision.reason


# ---- receipts --------------------------------------------------------------


def test_plan_hash_is_deterministic_and_argument_sensitive():
    a = _plan_for('send_email("a", "b")\n')
    b = _plan_for('send_email("a", "b")\n')
    c = _plan_for('send_email("a", "c")\n')
    assert plan_hash(a) == plan_hash(b)
    assert plan_hash(a) != plan_hash(c)
    assert len(plan_hash(a)) == 64


def test_approval_receipt_hmac_and_tamper_rejection():
    plan = _plan_for('send_email("a", "b")\n')
    secret = "super-secret"
    receipt = issue_receipt(plan, approver="alice", policy_id="p1", secret=secret)
    digest = plan_hash(plan)
    assert receipt.signature and verify_receipt(receipt, digest, secret)
    assert not verify_receipt(receipt, "0" * 64, secret)
    tampered = ApprovalReceipt(
        plan_hash=receipt.plan_hash,
        approved_at=receipt.approved_at,
        approver="eve",
        policy_id=receipt.policy_id,
        allowed_writes=receipt.allowed_writes,
        signature=receipt.signature,
    )
    assert not verify_receipt(tampered, digest, secret)
    assert "send_email" in receipt.allowed_writes
    assert receipt.to_dict()["plan_hash"] == digest

    expired = issue_receipt(
        plan, approver="alice", secret=secret, expires_at="2020-01-01T00:00:00Z"
    )
    assert not verify_receipt(expired, digest, secret)
    fresh = issue_receipt(
        plan, approver="alice", secret=secret, expires_at="2099-01-01T00:00:00Z"
    )
    assert verify_receipt(fresh, digest, secret)


def test_cross_language_golden_hmac_vector():
    """Exact inputs + secret must match Rust receipt.rs and TypeScript SDK."""
    import hashlib
    import hmac

    secret = "cross-lang-golden-secret-v1"
    expected_sig = "cedb2535023fb8db0f8bf50b5d50b789ef7f2584f77a3d07951117e13e1fcc9f"
    receipt = ApprovalReceipt(
        plan_hash="a" * 64,
        approved_at="2024-01-15T12:00:00Z",
        approver="alice",
        policy_id="payments-v1",
        allowed_writes=("send_email",),
        signature=None,
        expires_at=None,
    )
    payload = receipt.signing_payload()
    assert (
        payload
        == b'{"allowed_writes":["send_email"],"approved_at":"2024-01-15T12:00:00Z","approver":"alice","plan_hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","policy_id":"payments-v1"}'
    )
    signature = hmac.new(secret.encode(), payload, hashlib.sha256).hexdigest()
    assert signature == expected_sig
    signed = ApprovalReceipt(
        plan_hash=receipt.plan_hash,
        approved_at=receipt.approved_at,
        approver=receipt.approver,
        policy_id=receipt.policy_id,
        allowed_writes=receipt.allowed_writes,
        signature=signature,
        expires_at=None,
    )
    assert verify_receipt(signed, receipt.plan_hash, secret)


def test_cli_signed_receipt_fixture_verifies():
    """Receipt shaped like `weave receipt sign` verifies in Python (Rust/TS parity)."""
    doc = json.loads(_CLI_SIGNED_RECEIPT.read_text(encoding="utf-8"))
    secret = doc.pop("_meta")["secret"]
    receipt = ApprovalReceipt(
        plan_hash=doc["plan_hash"],
        approved_at=doc["approved_at"],
        approver=doc.get("approver"),
        policy_id=doc.get("policy_id"),
        allowed_writes=tuple(doc.get("allowed_writes") or ()),
        signature=doc.get("signature"),
        expires_at=doc.get("expires_at"),
    )
    assert verify_receipt(
        receipt,
        receipt.plan_hash,
        secret,
        expected_policy_id="prod-v1",
        plan_write_tools=["close_ticket"],
        max_ttl_secs=10_000_000_000,
        now="2024-01-15T12:00:00Z",
    )


def test_unsigned_receipt_verifies_by_hash_only():
    plan = _plan_for('close_ticket("T-1")\n')
    receipt = issue_receipt(plan, approver="bot")
    assert receipt.signature is None
    assert verify_receipt(receipt, plan_hash(plan))
    assert not verify_receipt(receipt, plan_hash(plan), secret="x")


def test_verify_expected_policy_id_binding():
    plan = _plan_for('send_email("a", "b")\n')
    secret = "policy-id-secret"
    receipt = issue_receipt(plan, approver="alice", policy_id="payments-v1", secret=secret)
    digest = plan_hash(plan)

    assert receipt.verify(digest, secret, expected_policy_id="payments-v1")
    assert verify_receipt(receipt, digest, secret, expected_policy_id="payments-v1")
    assert not receipt.verify(digest, secret, expected_policy_id="other-policy")
    # Empty / whitespace-only expected_policy_id fail closed.
    assert not receipt.verify(digest, secret, expected_policy_id="")
    assert not receipt.verify(digest, secret, expected_policy_id="   ")
    assert not receipt.verify(digest, secret, expected_policy_id="\t")
    # Omitting the option preserves backward compatibility.
    assert receipt.verify(digest, secret)

    # Receipt without policy_id cannot satisfy a concrete expected id.
    bare = issue_receipt(plan, approver="alice", secret=secret)
    assert bare.policy_id is None
    assert not bare.verify(digest, secret, expected_policy_id="payments-v1")


def test_verify_plan_write_tools_against_allowed_writes():
    plan = _plan_for('send_email("a", "b")\n')
    secret = "writes-secret"
    receipt = issue_receipt(plan, approver="alice", secret=secret)
    digest = plan_hash(plan)
    assert "send_email" in receipt.allowed_writes

    assert receipt.verify(digest, secret, plan_write_tools=["send_email"])
    assert receipt.verify(digest, secret, plan_write_tools={"send_email"})
    assert not receipt.verify(digest, secret, plan_write_tools=["send_email", "refund"])
    assert not receipt.verify(digest, secret, plan_write_tools=["refund"])
    # Non-string tool names fail closed.
    assert not receipt.verify(digest, secret, plan_write_tools=[42])  # type: ignore[list-item]

    # Empty allowed_writes: plan_write_tools is ignored (backward compatible).
    empty_writes = ApprovalReceipt(
        plan_hash=receipt.plan_hash,
        approved_at=receipt.approved_at,
        approver=receipt.approver,
        policy_id=receipt.policy_id,
        allowed_writes=(),
        signature=None,
        expires_at=None,
    )
    # Re-sign with empty writes.
    import hashlib
    import hmac as hmac_mod

    sig = hmac_mod.new(
        secret.encode(), empty_writes.signing_payload(), hashlib.sha256
    ).hexdigest()
    empty_writes = ApprovalReceipt(
        plan_hash=empty_writes.plan_hash,
        approved_at=empty_writes.approved_at,
        approver=empty_writes.approver,
        policy_id=empty_writes.policy_id,
        allowed_writes=(),
        signature=sig,
        expires_at=None,
    )
    assert empty_writes.verify(
        digest, secret, plan_write_tools=["send_email", "refund"]
    )


def test_verify_max_ttl_secs_bounds_and_bool_trap():
    plan = _plan_for('send_email("a", "b")\n')
    secret = "ttl-secret"
    digest = plan_hash(plan)
    now = "2024-01-15T12:00:00Z"

    # Missing expires_at → fail closed when max_ttl_secs is set.
    no_exp = issue_receipt(plan, approver="alice", secret=secret)
    assert no_exp.expires_at is None
    assert not no_exp.verify(digest, secret, max_ttl_secs=3600, now=now)
    assert not verify_receipt(no_exp, digest, secret, max_ttl_secs=3600, now=now)

    # Expiry beyond now + max_ttl_secs → reject.
    too_long = issue_receipt(
        plan, approver="alice", secret=secret, expires_at="2024-01-15T14:00:00Z"
    )
    assert not too_long.verify(digest, secret, max_ttl_secs=3600, now=now)

    # Within TTL → accept (including non-UTC +05:30 offset equivalent).
    within = issue_receipt(
        plan, approver="alice", secret=secret, expires_at="2024-01-15T12:30:00Z"
    )
    assert within.verify(digest, secret, max_ttl_secs=3600, now=now)
    offset = issue_receipt(
        plan,
        approver="alice",
        secret=secret,
        expires_at="2024-01-15T18:00:00+05:30",  # == 12:30Z
    )
    assert offset.verify(digest, secret, max_ttl_secs=3600, now=now)

    # Invalid max_ttl_secs values fail closed (0, negative, bool trap).
    assert not within.verify(digest, secret, max_ttl_secs=0, now=now)
    assert not within.verify(digest, secret, max_ttl_secs=-1, now=now)
    assert not within.verify(digest, secret, max_ttl_secs=True, now=now)  # type: ignore[arg-type]
    assert not within.verify(digest, secret, max_ttl_secs=False, now=now)  # type: ignore[arg-type]
    # Omitting max_ttl_secs preserves backward compatibility (even without expires_at).
    assert no_exp.verify(digest, secret)

    # Huge max_ttl_secs must return False (never raise OverflowError).
    for huge in (2**63, 10**30):
        assert too_long.verify(digest, secret, max_ttl_secs=huge, now=now) is False
        assert verify_receipt(too_long, digest, secret, max_ttl_secs=huge, now=now) is False


def test_verify_rejects_non_rfc3339_expires_at():
    plan = _plan_for('send_email("a", "b")\n')
    secret = "rfc-secret"
    digest = plan_hash(plan)
    now = "2024-01-15T12:00:00Z"
    base = issue_receipt(
        plan, approver="alice", secret=secret, expires_at="2099-01-01T00:00:00Z"
    )
    assert base.verify(digest, secret, now=now)

    for bad in (
        "2099-01-01T00:00:00",  # missing timezone
        "2099-01-01 00:00:00Z",  # space separator
        "2099-01-01",  # date-only
        "20990101T000000Z",  # compact form
        "2027-02-29T00:00:00Z",  # impossible calendar date
        "2099-04-31T00:00:00Z",
    ):
        # Unsigned path: isolate timestamp-parser fail-closed from HMAC mismatch.
        unsigned = ApprovalReceipt(
            plan_hash=digest,
            approved_at=base.approved_at,
            approver="alice",
            policy_id=None,
            allowed_writes=(),
            signature=None,
            expires_at=bad,
        )
        assert unsigned.verify(digest, now=now) is False, bad
        assert verify_receipt(unsigned, digest, now=now) is False, bad


def test_rfc3339_shared_golden_vectors():
    """Shared fixture with Rust receipt.rs and TypeScript SDK — exact epoch agreement."""
    doc = json.loads(_RFC3339_VECTORS.read_text(encoding="utf-8"))
    for case in doc["valid"]:
        got = parse_rfc3339_utc_secs(case["input"])
        assert got == case["epoch_secs"], (
            f"valid {case['id']!r}: got={got!r} expected={case['epoch_secs']!r} "
            f"input={case['input']!r}"
        )
    for case in doc["invalid"]:
        assert parse_rfc3339_utc_secs(case["input"]) is None, (
            f"invalid {case['id']!r} unexpectedly accepted input={case['input']!r}"
        )


# ---- ledgers ---------------------------------------------------------------


def test_memory_ledger_commit_dedup_and_pending_halt():
    ledger = MemoryWriteLedger()
    digest = "plan-digest"
    run_id = "halt-run"
    arguments = {"args": ["o1", 1], "kwargs": {}}
    arguments_digest = args_hash(arguments)
    key = idempotency_key(
        plan_hash_value=digest,
        call_index=0,
        tool_name="refund",
        arguments_hash=arguments_digest,
        run_id=run_id,
    )
    row, created = ledger.begin(
        key, tool_name="refund", plan_hash=digest, args_hash=arguments_digest
    )
    assert created and row.status == "pending"
    ledger.commit(key, {"ok": True})
    assert ledger.get(key).status == "committed" and ledger.get(key).result == {"ok": True}

    again, created = ledger.begin(
        key, tool_name="refund", plan_hash=digest, args_hash=arguments_digest
    )
    assert not created and again.status == "committed"

    # Pending row: LedgerGuard must halt instead of invoking the write.
    pending_key = idempotency_key(
        plan_hash_value=digest,
        call_index=0,
        tool_name="refund",
        arguments_hash=args_hash({"args": ["o2", 2], "kwargs": {}}),
        run_id="pending-halt",
    )
    pending_args = args_hash({"args": ["o2", 2], "kwargs": {}})
    ledger.begin(
        pending_key, tool_name="refund", plan_hash=digest, args_hash=pending_args
    )
    guard = LedgerGuard(ledger)
    guard.begin_run(plan_hash_value=digest, run_id="pending-halt")
    wrapped = guard.wrap(refund)
    with pytest.raises(IndeterminateWriteError, match="pending"):
        wrapped("o2", 2)
    assert ("refund", "o2", 2) not in CALLS


def test_sqlite_ledger_crash_recovery_and_resolution(tmp_path: Path):
    path = tmp_path / "writes.sqlite"
    ledger = SqliteWriteLedger(path)
    key = "run-1:0"
    ledger.begin(key, tool_name="refund")
    ledger.close()

    # Process "restarts": pending survives and recover marks indeterminate.
    ledger2 = SqliteWriteLedger(path)
    assert ledger2.get(key).status == "pending"
    assert ledger2.recover_pending() == 1
    assert ledger2.get(key).status == "indeterminate"

    ledger2.resolve_indeterminate(key, "committed", result={"ok": True})
    assert ledger2.get(key).status == "committed"
    assert ledger2.get(key).result == {"ok": True}

    # Committed dedup on retry
    row, created = ledger2.begin(key, tool_name="refund")
    assert not created and row.result == {"ok": True}
    ledger2.close()


def test_ledger_guard_returns_committed_without_reexec():
    ledger = MemoryWriteLedger()
    guard = LedgerGuard(ledger)
    plan = _plan_for('refund("o1", 5)\n')
    digest = plan_hash(plan)
    guard.begin_run(plan_hash_value=digest, run_id="r1")
    wrapped = guard.wrap(refund)
    assert wrapped("o1", 5) == {"ok": True, "order_id": "o1", "amount": 5}
    assert CALLS == [("refund", "o1", 5)]
    guard.end_run()

    guard.begin_run(plan_hash_value=digest, run_id="r1")
    assert wrapped("o1", 5) == {"ok": True, "order_id": "o1", "amount": 5}
    assert CALLS == [("refund", "o1", 5)]  # not called again


def test_ledger_guard_halts_on_pending(tmp_path: Path):
    path = tmp_path / "pending.sqlite"
    ledger = SqliteWriteLedger(path)
    guard = LedgerGuard(ledger)
    plan = _plan_for('refund("o2", 9)\n')
    digest = plan_hash(plan)
    guard.begin_run(plan_hash_value=digest, run_id="pending-run")
    arguments_digest = args_hash({"args": ["o2", 9], "kwargs": {}})
    key = idempotency_key(
        plan_hash_value=digest,
        call_index=0,
        tool_name="refund",
        arguments_hash=arguments_digest,
        run_id="pending-run",
    )
    ledger.begin(
        key, tool_name="refund", plan_hash=digest, args_hash=arguments_digest
    )
    wrapped = guard.wrap(refund)
    with pytest.raises(IndeterminateWriteError, match="pending"):
        wrapped("o2", 9)
    assert CALLS == []
    ledger.close()


def test_ledger_concurrency_safety():
    ledger = MemoryWriteLedger()
    errors = []
    results = []

    def worker(i):
        try:
            key = f"k:{i}"
            row, created = ledger.begin(key, tool_name="refund")
            assert created
            ledger.commit(key, {"i": i})
            results.append(ledger.get(key).result)
        except Exception as exc:  # noqa: BLE001
            errors.append(exc)

    threads = [threading.Thread(target=worker, args=(i,)) for i in range(20)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    assert errors == []
    assert sorted(r["i"] for r in results) == list(range(20))


# ---- WeaveTool integration -------------------------------------------------


def test_weave_tool_policy_deny_aborts_before_any_call():
    policy = RulePolicy(
        [PolicyRule(effect="deny", tools={"send_email"}, reason="email freeze")],
        default="allow",
    )
    tool = weave.WeaveTool([get_ticket, send_email], policy=policy)
    out = tool.run('send_email("a", "b")\nprint("done")\n')
    assert CALLS == []
    assert out.startswith("[policy denied]") and "email freeze" in out
    assert tool.last_policy_decision.effect == "deny"


def test_weave_tool_require_approval_without_handler_denies():
    policy = RulePolicy(
        [PolicyRule(effect="require_approval", effects={"irreversible"}, reason="need human")],
        default="allow",
    )
    tool = weave.WeaveTool([send_email], policy=policy)
    out = tool.run('send_email("a", "b")\n')
    assert CALLS == [] and out.startswith("[not approved]")
    assert "no approve= handler" in out


def test_weave_tool_require_approval_routes_through_approve():
    seen = []
    policy = RulePolicy(
        [PolicyRule(effect="require_approval", tools={"send_email"}, reason="review")],
        default="deny",
    )
    tool = weave.WeaveTool(
        [send_email],
        policy=policy,
        approve=lambda plan: seen.append(plan) or True,
        receipt_secret="k",
    )
    assert tool.run('send_email("a", "b")\nprint("ok")\n') == "ok\n"
    assert CALLS == [("send_email", "a", "b")]
    assert len(seen) == 1 and tool.last_receipt is not None
    assert tool.last_receipt.signature and verify_receipt(
        tool.last_receipt, tool.last_receipt.plan_hash, "k"
    )


def test_weave_tool_allow_still_respects_explicit_approve():
    policy = RulePolicy([PolicyRule(effect="allow", tools={"send_email"})], default="deny")
    tool = weave.WeaveTool(
        [send_email],
        policy=policy,
        approve=lambda plan: "manager said no",
    )
    out = tool.run('send_email("a", "b")\n')
    assert CALLS == [] and out.startswith("[not approved]") and "manager said no" in out


def test_weave_tool_policy_allow_without_approve_runs():
    policy = RulePolicy([{"effect": "allow", "effects": ["irreversible"]}], default="deny")
    tool = weave.WeaveTool([send_email], policy=policy)
    assert tool.run('send_email("a", "b")\nprint("x")\n') == "x\n"
    assert CALLS == [("send_email", "a", "b")]


def test_weave_tool_policy_exception_redacts_secrets():
    SECRET = "sk-PLANTED-weave-policy"

    def boom(plan, context=None):
        raise RuntimeError(f"vault {SECRET}")

    tool = weave.WeaveTool([send_email], policy=boom)
    out = tool.run('send_email("a", "b")\n')
    assert CALLS == [] and out.startswith("[policy denied]")
    assert SECRET not in out and "RuntimeError" in out


def test_weave_tool_write_ledger_dedup_and_indeterminate(tmp_path: Path):
    path = tmp_path / "tool.sqlite"
    ledger = SqliteWriteLedger(path)
    tool = weave.WeaveTool([refund], write_ledger=ledger, run_id="job-1", approve=lambda p: True)
    assert tool.run('print(refund("o9", 3))\n') == "{'ok': True, 'order_id': 'o9', 'amount': 3}\n"
    assert CALLS == [("refund", "o9", 3)]

    # Retry with same run_id returns committed result without re-executing.
    assert tool.run('print(refund("o9", 3))\n') == "{'ok': True, 'order_id': 'o9', 'amount': 3}\n"
    assert CALLS == [("refund", "o9", 3)]

    # Force indeterminate and ensure the next run halts safely.
    key = tool.ledger_guard.last_keys[0]
    ledger.mark_indeterminate(key, error="operator review")
    out = tool.run('print(refund("o9", 3))\n')
    assert out.startswith("error:") and "indeterminate" in out
    assert CALLS == [("refund", "o9", 3)]
    # Ledger error detail is host-internal; model output names the status only.
    assert "operator review" not in out
    ledger.close()


def test_run_id_collision_with_different_args_fails_closed():
    """Same run_id + call index must never return another call's committed result."""

    @weave.declare(effect="irreversible")
    def charge(user_id: str, cents: int) -> dict:
        CALLS.append(("charge", user_id, cents))
        return {"charged": cents}

    ledger = MemoryWriteLedger()
    tool = weave.WeaveTool(
        [charge], write_ledger=ledger, run_id="job-42", approve=lambda p: True
    )
    assert tool.run('print(charge("u1", 500))\n') == "{'charged': 500}\n"
    assert CALLS == [("charge", "u1", 500)]

    out = tool.run('print(charge("u2", 9900))\n')
    assert CALLS == [("charge", "u1", 500)], "second charge must not run or false-dedup"
    assert out.startswith("error:") and "collides with a different write" in out
    assert "{'charged': 500}" not in out and "{'charged': 9900}" not in out


def test_weave_tool_receipt_exposed_without_secret_material():
    tool = weave.WeaveTool(
        [send_email],
        approve=lambda p: True,
        receipt_secret="signing-key",
    )
    tool.run('send_email("a", "b")\n')
    receipt = tool.last_receipt
    assert isinstance(receipt, ApprovalReceipt)
    blob = json.dumps(receipt.to_dict())
    assert "signing-key" not in blob
    assert receipt.signature and len(receipt.signature) == 64


def test_weave_tool_write_ledger_incompatible_with_worker_pool():
    with pytest.raises(ValueError, match="write_ledger"):
        weave.WeaveTool([send_email], write_ledger=MemoryWriteLedger(), worker_pool=1)


def test_canonical_json_rejects_non_json():
    with pytest.raises(ValueError):
        canonical_json({1: "x"})
    with pytest.raises(ValueError):
        canonical_json({"x": object()})


def test_exports_are_available_from_package_root():
    assert weave.RulePolicy is RulePolicy
    assert weave.MemoryWriteLedger is MemoryWriteLedger
    assert weave.plan_hash is plan_hash
    assert weave.IndeterminateWriteError is IndeterminateWriteError
