"""Exercise the installed CLI and its exported starter away from the source tree."""

import subprocess
import sys
from pathlib import Path

from weave import demo


def test_demo_in_installed_wheel(tmp_path):
    def run(*args):
        return subprocess.run([sys.executable, *args], cwd=tmp_path, capture_output=True, text=True, check=True).stdout

    out = run("-m", "weave", "demo")
    assert "post_slack('#general'," in out
    assert "[not approved] Nothing ran" in out
    assert "Tool calls made: 0" in out
    assert "9 open issues across 3 repos" in out
    assert "Tool calls made: 3 (0 posts)" in out
    source = run("-m", "weave", "demo", "--source")
    assert source.startswith("# /// script")
    starter = tmp_path / "starter.py"
    starter.write_text(source, encoding="utf-8")
    assert run(str(starter)) == out
    assert list(tmp_path.iterdir()) == [starter]


def test_demo_help_and_bad_arguments(tmp_path):
    for args, status in [(["--help"], 0), (["demo", "--live"], 1)]:
        result = subprocess.run([sys.executable, "-m", "weave", *args], cwd=tmp_path, capture_output=True, text=True)
        assert result.returncode == status
        assert "weave demo [--source]" in result.stdout + result.stderr


def test_browser_and_cli_show_the_same_proposal():
    preset = Path(__file__).resolve().parents[2] / "playground" / "presets" / "review.weave"
    assert preset.read_text(encoding="utf-8") == demo.PROPOSAL


def test_readme_quickstart(tmp_path):
    readme = Path(__file__).resolve().parents[2] / "README.md"
    section = readme.read_text(encoding="utf-8").split("## Quickstart", 1)[1]
    snippet = section.split("```python\n", 1)[1].split("```", 1)[0]
    result = subprocess.run([sys.executable, "-c", snippet], cwd=tmp_path, capture_output=True, text=True, check=True)
    assert "send_report('whole-team') irreversible" in result.stdout
    assert "report:whole-team" in result.stdout
    assert "[not approved] Nothing ran" in result.stdout
