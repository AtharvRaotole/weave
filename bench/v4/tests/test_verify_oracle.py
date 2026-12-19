import contextlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from bench.v4.tasks import manifest
from bench.v4.verify_oracle import MODES, verify


class TestVerifyOracle(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.output = Path(temp.name)
        self.run = self.output / "mock-run"
        self.run.mkdir()
        expected = manifest("held_out")
        self.rows = [
            dict(task=t["id"], mode=mode, repeat=0, latency_ms=0, split="held_out",
                 expected_answer_hash=t["fingerprint"], status="answered",
                 passed=True, answer_ok=True, state_ok=True)
            for t in expected["tasks"] for mode in MODES
        ]
        self.metadata = dict(kind="mock_oracle", provider="mock", model="oracle",
                             suite="held_out", manifest=expected, task_subset=None, modes=list(MODES),
                             repeats=1, latency_ms=[0.0], seed=2026, planned_trials=len(self.rows))

    def save(self):
        (self.run / "run.json").write_text(json.dumps(self.metadata), encoding="utf-8")
        (self.run / "rows.jsonl").write_text(
            "".join(json.dumps(row) + "\n" for row in self.rows), encoding="utf-8")

    def verify_saved(self):
        self.save()
        with contextlib.redirect_stdout(io.StringIO()):
            return "\n".join(verify(self.output))

    def test_complete_both_modes_pass_in_any_order(self):
        self.rows.reverse()
        self.assertEqual(self.verify_saved(), "")

    def test_failed_duplicate_and_missing_rows_are_all_reported(self):
        self.rows[0]["state_ok"] = False
        self.rows[1] = self.rows[0].copy()
        errors = self.verify_saved()
        self.assertIn("fanout_sum-n20-s101/weave failed", errors)
        self.assertIn("duplicate fanout_sum-n20-s101/weave", errors)
        self.assertIn("missing trials: fanout_sum-n20-s101/native", errors)

    def test_fingerprint_and_meta_are_pinned(self):
        self.rows[-1]["expected_answer_hash"] = "stale"
        self.assertIn("task fingerprint", self.verify_saved())
        self.metadata["task_subset"] = ["just one"]
        self.assertIn("task_subset", self.verify_saved())
        with patch("bench.v4.verify_oracle.PINNED_MANIFEST", "stale"):
            self.assertIn("held-out manifest changed", self.verify_saved())

    def test_cli_fails_when_results_are_incomplete(self):
        self.rows.pop()
        self.save()
        result = subprocess.run(
            [sys.executable, "-m", "bench.v4.verify_oracle", str(self.output)],
            capture_output=True, text=True, check=False,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("weave 10/10 passed, native 9/10 passed", result.stdout)
        self.assertIn("missing trials", result.stderr)


if __name__ == "__main__":
    unittest.main()
