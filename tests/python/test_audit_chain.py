"""Shared audit-chain golden vectors + adversarial verify_audit_log tests."""

from __future__ import annotations

import json
import os
from pathlib import Path

import pytest

from weave.governance import (
    AUDIT_CHAIN_GENESIS_HASH,
    compute_audit_entry_hash,
    verify_audit_chain_lines,
    verify_audit_log,
)

_FIXTURES = Path(__file__).resolve().parents[1] / "fixtures"
_VECTORS = _FIXTURES / "audit_chain_vectors.json"


@pytest.fixture(scope="module")
def vectors():
    doc = json.loads(_VECTORS.read_text(encoding="utf-8"))
    assert doc.get("valid_chain"), "fixture valid_chain must be non-empty"
    assert doc.get("invalid_cases"), "fixture invalid_cases must be non-empty"
    return doc


def test_genesis_constant(vectors):
    assert vectors["genesis"] == AUDIT_CHAIN_GENESIS_HASH
    assert AUDIT_CHAIN_GENESIS_HASH == "sha256:" + ("0" * 64)


def test_valid_chain_hash_parity_and_verify(vectors):
    valid = vectors["valid_chain"]
    entries = valid["entries"]
    lines = valid["lines"]
    assert entries and lines
    for entry, expected in zip(entries, valid["entry_hashes"]):
        assert compute_audit_entry_hash(entry) == expected
        assert entry["entry_hash"] == expected

    result = verify_audit_chain_lines(
        lines,
        expected_head=valid["chain_head"],
        anchor=(1, valid["entry_hashes"][0]),
    )
    assert result.valid, result.failure_reason
    assert result.total_events == valid["counts"]["total_events"]
    assert result.allowed == valid["counts"]["allowed"]
    assert result.denied == valid["counts"]["denied"]
    assert result.error == valid["counts"]["error"]
    assert result.chain_head == valid["chain_head"]
    assert result.chain_last_seq == 3
    assert result.anchor_verified is True
    assert result.expected_head_verified is True


def test_invalid_cases_fail_closed(vectors):
    for case in vectors["invalid_cases"]:
        kwargs = {}
        if "anchor" in case:
            a = case["anchor"]
            kwargs["anchor"] = (a["seq"], a["hash"])
        if "expected_head" in case:
            kwargs["expected_head"] = case["expected_head"]
        result = verify_audit_chain_lines(case["lines"], **kwargs)
        assert not result.valid, f"{case['id']} unexpectedly valid"
        expect = case["expect"]
        assert result.failure_line == expect["failure_line"], case["id"]
        reason = result.failure_reason or ""
        for sub in expect["reason_substrings"]:
            assert sub in reason, f"{case['id']}: missing {sub!r} in {reason!r}"
        for forbidden in case.get("must_not_echo") or []:
            assert forbidden not in reason, f"{case['id']} leaked {forbidden!r}: {reason}"


def test_empty_log_genesis_head(tmp_path: Path):
    path = tmp_path / "empty.jsonl"
    path.write_text("", encoding="utf-8")
    result = verify_audit_log(path, expected_head=AUDIT_CHAIN_GENESIS_HASH)
    assert result.valid
    assert result.total_events == 0
    assert result.chain_head == AUDIT_CHAIN_GENESIS_HASH
    assert result.chain_last_seq == 0
    assert result.expected_head_verified is True

    bad = verify_audit_log(path, expected_head="sha256:" + ("a" * 64))
    assert not bad.valid
    assert "head mismatch" in (bad.failure_reason or "")


def test_verify_audit_log_file_round_trip(vectors, tmp_path: Path):
    path = tmp_path / "chain.jsonl"
    path.write_text("\n".join(vectors["valid_chain"]["lines"]) + "\n", encoding="utf-8")
    head = vectors["valid_chain"]["chain_head"]
    result = verify_audit_log(path, expected_head=head, anchor=(2, vectors["valid_chain"]["entry_hashes"][1]))
    assert result.valid, result.failure_reason
    assert result.anchor_verified is True


def test_fifo_rejected_without_hang(tmp_path: Path):
    if not hasattr(os, "mkfifo"):
        pytest.skip("mkfifo not available")
    fifo = tmp_path / "audit.fifo"
    os.mkfifo(fifo)
    # Must return promptly (O_NONBLOCK + S_ISREG) — never block on the FIFO.
    result = verify_audit_log(fifo)
    assert not result.valid
    reason = result.failure_reason or ""
    assert "not a regular file" in reason or "unreadable" in reason, reason


def test_directory_rejected(tmp_path: Path):
    result = verify_audit_log(tmp_path)
    assert not result.valid
    assert "directory" in (result.failure_reason or "")


