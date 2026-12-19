"""Install a local release wheel in isolation and exercise shipped entry points."""
import argparse
from pathlib import Path
import json
import os
import subprocess
import sys
import tempfile
import venv


def check_installed():
    import weave
    from weave.bridge import as_function
    from weave.callcheck import assert_same_writes
    from weave.completion import RequiredWrite, WriteEvidence, assess_completion, operation_key
    from weave.governance import args_hash, plan_hash

    assert sys.prefix != sys.base_prefix
    assert Path(weave.__file__).resolve().is_relative_to(Path(sys.prefix).resolve())
    assert weave.Engine().run("print(1 + 1)\n").stdout == "2\n"
    seen = []

    @weave.declare(effect="irreversible")
    def record(value: str) -> str:
        seen.append(value)
        return "ok"

    secret, run_id = os.urandom(32), "offline-smoke"
    tool = weave.WeaveTool([record], approve=lambda plan: True, receipt_secret=secret)
    source = 'record("alpha")\n'
    preview = json.loads(as_function(tool, preview=True)(source))
    assert preview["executed"] is False and not seen
    plan = tool.plan(source)
    as_function(tool)(source)
    assert seen == ["alpha"] and tool.last_receipt and tool.last_receipt.signature
    required = RequiredWrite(0, "record", args_hash({"args": ["alpha"], "kwargs": {}}))
    evidence = WriteEvidence(operation_key(plan_hash(plan), run_id, required),
                             "confirmed", "synthetic-backend")
    for records, status in (([], "unknown"), ([evidence], "complete")):
        assert assess_completion(
            plan, tool.last_receipt, secret=secret, run_id=run_id,
            required=[required], evidence=records,
        ).status == status
    baseline = [{"name": "record", "args": {"value": "alpha"}}]
    candidate = {"type": "tool_use", "name": "record", "input": {"value": "alpha"}}
    assert_same_writes(baseline, [candidate])
    try:
        assert_same_writes(baseline, [{**candidate, "input": {"value": "beta"}}])
    except AssertionError:
        pass
    else:
        raise AssertionError("Callcheck accepted a changed write")

    value = "café 🧵"
    Path("script.weave").write_text(f'print(echo("{value}"))\n', encoding="utf-8")
    options = ["--tool", "name=echo,effect=read,arity=1"]
    base = [sys.executable, "-I", "-X", "utf8", "-m", "weave"]
    for mode, trace_flag in (("run", "--trace-out"), ("replay", "--trace")):
        done = subprocess.run(base + [mode, "script.weave", *options, trace_flag, "trace.json"],
                              check=True, capture_output=True, text=True,
                              encoding="utf-8", timeout=20)
        assert done.stdout == value + "\n"
    print("Installed wheel checks passed: native engine, bridge, Callcheck, signed completion and Unicode replay.")


def main(dist, *, check_isolation=True):
    script = Path(__file__).resolve()
    isolation = script.parents[1] / "python" / "test_isolation.py"
    with tempfile.TemporaryDirectory(prefix="weave-wheel-") as temp:
        sandbox = Path(temp)
        env = sandbox / "venv"
        # Match python -m venv. A copied executable can lose the relative
        # library paths of a standalone Python distribution on macOS.
        venv.EnvBuilder(with_pip=True, symlinks=os.name == "posix").create(env)
        python = env / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
        command = [str(python), "-I"]
        subprocess.run(command + [
            "-m", "pip", "install", "--isolated", "--disable-pip-version-check",
            "--no-index", "--no-deps",
            "--only-binary", ":all:", "--find-links", str(dist.resolve()), "weave-lang",
        ], cwd=sandbox, check=True, timeout=120)
        subprocess.run(command + [str(script), "--installed"], cwd=sandbox, check=True, timeout=90)
        if check_isolation:
            subprocess.run(command + [str(isolation)], cwd=sandbox, check=True, timeout=180)


if __name__ == "__main__":
    if sys.argv[1:] == ["--installed"]:
        check_installed()
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("dist", type=Path)
        parser.add_argument("--skip-isolation", action="store_true")
        args = parser.parse_args()
        main(args.dist, check_isolation=not args.skip_isolation)
