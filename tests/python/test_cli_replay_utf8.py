"""A UTF-8 script and its recorded trace must be portable between locales."""

import json
import os
import subprocess
import sys


def test_cli_utf8_run_trace_and_replay_under_non_utf8_locale(tmp_path):
    script = tmp_path / "script.weave"
    trace = tmp_path / "trace.json"
    text = "café 🧵"
    script.write_text(f'print(echo("{text}"))\n', encoding="utf-8")
    env = {
        **os.environ, "LC_ALL": "C", "PYTHONCOERCECLOCALE": "0",
        "PYTHONUTF8": "0", "PYTHONIOENCODING": "utf-8",
    }
    tool = ["--tool", "name=echo,effect=read,arity=1"]

    def run(*arguments):
        result = subprocess.run(
            [sys.executable, "-X", "utf8=0", "-m", "weave", *arguments],
            env=env, capture_output=True, text=True, encoding="utf-8", timeout=15,
        )
        assert result.returncode == 0, result.stderr
        return result.stdout

    assert run("run", str(script), *tool, "--trace-out", str(trace)) == text + "\n"
    assert json.loads(trace.read_text(encoding="utf-8"))["events"]
    assert run("replay", str(script), *tool, "--trace", str(trace)) == text + "\n"
    assert text in run("trace", str(trace))
    assert run("check", str(script), *tool) == "ok\n"
    assert "calls" in json.loads(run("plan", str(script), *tool, "--json"))
