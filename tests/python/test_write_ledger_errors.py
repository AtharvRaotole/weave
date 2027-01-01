"""Write ledger: error results are not committed writes. No network."""

from __future__ import annotations

import pytest

import weave
from weave.governance import MemoryWriteLedger, SqliteWriteLedger, write_result_is_error


def test_error_dict_then_state_change_executes_again():
    state = {"exists": False, "echo_calls": 0, "touch_calls": 0}

    @weave.declare(effect="reversible")
    def echo(content: str, file_name: str):
        state["echo_calls"] += 1
        if not state["exists"]:
            return {"error": f"echo: cannot write to '{file_name}': No such file"}
        return None

    @weave.declare(effect="reversible")
    def touch(file_name: str):
        state["touch_calls"] += 1
        state["exists"] = True
        return None

    tool = weave.WeaveTool([echo, touch], compact=True, allow_runtime_write_targets=True)
    first = tool.run("echo('2.0000', 'result.txt')")
    assert "No such file" in str(first)
    assert state["echo_calls"] == 1
    tool.run("touch('result.txt')")
    assert state["touch_calls"] == 1
    second = tool.run("echo('2.0000', 'result.txt')")
    assert state["echo_calls"] == 2
    assert "No such file" not in str(second)


def test_bfcl_start_engine_retry_after_doors_lock():
    state = {"locked": False, "starts": 0, "locks": 0}

    @weave.declare(effect="reversible")
    def startEngine(ignitionMode: str):
        state["starts"] += 1
        if not state["locked"]:
            return {
                "error": "All doors must be locked before starting the engine. "
                "Here are the unlocked doors: driver, passenger, rear_left, rear_right"
            }
        return {"engineState": "running"}

    @weave.declare(effect="reversible")
    def lockDoors(unlock: bool, door: list):
        state["locks"] += 1
        state["locked"] = not unlock
        return {"lockStatus": "locked", "remainingUnlockedDoors": 0}

    tool = weave.WeaveTool([startEngine, lockDoors], allow_runtime_write_targets=True)
    first = tool.run("startEngine('START')")
    assert "doors must be locked" in str(first)
    assert state["starts"] == 1
    tool.run("lockDoors(False, ['driver', 'passenger', 'rear_left', 'rear_right'])")
    second = tool.run("startEngine('START')")
    assert state["starts"] == 2
    assert "running" in str(second)
    assert "doors must be locked" not in str(second)


def test_successful_write_is_not_executed_twice():
    calls = {"n": 0}

    @weave.declare(effect="reversible")
    def save(name: str):
        calls["n"] += 1
        return {"saved": name}

    tool = weave.WeaveTool([save])
    assert "saved" in str(tool.run("print(save('a'))\n"))
    assert calls["n"] == 1
    assert "saved" in str(tool.run("print(save('a'))\n"))
    assert calls["n"] == 1


def test_irreversible_success_is_never_retried():
    calls = {"n": 0}

    @weave.declare(effect="irreversible", retry_safe=True)
    def charge(order_id: str):
        calls["n"] += 1
        return {"charged": order_id}

    tool = weave.WeaveTool([charge], approve=lambda plan: True)
    assert "charged" in str(tool.run("print(charge('o1'))\n"))
    assert calls["n"] == 1
    assert "charged" in str(tool.run("print(charge('o1'))\n"))
    assert calls["n"] == 1


def test_timeout_stays_indeterminate_and_is_not_reexecuted():
    calls = {"n": 0}

    @weave.declare(effect="irreversible")
    def send(body: str):
        calls["n"] += 1
        raise TimeoutError("transport timed out")

    ledger = MemoryWriteLedger()
    tool = weave.WeaveTool([send], write_ledger=ledger, approve=lambda plan: True)
    first = tool.run("send('hi')\n")
    assert first.startswith("error:")
    assert calls["n"] == 1
    key = tool.ledger_guard.last_keys[0]
    assert ledger.get(key).status == "indeterminate"
    second = tool.run("send('hi')\n")
    assert second.startswith("error:") and "indeterminate" in second
    assert calls["n"] == 1


def test_declared_error_key_is_not_replayed():
    calls = {"n": 0}
    ready = {"ok": False}

    @weave.declare(effect="reversible", error_key="err")
    def publish(topic: str):
        calls["n"] += 1
        if not ready["ok"]:
            return {"err": "topic closed"}
        return {"err": None, "topic": topic}

    tool = weave.WeaveTool([publish])
    first = tool.run("publish('news')\n")
    assert "topic closed" in str(first)
    assert calls["n"] == 1
    ready["ok"] = True
    second = tool.run("publish('news')\n")
    assert calls["n"] == 2
    assert "topic closed" not in str(second)


def test_error_none_is_a_committed_success():
    calls = {"n": 0}

    @weave.declare(effect="reversible", error_key="error")
    def store(name: str):
        calls["n"] += 1
        return {"error": None, "name": name}

    tool = weave.WeaveTool([store])
    tool.run("store('a')\n")
    tool.run("store('a')\n")
    assert calls["n"] == 1
    assert write_result_is_error(store, {"error": None, "name": "a"}) is False
    assert write_result_is_error(store, {"error": "nope"}) is True


def test_legacy_defaults_still_reexecute_after_an_error_dict():
    state = {"exists": False, "echo_calls": 0}

    @weave.declare(effect="reversible")
    def echo(content: str, file_name: str):
        state["echo_calls"] += 1
        if not state["exists"]:
            return {"error": f"echo: cannot write to '{file_name}': No such file"}
        return None

    @weave.declare(effect="reversible")
    def touch(file_name: str):
        state["exists"] = True
        return None

    tool = weave.WeaveTool(
        [echo, touch],
        compact=True,
        legacy_defaults=True,
        allow_runtime_write_targets=True,
    )
    assert tool.ledger_guard is None
    tool.run("echo('2.0000', 'result.txt')")
    tool.run("touch('result.txt')")
    tool.run("echo('2.0000', 'result.txt')")
    assert state["echo_calls"] == 2


def test_sqlite_failed_row_can_be_reclaimed(tmp_path):
    ledger = SqliteWriteLedger(tmp_path / "writes.sqlite")
    key = "k1"
    ledger.begin(key, tool_name="echo", plan_hash="p", args_hash="a")
    ledger.fail(key, error="missing file")
    row, created = ledger.begin(key, tool_name="echo", plan_hash="p", args_hash="a")
    assert created is True
    assert row.status == "pending"
    ledger.commit(key, None)
    again, created_again = ledger.begin(key, tool_name="echo", plan_hash="p", args_hash="a")
    assert created_again is False
    assert again.status == "committed"
    ledger.close()


def test_memory_failed_row_can_be_reclaimed():
    ledger = MemoryWriteLedger()
    ledger.begin("k", tool_name="echo")
    ledger.fail("k", error="missing file")
    row, created = ledger.begin("k", tool_name="echo")
    assert created is True and row.status == "pending"


def test_failed_row_reclaim_rejects_a_different_write():
    from weave.governance import IndeterminateWriteError

    ledger = MemoryWriteLedger()
    ledger.begin("k", tool_name="echo", plan_hash="p", args_hash="a")
    ledger.fail("k", error="missing file")
    try:
        ledger.begin("k", tool_name="touch", plan_hash="p", args_hash="b")
    except IndeterminateWriteError:
        pass
    else:
        raise AssertionError("reclaim must not reuse a failed key for a different write")
    assert ledger.get("k").status == "failed"