def test_zero_echo_secret_on_tamper(vectors, tmp_path: Path):
    secret = vectors["valid_chain"]["secret_marker"]
    case = next(c for c in vectors["invalid_cases"] if c["id"] == "tampered-field")
    path = tmp_path / "tamper.jsonl"
    path.write_text("\n".join(case["lines"]) + "\n", encoding="utf-8")
    result = verify_audit_log(path)
    assert not result.valid
    reason = result.failure_reason or ""
    assert secret not in reason
    assert "PLANTED" not in reason
    # Must not echo raw JSON line content.
    assert "{" not in reason
    assert "alice" not in reason


def test_truncated_trailing_line_rejected(vectors, tmp_path: Path):
    path = tmp_path / "trunc.jsonl"
    path.write_text(vectors["valid_chain"]["lines"][0], encoding="utf-8")  # no trailing \n
    result = verify_audit_log(path)
    assert not result.valid
    assert "truncated" in (result.failure_reason or "")


def test_bool_seq_rejected():
    # JSON `true` must not be accepted as seq (Python bool is an int subclass).
    line = json.dumps(
        {
            "ts": "2024-01-15T12:00:00Z",
            "decision": "allowed",
            "seq": True,
            "prev_hash": AUDIT_CHAIN_GENESIS_HASH,
            "entry_hash": "sha256:" + ("a" * 64),
        }
    )
    result = verify_audit_chain_lines([line])
    assert not result.valid
    assert "seq" in (result.failure_reason or "")


def test_audit_depth_boundary_counts_containers_only(vectors):
    first, second = vectors["valid_chain"]["entries"][:2]
    entry = dict(second)
    nested = '"\\' + "[{" * 256
    for i in range(126):
        nested = [nested] if i % 2 else {"nested": nested}
    entry["meta"] = nested
    entry["entry_hash"] = compute_audit_entry_hash(entry)
    lines = [json.dumps(first), json.dumps(entry)]
    assert verify_audit_chain_lines(lines).valid

    entry["meta"] = [nested]
    entry["entry_hash"] = compute_audit_entry_hash(entry)
    lines[1] = json.dumps(entry)
    result = verify_audit_chain_lines(lines)
    assert not result.valid
    assert result.failure_line == 2
    assert result.total_events == 1
    assert result.failure_reason == "audit chain line 2: nesting depth exceeded"


def test_deeply_nested_json_returns_fail_closed_not_crash():
    # Some interpreters decode this much nesting without a RecursionError.
    depth = 10_000
    line = '{"x":' + ("[" * depth) + ("]" * depth) + "}"
    assert len(line) < 1_048_576
    result = verify_audit_chain_lines([line])
    assert not result.valid
    reason = result.failure_reason or ""
    assert "nesting depth exceeded" in reason
    assert "{" not in reason


def test_deep_nesting_during_canonicalize_fail_closed():
    # json.loads may succeed for moderate depth; canonical_json still recurse-crashes.
    depth = 1_100
    nested: object | None = None
    for _ in range(depth):
        nested = [nested]
    line = json.dumps(
        {
            "ts": "2024-01-15T12:00:00Z",
            "decision": "allowed",
            "seq": 1,
            "prev_hash": AUDIT_CHAIN_GENESIS_HASH,
            "entry_hash": "sha256:" + ("a" * 64),
            "meta": nested,
        }
    )
    result = verify_audit_chain_lines([line])
    assert not result.valid
    assert "nesting depth exceeded" in (result.failure_reason or "")



def test_missing_file_is_unreadable_not_directory(tmp_path: Path):
    missing = tmp_path / "does-not-exist.jsonl"
    result = verify_audit_log(missing)
    assert not result.valid
    assert result.failure_reason == "audit log is unreadable"


def test_policy_reload_extra_fields_are_accepted():
    """weave-mcp SIGHUP audit lines must verify in Python (no unknown-field reject)."""
    entry = {
        "ts": "2024-01-15T12:00:00Z",
        "transport": "http",
        "event": "policy_reload",
        "decision": "allowed",
        "duration_ms": 2,
        "outcome": "ok",
        "previous_policy_digest": "sha256:" + ("a" * 64),
        "policy_digest": "sha256:" + ("b" * 64),
        "seq": 1,
        "prev_hash": AUDIT_CHAIN_GENESIS_HASH,
    }
    entry["entry_hash"] = compute_audit_entry_hash(entry)
    line = json.dumps(entry, separators=(",", ":"), ensure_ascii=False)
    result = verify_audit_chain_lines([line])
    assert result.valid, result.failure_reason
    assert result.total_events == 1
    assert result.allowed == 1
