"""Opt-in completion check for fixed, ordered writes. It never executes or retries."""
from __future__ import annotations

from dataclasses import dataclass
from typing import Literal

from .governance import args_hash, plan_hash, verify_receipt

Status = Literal["complete", "incomplete", "unknown", "invalid", "unverified_approval"]


@dataclass(frozen=True)
class RequiredWrite:
    """Host-declared write ordinal, tool, and canonical invocation argument hash."""

    index: int
    tool: str
    arguments_hash: str


@dataclass(frozen=True)
class WriteEvidence:
    """Trusted backend adapter result, not model output or a Weave ledger row."""

    operation_key: str
    result: Literal["confirmed", "not_committed", "unknown"]
    proof_id: str | None = None


@dataclass(frozen=True)
class Completion:
    status: Status
    required: int = 0
    confirmed: int = 0
    not_committed: int = 0
    unknown: int = 0


def operation_key(plan_digest: str, run_id: str, write: RequiredWrite) -> str:
    """Bind independently observed operation identity to its plan and attempt.

    The ledger's plain run_id:index key is not sufficient on its own.
    """
    return args_hash([plan_digest, run_id, write.index, write.tool, write.arguments_hash])


def _hex(value):
    return (type(value) is str and len(value) == 64
            and all(char in "0123456789abcdef" for char in value))


def _opaque(value):
    return type(value) is str and 0 < len(value) <= 256 and bool(value.strip())


def assess_completion(plan, receipt, *, secret, run_id, required, evidence) -> Completion:
    """Assess authoritative evidence for a single run of fixed writes.

    Supply a trusted plan and the ordered write intent independently established
    by the host (not by final model text). The host binds this intent to its
    approval and gives the backend adapter the same unique per-attempt run ID.
    The adapter must construct observations from that attempt's actual action
    and durable outcome. Do not label already-correct state, unsigned tool
    replies, a local committed ledger row, or an approval as confirmed.
    """
    invalid = Completion("invalid")
    if not _opaque(run_id) or type(required) not in (tuple, list) or not required:
        return invalid
    if type(evidence) not in (tuple, list) or len(evidence) > len(required):
        return invalid

    try:
        writes = [c for c in plan["calls"] if c["effect"] in ("reversible", "irreversible")]
        if plan.get("may_write") is not True or len(writes) != len(required):
            return invalid
        for i, (call, need) in enumerate(zip(writes, required)):
            if (type(need) is not RequiredWrite or type(need.index) is not int or need.index != i
                    or not _opaque(need.tool) or not _hex(need.arguments_hash)
                    or call["tool"] != need.tool
                    or type(call.get("min_count")) is not int or call["min_count"] != 1
                    or type(call.get("max_count")) is not int or call["max_count"] != 1):
                return invalid
        digest = plan_hash(plan)
    except (KeyError, TypeError, ValueError, AttributeError, RecursionError):
        return invalid

    if (type(secret) not in (bytes, str) or not secret or receipt is None):
        return Completion("unverified_approval", len(required))
    try:
        if not verify_receipt(receipt, digest, secret, plan_write_tools={r.tool for r in required}):
            return Completion("unverified_approval", len(required))
    except (KeyError, TypeError, ValueError, AttributeError, RecursionError):
        return Completion("unverified_approval", len(required))

    keys = {operation_key(digest, run_id, write) for write in required}
    seen, proofs = set(), set()
    confirmed = not_committed = 0
    for observed in evidence:
        if (type(observed) is not WriteEvidence or not _hex(observed.operation_key)
                or observed.operation_key not in keys or observed.operation_key in seen
                or type(observed.result) is not str
                or observed.result not in ("confirmed", "not_committed", "unknown")):
            return invalid
        seen.add(observed.operation_key)
        if observed.result == "unknown":
            if observed.proof_id is not None:
                return invalid
            continue
        if not _opaque(observed.proof_id) or observed.proof_id in proofs:
            return invalid
        proofs.add(observed.proof_id)
        confirmed += observed.result == "confirmed"
        not_committed += observed.result == "not_committed"
    unknown = len(required) - confirmed - not_committed
    status: Status = "incomplete" if not_committed else "unknown" if unknown else "complete"
    return Completion(status, len(required), confirmed, not_committed, unknown)
