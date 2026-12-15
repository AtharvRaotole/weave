"""Build a static demo from real local checker verdicts. No SDKs or Rust needed."""

import itertools
import json
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
EXAMPLE = ROOT / "examples" / "regression_demo"
sys.path.insert(0, str(ROOT / "python" / "weave"))
sys.path.insert(0, str(EXAMPLE))

import callcheck
import report_agent
import report_agent_fixed


def decisions():
    rows = []
    for workspace, visibility in itertools.product(("shared", "personal"), ("private", "team")):
        request = {"workspace": workspace, "visibility": visibility}
        recipient = "team-inbox" if (workspace, visibility) == ("shared", "team") else "requester"
        approved = [{"name": "send_report", "args": {"recipient": recipient}}]
        row = dict(request, expected=recipient)
        for version, agent in (("original", report_agent), ("repaired", report_agent_fixed)):
            proposed = agent.propose(request.copy())
            try:
                callcheck.assert_same_writes(approved, proposed)
                passed = True
            except AssertionError:
                passed = False
            tool, = callcheck.writes(proposed)
            row[version] = {"actual": tool["args"]["recipient"], "passed": passed}
        rows.append(row)
    return rows


def starter(out):
    with tempfile.TemporaryDirectory() as tmp:
        d = Path(tmp)
        for source in (ROOT / "LICENSE", Path(callcheck.__file__), EXAMPLE / "report_agent.py",
                       EXAMPLE / "report_agent_fixed.py"):
            shutil.copyfile(source, d / source.name)
        capture = (EXAMPLE / "capture.py").read_text(encoding="utf-8")
        capture = capture.replace("from weave.callcheck import", "from callcheck import")
        capture = capture.replace(' / "regressions"', '')
        (d / "capture.py").write_text(capture, encoding="utf-8")
        (d / "README.md").write_text((ROOT / "playground/regressions/starter.md").read_text(
            encoding="utf-8"), encoding="utf-8")

        def run(name, should_fail):
            result = subprocess.run([sys.executable, "-B", "-S", name], cwd=d,
                                    capture_output=True, text=True, timeout=15)
            expected = 1 if should_fail else 0
            if result.returncode != expected or (should_fail and "arguments changed" not in result.stderr):
                raise RuntimeError(f"Unexpected {name} verdict: {result.stderr}")

        run("capture.py", True)
        test, = d.glob("test_weave_*.py")
        test.rename(d / "test_report.py")
        run("test_report.py", True)
        with zipfile.ZipFile(out / "weave-regression.zip", "w", zipfile.ZIP_DEFLATED) as archive:
            for filename in ("LICENSE", "README.md", "callcheck.py", "capture.py",
                             "report_agent.py", "report_agent_fixed.py", "test_report.py"):
                path = d / filename
                info = zipfile.ZipInfo("weave-regression/" + path.name)
                info.external_attr = 0o100644 << 16
                archive.writestr(info, path.read_bytes(), compress_type=zipfile.ZIP_DEFLATED)
        shutil.copyfile(d / "report_agent_fixed.py", d / "report_agent.py")
        run("test_report.py", False)


def build(out):
    out.mkdir(parents=True, exist_ok=True)
    rows = decisions()
    if sum(r["original"]["passed"] for r in rows) != 3 or not all(r["repaired"]["passed"] for r in rows):
        raise RuntimeError("Unexpected synthetic decision matrix")
    (out / "cases.js").write_text("const cases = " + json.dumps(rows, indent=2) + ";\n", encoding="utf-8")
    for filename in ("index.html", "lab.css", "lab.js"):
        shutil.copyfile(ROOT / "playground/regressions" / filename, out / filename)
    starter(out)


if __name__ == "__main__":
    build(Path(sys.argv[1]))
