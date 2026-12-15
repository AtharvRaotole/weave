"""The trial chart counts real records without requiring Matplotlib for these checks."""
import json
import unittest
from unittest.mock import patch

from bench.v4 import charts


class TrialScatter(unittest.TestCase):
    def test_each_recorded_trial_is_plotted_once(self):
        runs = json.loads((charts.RESULTS / "runs.json").read_text())
        panels, skipped = charts.trial_scatter_data(runs)
        self.assertEqual(skipped, [])
        self.assertEqual(len(panels), len(runs["held_out"]))
        for panel in panels:
            path = charts.ROOT / "bench/results" / panel["source"] / "rows.jsonl"
            rows = [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
            self.assertEqual(panel["rows"], rows)
            for row in rows:
                self.assertEqual(row["total_tokens"], row["tokens"]["input"] + row["tokens"]["output"])

    def test_missing_or_unknown_usage_skips_the_run_with_a_reason(self):
        for update in ({"total_tokens": None}, {"backend_calls": None}, {"unknown_usage_turns": 1}):
            record = {"mode": "native", "total_tokens": 42, "backend_calls": 3, **update}
            with patch.object(charts, "load", return_value=({"kind": "live"}, [record])):
                panels, skipped = charts.trial_scatter_data({"held_out": {"model": "incomplete"}})
            self.assertFalse(panels)
            self.assertEqual(skipped[0][0], "v4/incomplete")
            self.assertTrue(skipped[0][1])

    def test_pairing_respects_latency_repeat_and_outcome(self):
        def sample(mode, repeat, latency, passed, calls):
            return dict(mode=mode, repeat=repeat, latency_ms=latency, task="example",
                        passed=passed, backend_calls=calls, total_tokens=1 if mode == "weave" else 2)

        rows = [sample("weave", 0, 0, True, 2), sample("native", 0, 0, True, 2),
                sample("weave", 0, 200, True, 2), sample("native", 0, 200, False, 2),
                sample("weave", 1, 0, True, 2), sample("native", 1, 0, True, 3)]
        with patch.object(charts, "load", return_value=({"kind": "live"}, rows)):
            panels, _ = charts.trial_scatter_data({"held_out": {"m": "run"}})
            self.assertEqual(panels[0]["matched"], 1)
            self.assertEqual(panels[0]["lower"], 1)
            self.assertEqual(len(panels[0]["rows"]), 6)
            rows.append(rows[0])
            with self.assertRaisesRegex(ValueError, "duplicate"):
                charts.trial_scatter_data({"held_out": {"m": "run"}})
