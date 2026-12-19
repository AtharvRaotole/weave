from dataclasses import replace
from pathlib import Path
import runpy
from secrets import token_bytes

from weave.completion import RequiredWrite, WriteEvidence, assess_completion, operation_key
from weave.governance import args_hash, issue_receipt, plan_hash


def test_completion_exact_evidence_and_invalid_controls():
    plan = {"calls": [{"tool": "mark", "effect": "irreversible", "min_count": 1, "max_count": 1}],
            "may_write": True}
    secret, run_id = token_bytes(32), "current-run"
    receipt = issue_receipt(plan, secret=secret)
    required = RequiredWrite(0, "mark", args_hash({"args": ["alpha"], "kwargs": {}}))

    def key(write=required, attempt=run_id):
        return operation_key(plan_hash(plan), attempt, write)

    def assess(records, approval=receipt):
        return assess_completion(plan, approval, secret=secret, run_id=run_id,
                                 required=[required], evidence=records).status

    proof = WriteEvidence(key(), "confirmed", "transaction-a")
    assert assess([proof]) == "complete"
    assert assess([]) == "unknown"
    assert assess([WriteEvidence(key(), "unknown")]) == "unknown"
    assert assess([WriteEvidence(key(), "not_committed", "transaction-b")]) == "incomplete"
    assert assess([proof, proof]) == "invalid"
    assert assess([replace(proof, operation_key=key(attempt="old-run"))]) == "invalid"
    assert assess([replace(proof, operation_key=key(replace(required, arguments_hash=args_hash(["beta"]))))]) == "invalid"
    assert assess([replace(proof, proof_id=None)]) == "invalid"
    assert assess([replace(proof, result="ok")]) == "invalid"
    assert assess([proof], issue_receipt(plan)) == "unverified_approval"
    assert assess([proof], None) == "unverified_approval"
    assert assess([proof], replace(receipt, plan_hash="0" * 64)) == "unverified_approval"


def test_real_weave_tool_boundary():
    scenario = runpy.run_path(str(Path(__file__).resolve().parents[2] /
                                  "examples" / "receipt_completion.py"))["scenario"]
    result, state = scenario()
    assert (result.status, result.confirmed, state) == ("complete", 2, {"alpha": "done", "beta": "done"})
    result, state = scenario("silent_noop")
    assert (result.status, result.confirmed, result.not_committed, state) == (
        "incomplete", 1, 1, {"alpha": "done"})
    result, state = scenario("silent_first")
    assert (result.status, result.confirmed, result.not_committed, state) == (
        "incomplete", 1, 1, {"beta": "done"})
    result, state = scenario("timeout")
    assert (result.status, result.confirmed, result.unknown, state) == (
        "unknown", 1, 1, {"alpha": "done"})
    result, state = scenario("denied")
    assert (result.status, state) == ("unverified_approval", {})


def test_same_backend_proof_cannot_confirm_distinct_operations():
    plan = {"calls": [
        {"tool": "mark", "effect": "irreversible", "min_count": 1, "max_count": 1},
        {"tool": "mark", "effect": "irreversible", "min_count": 1, "max_count": 1},
    ], "may_write": True}
    required = [RequiredWrite(i, "mark", args_hash([value]))
                for i, value in enumerate(("alpha", "beta"))]
    secret, run_id = token_bytes(32), "run-1"
    digest, receipt = plan_hash(plan), issue_receipt(plan, secret=secret)
    records = [WriteEvidence(operation_key(digest, run_id, one), "confirmed", "same-proof")
               for one in required]
    result = assess_completion(plan, receipt, secret=secret, run_id=run_id,
                               required=required, evidence=records)
    assert result.status == "invalid"
