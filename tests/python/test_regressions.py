"""Exercise generated tests in fresh interpreters, including after repairs."""

import importlib
import json
import os
import runpy
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import pytest

from weave.callcheck import check_agent, main


def proposal(recipient):
    return [{"name": "send", "args": {"to": recipient}}]


@pytest.fixture
def adapter(tmp_path, monkeypatch):
    monkeypatch.syspath_prepend(str(tmp_path))
    path = tmp_path / "offline_fixture.py"
    path.write_text("""
def propose(request):
    if request.get("crash"):
        raise RuntimeError("secret-provider-message")
    if request.get("partial"):
        return [{"type": "tool_call_chunk"}]
    return [{"name": "send", "args": {"to": request.pop("recipient")}}]
""")
    module = importlib.import_module("offline_fixture")
    try:
        yield module.propose
    finally:
        sys.modules.pop(module.__name__)


def run_tests(directory, code):
    result = subprocess.run(
        [sys.executable, "-m", "pytest", "-q"],
        cwd=directory, text=True, capture_output=True, timeout=30,
        env={**os.environ, "PYTEST_DISABLE_PLUGIN_AUTOLOAD": "1"},
    )
    assert result.returncode == code, result.stdout + result.stderr
    return result.stdout + result.stderr


def test_agent_failure_is_a_real_test_against_future_code(tmp_path, adapter):
    out = tmp_path / "regressions"
    request = {"recipient": "private-team", "text": "'\nraise ValueError() # 🐍"}
    expected = proposal("private-owner")
    with pytest.raises(AssertionError, match="arguments changed"):
        check_agent(adapter, request, expected, save_to=out)
    assert request["recipient"] == "private-team"
    test, = out.glob("test_*.py")
    if os.name == "posix":
        assert test.stat().st_mode & 0o077 == 0
    expected.clear()
    report = run_tests(tmp_path, 1)
    assert "arguments changed" in report
    assert "private-owner" not in report and "private-team" not in report
    path = tmp_path / "offline_fixture.py"
    path.write_text('def propose(request):\n    return ' + repr(proposal("private-owner")))
    run_tests(tmp_path, 0)
    path.write_text('def propose(request):\n    return []')
    assert "missing proposal" in run_tests(tmp_path, 1)


@pytest.mark.parametrize("key,reason", [("crash", "agent raised"), ("partial", "incomplete")])
def test_crash_or_incomplete_result_never_becomes_an_expected_noop(tmp_path, adapter, key, reason):
    with pytest.raises(AssertionError, match=reason):
        check_agent(adapter, {key: True}, [], save_to=tmp_path)
    test, = tmp_path.glob("test_*.py")
    assert "secret-provider-message" not in test.read_text()
    with pytest.raises(AssertionError, match=reason):
        runpy.run_path(str(test))["test_agent_writes"]()


def test_no_capture_on_success_or_invalid_expectation(tmp_path, adapter):
    out = tmp_path / "cases"
    check_agent(adapter, {"recipient": "a"}, proposal("a"), save_to=out)
    with pytest.raises(ValueError):
        check_agent(adapter, {}, [{"type": "unknown"}], save_to=out)
    with pytest.raises(ValueError):
        check_agent(adapter, {"key": float("inf")}, [], save_to=out)
    with pytest.raises(ValueError):
        check_agent(lambda _: [], {}, [], save_to=out)
    assert not out.exists()


def test_duplicate_failures_share_one_test_and_preserve_edits(tmp_path, adapter):
    def capture(_):
        with pytest.raises(AssertionError, match="^additional proposal at position 1$"):
            check_agent(adapter, {"recipient": "new"}, [], save_to=tmp_path)

    with ThreadPoolExecutor(4) as pool:
        list(pool.map(capture, range(12)))
    test, = tmp_path.glob("test_*.py")
    test.write_text("# manually reviewed")
    with pytest.raises(AssertionError, match="Could not save"):
        check_agent(adapter, {"recipient": "new"}, [], save_to=tmp_path)
    assert test.read_text() == "# manually reviewed"


