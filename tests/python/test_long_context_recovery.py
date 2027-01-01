"""Tests for long-context compaction, truthful WriteGate pauses, partial-run recovery, and ledger soft-error retry."""

from __future__ import annotations

import weave
from weave.agent_tool import _compact_stdout, compact_preview
from weave.governance import LedgerGuard, MemoryWriteLedger, SqliteWriteLedger


def test_compact_preview_preserves_scalar_keys_next_to_large_padding():
    payload = {
        "metadata": "Manufacturer: Audi; Model: A6; " * 120,
        "fuelLevel": 7.5,
        "doors": ["driver", "passenger"],
    }
    preview = compact_preview(payload, max_chars=350)
    assert "fuelLevel" in preview
    assert "7.5" in preview
    assert "doors" in preview
    assert len(preview) <= 450


def test_compact_preview_preserves_list_head_tail_and_length():
    payload = {"files": ["report.txt", "summary.txt"] + [f"img_{i}.jpg" for i in range(500)] + ["final.txt"]}
    preview = compact_preview(payload, max_chars=350)
    assert "report.txt" in preview
    assert "final.txt" in preview
    assert "len=503" in preview


def test_compact_stdout_compacts_oversized_dict_lines_and_keeps_short_lines():
    short = "ok: 42"
    assert _compact_stdout(short, line_limit=500) == short
    big = repr({"price": 310.23, "MA(5)": [234.34] * 2000, "status": "open"})
    out = _compact_stdout(f"header\n{big}\nfooter", line_limit=600)
    lines = out.splitlines()
    assert lines[0] == "header"
    assert lines[2] == "footer"
    assert "310.23" in lines[1] and "open" in lines[1]
    assert "[compacted from" in lines[1]


def test_partial_run_error_reports_committed_calls_and_recovery_hint():
    @weave.declare(effect="reversible", error_key="error")
    def cd(folder: str) -> dict:
        return {"cwd": folder}

    @weave.declare(effect="reversible", error_key="error")
    def write_item(name: str) -> dict:
        return {"error": f"missing precondition for {name}"}

    tool = weave.WeaveTool([cd, write_item], compact=True, allow_runtime_write_targets=True)
    out = tool.run("cd('docs')\nwrite_item('a.txt')")
    assert "[partial run]" in out
    assert "cd" in out
    assert "[next step]" in out


def test_write_ledger_does_not_replay_stale_soft_error_after_precondition_fix(tmp_path):
    for ledger in (MemoryWriteLedger(), SqliteWriteLedger(tmp_path / "ledger.db")):
        state = {"exists": False, "echo_calls": 0}

        @weave.declare(effect="reversible", error_key="error")
        def echo(content: str, file_name: str):
            state["echo_calls"] += 1
            if not state["exists"]:
                return {"error": f"No such file: {file_name}"}
            return {"ok": True, "written": content}

        @weave.declare(effect="reversible")
        def touch(file_name: str):
            state["exists"] = True
            return {"created": file_name}

        tool = weave.WeaveTool(
            [echo, touch],
            compact=True,
            allow_runtime_write_targets=True,
            write_ledger=ledger,
        )
        r1 = tool.run("echo('hello', 'out.txt')")
        assert "No such file" in r1
        tool.run("touch('out.txt')")
        r3 = tool.run("echo('hello', 'out.txt')")
        assert "hello" in r3 and "No such file" not in r3
        assert state["echo_calls"] == 2
        # Committed write STILL replays without calling the backend a third time.
        r4 = tool.run("echo('hello', 'out.txt')")
        assert "hello" in r4
        assert state["echo_calls"] == 2
