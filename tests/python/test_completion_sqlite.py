"""Check actual SQLite writes through WeaveTool, without a model or external backend."""
from __future__ import annotations

from contextlib import closing
from pathlib import Path
from secrets import token_bytes, token_hex
import sqlite3

import pytest

import weave
from weave.completion import RequiredWrite, WriteEvidence, assess_completion, operation_key
from weave.governance import args_hash, plan_hash

SOURCE = 'apply("alpha", 1)\napply("beta", 1)\n'
TARGETS = ("alpha", "beta")


def initialize(path: Path):
    with closing(sqlite3.connect(path)) as db, db:
        db.executescript("""
        CREATE TABLE tally(id TEXT PRIMARY KEY, total INTEGER NOT NULL);
        CREATE TABLE journal (
            run_id TEXT NOT NULL, ordinal INTEGER NOT NULL,
            plan TEXT NOT NULL, tool TEXT NOT NULL, arguments_hash TEXT NOT NULL,
            proof_id TEXT NOT NULL UNIQUE,
            outcome TEXT NOT NULL CHECK(outcome IN ('confirmed','not_committed')),
            PRIMARY KEY (run_id, ordinal)
        );
        """)


def argument_fingerprint(target, delta):
    return args_hash({"args": [target, delta], "kwargs": {}})


def write(path, attempt, ordinal, digest, target, delta, fault):
    if fault == "response_unknown":
        raise TimeoutError("No durable result available")
    result = "not_committed" if fault == "silent_noop" else "confirmed"
    with closing(sqlite3.connect(path)) as db, db:
        if result == "confirmed":
            db.execute("""INSERT INTO tally VALUES (?, ?)
                          ON CONFLICT(id) DO UPDATE SET total = total + excluded.total""",
                       (target, delta))
        db.execute("INSERT INTO journal VALUES (?,?,?,?,?,?,?)",
                   (attempt, ordinal, digest, "apply", argument_fingerprint(target, delta),
                    token_hex(16), result))
    # Fault injected after the database transaction committed, not inside it.
    if fault == "lost_after_commit":
        raise TimeoutError("Response lost after commit")
    return "ok"


def inspect(path, attempt):
    """Read immutable operation identities from a fresh read-only snapshot."""
    with closing(sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("BEGIN")
        rows = db.execute("""SELECT run_id, ordinal, plan, tool, arguments_hash, proof_id, outcome
                             FROM journal WHERE run_id = ? ORDER BY ordinal""", (attempt,)).fetchall()
        domain = dict(db.execute("SELECT id, total FROM tally ORDER BY id"))
    evidence = tuple(WriteEvidence(operation_key(digest, run, RequiredWrite(i, tool, args)),
                                   outcome, proof)
                     for run, i, digest, tool, args, proof, outcome in rows)
    return evidence, domain


def scenario(path: Path, fault=None, *, prior_attempt=None):
    secret, attempt = token_bytes(32), token_hex(16)
    calls = []
    intent = tuple(RequiredWrite(i, "apply", argument_fingerprint(target, 1))
                   for i, target in enumerate(TARGETS))

    @weave.declare(effect="irreversible")
    def apply(target: str, delta: int) -> str:
        ordinal = len(calls)
        calls.append((target, delta))
        return write(path, attempt, ordinal, digest, target, delta, fault if ordinal == 1 else None)

    tool = weave.WeaveTool([apply], approve=lambda p: plan_hash(p) == digest, receipt_secret=secret)
    plan = tool.plan(SOURCE)
    digest = plan_hash(plan)
    text = tool.run(SOURCE)
    # Independent of the tool return text. Do not replay on ambiguous outcomes.
    observed, domain = inspect(path, attempt)
    result = assess_completion(plan, tool.last_receipt, secret=secret, run_id=attempt,
                               required=intent, evidence=observed)
    stale = None
    if prior_attempt is not None:
        earlier, _ = inspect(path, prior_attempt)
        stale = assess_completion(plan, tool.last_receipt, secret=secret, run_id=attempt,
                                  required=intent, evidence=earlier).status
    return {"status": result.status, "confirmed": result.confirmed, "unknown": result.unknown,
            "not_committed": result.not_committed, "calls": len(calls), "domain": domain,
            "tool_reported_error": text.startswith("error:"),
            "observed_records": len(observed), "stale_status": stale}, attempt



@pytest.mark.parametrize(("fault", "expected_status", "expected_state"), [
    (None, "complete", {"alpha": 1, "beta": 1}),
    ("silent_noop", "incomplete", {"alpha": 1}),
    ("response_unknown", "unknown", {"alpha": 1}),
])
def test_sqlite_write_outcome_through_weave(tmp_path, fault, expected_status, expected_state):
    path = tmp_path / "effects.sqlite"
    initialize(path)
    result, _ = scenario(path, fault)
    assert (result["status"], result["domain"], result["calls"]) == (expected_status, expected_state, 2)
    assert result["tool_reported_error"] == (fault == "response_unknown")


def test_sqlite_lost_reply_reconciles_without_replay(tmp_path):
    path = tmp_path / "effects.sqlite"
    initialize(path)
    result, _ = scenario(path, "lost_after_commit")
    assert result["tool_reported_error"]
    assert (result["status"], result["confirmed"], result["observed_records"]) == ("complete", 2, 2)
    assert (result["calls"], result["domain"]) == (2, {"alpha": 1, "beta": 1})


def test_sqlite_preexisting_state_and_stale_proof_do_not_confirm_new_run(tmp_path):
    path = tmp_path / "effects.sqlite"
    initialize(path)
    _, prior = scenario(path)
    result, _ = scenario(path, "response_unknown", prior_attempt=prior)
    assert (result["status"], result["stale_status"], result["domain"]) == (
        "unknown", "invalid", {"alpha": 2, "beta": 1})


def test_sqlite_effect_rolls_back_when_journal_insert_fails(tmp_path):
    path = tmp_path / "effects.sqlite"
    initialize(path)
    write(path, "run-1", 0, "plan-1", "alpha", 1, None)
    with pytest.raises(sqlite3.IntegrityError):
        write(path, "run-1", 0, "plan-1", "alpha", 1, None)
    records, state = inspect(path, "run-1")
    assert (len(records), state) == (1, {"alpha": 1})