def test_cli_freezes_only_reviewed_writes_and_rereads_candidate(tmp_path, capsys):
    a, b, test = (tmp_path / name for name in ("before.json", "after's.json", "test_send.py"))
    read = {"name": "lookup", "args": {"id": "private-read"}}
    good = proposal("private-owner")
    a.write_text(json.dumps([read] + good))
    b.write_text(json.dumps(good))
    args = [str(a), str(b), "--read", "lookup", "--pytest", str(test)]
    assert main(args) == 2
    args.append("--show-values")
    assert main(args) == 0 and not test.exists()
    b.write_text("invalid")
    assert main(args) == 2 and not test.exists()
    b.write_text(json.dumps(good * 2))
    assert main(args) == 3
    content = test.read_bytes()
    assert b"private-read" not in content
    assert main(args) == 2 and test.read_bytes() == content
    a.write_text(b.read_text())
    assert "additional proposal" in run_tests(tmp_path, 1)
    b.write_text(json.dumps([{"type": "tool_use", "name": "send", "input": {"to": "private-owner"}}]))
    run_tests(tmp_path, 0)
    b.unlink()
    assert "recording missing" in run_tests(tmp_path, 1)
    out, err = capsys.readouterr()
    assert "private-" not in out + err


def test_cli_preserves_typed_writes_and_rejects_invalid_candidate(tmp_path):
    a, b, test = (tmp_path / name for name in ("a.json", "b.json", "test_one.py"))
    a.write_text(json.dumps(proposal(1)))
    b.write_text(json.dumps(proposal(True)))
    assert main([str(a), str(b), "--show-values", "--pytest", str(test)]) == 3
    replay = runpy.run_path(str(test))["test_agent_writes"]
    with pytest.raises(AssertionError, match="arguments changed"):
        replay()
    b.write_text('[{"type":"tool_call_chunk"}]')
    with pytest.raises(AssertionError, match="incomplete"):
        replay()
    b.write_text(a.read_text())
    replay()


def test_standalone_exports_without_weave_installed(tmp_path):
    import shutil
    from weave import callcheck

    shutil.copy(callcheck.__file__, tmp_path / "callcheck.py")
    (tmp_path / "before.json").write_text(json.dumps(proposal("owner")))
    (tmp_path / "after.json").write_text("[]")
    result = subprocess.run(
        [sys.executable, "-S", "callcheck.py", "before.json", "after.json",
         "--pytest", "test_send.py", "--show-values"], cwd=tmp_path, timeout=10,
        env={**os.environ, "PYTHONPATH": ""}, capture_output=True, text=True,
    )
    assert result.returncode == 3 and "missing proposal" in result.stderr
    (tmp_path / "after.json").write_text(json.dumps(proposal("owner")))
    subprocess.run(
        [sys.executable, "-S", "-c", "import test_send; test_send.test_agent_writes()"],
        cwd=tmp_path, env={**os.environ, "PYTHONPATH": ""}, check=True, timeout=10,
    )


def test_async_capture_replays_in_plain_python_and_pytest(tmp_path, monkeypatch):
    import asyncio
    from weave.callcheck import acheck_agent

    monkeypatch.syspath_prepend(str(tmp_path))
    path = tmp_path / "async_fixture.py"
    path.write_text("""
import asyncio

async def plan(request):
    await asyncio.sleep(0)
    if request.get("stop"):
        raise asyncio.CancelledError()
    if request.get("crash"):
        raise RuntimeError("secret callback information")
    return [{"type": "tool_use", "name": "send", "input": {"to": "team"}}]
""")
    plan = importlib.import_module("async_fixture").plan
    try:
        with pytest.raises(TypeError):
            check_agent(plan, {}, [], save_to=tmp_path)
        with pytest.raises(asyncio.CancelledError):
            asyncio.run(acheck_agent(plan, {"stop": True}, [], save_to=tmp_path))
        asyncio.run(acheck_agent(plan, {}, proposal("team"), save_to=tmp_path))
        assert not list(tmp_path.glob("test_*.py"))

        with pytest.raises(AssertionError, match="arguments changed"):
            asyncio.run(acheck_agent(plan, {}, proposal("owner"), save_to=tmp_path))
        test, = tmp_path.glob("test_*.py")
        failed = subprocess.run([sys.executable, str(test)], capture_output=True,
                                text=True, timeout=15)
        assert failed.returncode == 1 and "arguments changed" in failed.stderr
        with pytest.raises(AssertionError, match="agent raised"):
            asyncio.run(acheck_agent(plan, {"crash": True}, proposal("owner"), save_to=tmp_path))
        report = run_tests(tmp_path, 1)
        assert "2 failed" in report and "secret callback" not in report
        path.write_text('async def plan(request):\n    return ' + repr(proposal("owner")))
        run_tests(tmp_path, 0)
        subprocess.run([sys.executable, str(test)], check=True, timeout=15)
    finally:
        sys.modules.pop(plan.__module__)
