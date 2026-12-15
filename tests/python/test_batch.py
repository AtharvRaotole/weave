"""Compare unsorted case sets, including the private test in a fresh interpreter."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

import pytest

from weave import callcheck


def send(to):
    return {"type": "tool_call", "name": "send", "args": {"to": to}}


def row(key, *calls):
    return {"id": key, "calls": list(calls)}


def save(path, *cases):
    path.write_text("".join(json.dumps(case, ensure_ascii=False) + "\n" for case in cases), encoding="utf-8")


def compare(tmp_path, *opts):
    return callcheck.main(["--batch", str(tmp_path / "a.jsonl"), str(tmp_path / "b.jsonl"), *opts])


def test_match_by_id_keep_per_case_order_and_require_all_cases(tmp_path, capsys):
    a, b = tmp_path / "a.jsonl", tmp_path / "b.jsonl"
    first, second = send("one"), send("two")
    save(a, row("secret-a", first, second), row("secret-b"), row("secret-c", first))
    save(b, row("secret-c", first, first), row("secret-a", second, first), row("secret-d"))
    assert compare(tmp_path) == 3
    out = capsys.readouterr()
    assert "secret" not in out.out + out.err and "one" not in out.out + out.err
    counts = json.loads(out.out)
    assert counts.pop("first_difference").startswith("approved line 1")
    assert counts == {"matched": 0, "changed": 2, "missing": 1, "unexpected": 1}
    save(b, row("secret-b"), row("secret-c", first), row("secret-a", first, second))
    assert compare(tmp_path, "--pytest", str(tmp_path / "test_clean.py"), "--show-values") == 0
    assert json.loads(capsys.readouterr().out)["matched"] == 3
    assert not (tmp_path / "test_clean.py").exists()


@pytest.mark.parametrize("bad", [
    "", "\n", "null", "[]", "{}", '{"id":"s","calls":null}', '{"id":1,"calls":[]}',
    '{"id":" ","calls":[]}', '{"id":"s","id":"t","calls":[]}', '{"id":"s","calls":[],"extra":1}',
    '{"id":"s","calls":[{"name":"lookup","args":{},"status":"incomplete"}]}',
    '{"id":"s","calls":[]}\n{"id":"s","calls":[]}', '{"id":"s","calls":[]}\n\n',
])
def test_malformed_recordings_have_no_verdict_or_export(tmp_path, bad, capsys):
    save(tmp_path / "a.jsonl", row("private", send("secret")))
    (tmp_path / "b.jsonl").write_text(bad, encoding="utf-8")
    test = tmp_path / "test_writes.py"
    assert compare(tmp_path, "--read", "lookup", "--show-values", "--pytest", str(test)) == 2
    out = capsys.readouterr()
    assert not test.exists() and not out.out and "secret" not in out.err


@pytest.mark.parametrize("portable", [False, True])
def test_replay_pins_full_batch_and_redacts_failed_values(tmp_path, portable):
    a, b = tmp_path / "a.jsonl", tmp_path / "b.jsonl"
    test = tmp_path / "test_batch.py"
    key = "private-雪\u2028'\nraise Exception()"
    approved = [row(key, send("owner")), row("no-write")]
    save(a, *approved)
    save(b, row("no-write"), row(key, send("private-failure")))
    if portable:
        shutil.copyfile(callcheck.__file__, tmp_path / "callcheck.py")
    cmd = [sys.executable, "-S", "callcheck.py"] if portable else [sys.executable, "-m", "weave", "callcheck"]
    args = ["--batch", a.name, b.name, "--pytest", test.name, "--show-values"]

    def run(command, status):
        p = subprocess.run(command, cwd=tmp_path, text=True, capture_output=True, timeout=15,
                           env={**os.environ, "PYTEST_DISABLE_PLUGIN_AUTOLOAD": "1"})
        assert p.returncode == status, p.stdout + p.stderr
        assert "private-" not in p.stdout + p.stderr
        return p.stdout + p.stderr

    run(cmd + args[:-1], 2)
    assert not test.exists()
    run(cmd + args, 3)
    original = test.read_bytes()
    assert b"private-failure" not in original
    if os.name == "posix":
        assert test.stat().st_mode & 0o077 == 0
    run(cmd + args, 2)
    assert test.read_bytes() == original
    a.write_bytes(b.read_bytes())
    direct = [sys.executable, "-O", *(["-S"] if portable else []), test.name]
    assert "arguments changed" in run(direct, 1)
    save(b, approved[0])
    assert "missing" in run(direct, 1)
    save(b, *approved, row("unexpected"))
    assert "unexpected" in run(direct, 1)
    b.unlink()
    assert "invalid" in run(direct, 1)
    save(b, *reversed(approved))
    run(direct, 0)
    run([sys.executable, "-m", "pytest", "-q", test.name], 0)


def test_invalid_line_after_a_difference_prevents_partial_results(tmp_path, capsys):
    save(tmp_path / "a.jsonl", row("case"))
    save(tmp_path / "b.jsonl", row("case", send("private")), row("case"))
    assert compare(tmp_path) == 2
    out = capsys.readouterr()
    assert not out.out and "invalid candidate line 2" in out.err and "private" not in out.err


def test_read_exclusions_and_cross_format(tmp_path):
    save(tmp_path / "a.jsonl", row("id", send("right")))
    save(tmp_path / "b.jsonl", row("id", {"name": "lookup", "args": {}},
                                   {"type": "tool_use", "name": "send", "input": {"to": "right"}}))
    assert compare(tmp_path) == 3
    assert compare(tmp_path, "--read", "lookup") == 0


def test_readme_batch_fixture(tmp_path, capsys):
    examples = Path(__file__).resolve().parents[2] / "examples" / "recordings"
    shutil.copyfile(examples / "approved.jsonl", tmp_path / "a.jsonl")
    shutil.copyfile(examples / "candidate.jsonl", tmp_path / "b.jsonl")
    assert compare(tmp_path) == 3
    result = json.loads(capsys.readouterr().out)
    assert result["matched"] == 1 and result["changed"] == 2
    shutil.copyfile(examples / "repaired.jsonl", tmp_path / "b.jsonl")
    assert compare(tmp_path) == 0
    assert json.loads(capsys.readouterr().out)["matched"] == 3
