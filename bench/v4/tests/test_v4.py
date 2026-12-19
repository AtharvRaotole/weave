"""Offline tests for the v4 harness: suites, oracle agents, statistics and the live opt-in guard.

Run: python bench/v4/tests/test_v4.py with weave installed (or PYTHONPATH=python after building the extension)
"""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT))  # `weave` itself must be installed or on PYTHONPATH

from bench.v4 import stats  # noqa: E402
from bench.v4.agent import _fanout_results, trial  # noqa: E402
from bench.v4.mock import OracleClient  # noqa: E402
from bench.v4.run import TRIAL_SEED_SCHEME, _trial_seed, main  # noqa: E402
from bench.v4.tasks import SUITES, make, manifest  # noqa: E402


class Suites(unittest.TestCase):
    def test_slow_success_and_one_error_do_not_drop_other_reads(self):
        frozen, = SUITES["fanout_dev"]
        delays = frozen.data["stock_delays_ms"]
        self.assertEqual(sorted(delays.values()), [40] * 11 + [3000])
        # Scale only the synthetic latency. Timing is measured in the benchmark.
        task = replace(frozen, data={**frozen.data, "stock_delays_ms":
                                    {sku: delay / 40 for sku, delay in delays.items()}})
        for mode in ("native", "weave"):
            with self.subTest(mode=mode):
                row = trial(task, mode, OracleClient(task, mode), latency_ms=0, concurrency=12)
                self.assertTrue(row["passed"], row)
                self.assertEqual(row["backend_calls"], 13)
                self.assertEqual(row["failed_backend_calls"], 1)
                self.assertTrue(row["fanout"]["slow_success"])
                self.assertEqual(row["fanout"]["successful"], 11)
                self.assertEqual(row["fanout"]["failed"], 1)
                self.assertEqual(row["fanout"]["lookups"], 12)

    def test_a_correct_guess_and_repeated_reads_fail_coverage(self):
        task, = SUITES["fanout_dev"]

        class Guess(OracleClient):
            def complete(self, messages, tools):
                return {"content": task.answer}, {"input": 0, "output": 0, "cached": 0, "reasoning": 0}, [{}]

        row = trial(task, "native", Guess(task, "native"), latency_ms=0)
        self.assertTrue(row["answer_ok"])
        self.assertFalse(row["passed"])
        self.assertIsNone(row["fanout"]["finished_before_slow"])
        calls = [{"name": "get_stock", "args": {"sku": sku}, "ok": not item["discontinued"],
                  "finished": task.data["stock_delays_ms"][sku]}
                 for sku, item in task.data["skus"].items()]
        complete = _fanout_results(task, calls)
        self.assertTrue(complete["coverage_ok"])
        self.assertEqual(complete["finished_before_slow"], 11)
        calls[-1] = calls[-2]
        self.assertFalse(_fanout_results(task, calls)["coverage_ok"])

    def test_notification_identity_is_recipient_and_text(self):
        task = make("dedupe_writes", 8, 701, "write_dev")
        pairs = task.data["requests"]
        self.assertEqual(len(pairs), 8)
        self.assertLess(len(set(pairs)), len(pairs))
        self.assertLess(len({c for c, _ in pairs}), len(set(pairs)))
        self.assertLess(len({text for _, text in pairs}), len(set(pairs)))
        self.assertCountEqual(task.writes, [("send_message", *pair) for pair in set(pairs)])
        self.assertEqual(task.answer, str(len(set(pairs))))
        for name, tasks in SUITES.items():
            self.assertEqual(any(t.family == "dedupe_writes" for t in tasks), name == "write_dev")

    def test_duplicate_send_fails_even_with_the_right_answer(self):
        task = SUITES["write_dev"][0]

        class RepeatedSend(OracleClient):
            def complete(self, messages, tools):
                msg, usage, attempts = super().complete(messages, tools)
                if self.n == 1:
                    calls = msg["tool_calls"]
                    if self.mode == "native":
                        calls.append({**calls[0], "id": "repeat"})
                    else:
                        fn = calls[0]["function"]
                        args = json.loads(fn["arguments"])
                        recipient, text = task.data["requests"][0]
                        args["source"] = f"send_message({recipient!r}, {text!r})\n" + args["source"]
                        fn["arguments"] = json.dumps(args)
                return msg, usage, attempts

        for mode in ("native", "weave"):
            with self.subTest(mode=mode):
                good = trial(task, mode, OracleClient(task, mode), latency_ms=0)
                self.assertTrue(good["passed"], good)
                bad = trial(task, mode, RepeatedSend(task, mode), latency_ms=0)
                self.assertTrue(bad["answer_ok"], bad)
                self.assertFalse(bad["state_ok"])
                self.assertFalse(bad["passed"])
                self.assertEqual(bad["duplicate_writes"], 1)
                self.assertEqual(bad["backend_calls"], good["backend_calls"] + 1)

    def test_splits_are_disjoint_and_stable(self):
        dev = {t.fingerprint() for t in SUITES["dev"]}
        held = {t.fingerprint() for t in SUITES["held_out"]}
        self.assertFalse(dev & held)
        self.assertEqual(manifest("held_out")["hash"], manifest("held_out")["hash"])
        families_dev = {t.family for t in SUITES["dev"]}
        self.assertIn("notify_gold", {t.family for t in SUITES["held_out"]} - families_dev)

    def test_suites_do_not_depend_on_the_hash_seed(self):
        code = "from bench.v4.tasks import manifest; print(*(manifest(s)['hash'] for s in ('dev', 'held_out', 'scaling', 'confirm2', 'real')))"
        outs = {subprocess.run([sys.executable, "-c", code], cwd=ROOT, capture_output=True, text=True, check=True,
                               env={**os.environ, "PYTHONHASHSEED": seed}).stdout for seed in ("1", "2", "3")}
        self.assertEqual(len(outs), 1, outs)

    def test_oracles_pass_every_task_in_both_modes(self):
        for suite in SUITES.values():
            for task in suite:
                if task.family == "pypi_major" and os.environ.get("WEAVE_BENCH_NET") != "1":
                    continue  # calls pypi.org; run with WEAVE_BENCH_NET=1
                for mode in ("weave", "native"):
                    row = trial(task, mode, OracleClient(task, mode), latency_ms=0)
                    self.assertTrue(row["passed"], (task.id, mode, row["status"], row["error_detail"]))

    def test_wrong_writes_fail_grading(self):
        task = next(t for t in SUITES["dev"] if t.family == "triage")

        class Lazy(OracleClient):
            def complete(self, messages, tools):  # answers without doing the writes
                return {"role": "assistant", "content": task.expected_answer}, {"input": 1, "output": 1}, []

        row = trial(task, "native", Lazy(task, "native"), latency_ms=0)
        self.assertFalse(row["passed"])
        self.assertFalse(row["state_ok"])

    def test_local_stock_server_can_queue_a_full_read_batch(self):
        from bench.v4.real import RealWorld, warehouse_shortfall

        world = RealWorld(warehouse_shortfall(16, 102, "local"), concurrency=16)
        self.addCleanup(world.close)
        self.assertGreaterEqual(world._server.request_queue_size, 16)

    def test_real_backends_grade_the_real_end_state(self):
        for family in ("sqlite_triage", "git_review", "warehouse_shortfall"):
            task = next(t for t in SUITES["real_dev"] if t.family == family)

            class Lazy(OracleClient):
                def complete(self, messages, tools):  # the right answer with no writes
                    return {"content": task.answer}, {"input": 1, "output": 1, "cached": 0, "reasoning": 0}, [{}]

            row = trial(task, "native", Lazy(task, "native"), latency_ms=0)
            self.assertTrue(row["answer_ok"], family)
            self.assertFalse(row["state_ok"], family)
            self.assertFalse(row["passed"], family)
            row = trial(task, "weave", OracleClient(task, "weave"), latency_ms=0)
            self.assertTrue(row["passed"], (family, row["error_detail"]))
            self.assertTrue(row["footprints"])


class Stats(unittest.TestCase):
    def test_wilson(self):
        lo, hi = stats.wilson(10, 10)
        self.assertAlmostEqual(hi, 1.0)
        self.assertTrue(0.69 < lo < 0.73)
        self.assertIsNone(stats.wilson(0, 0))

    def test_paired_and_mcnemar(self):
        rows = []
        for t in range(4):
            for rep in range(2):
                rows.append({"task": f"t{t}", "repeat": rep, "mode": "weave", "x": 1.0, "passed": True})
                rows.append({"task": f"t{t}", "repeat": rep, "mode": "native", "x": 2.0, "passed": t != 0})
        p = stats.paired(rows, lambda r: r["x"])
        self.assertEqual(p["mean_diff"], -1.0)
        self.assertAlmostEqual(p["ratio_gm"], 0.5)
        self.assertEqual(p["weave_better_tasks"], 4)
        m = stats.mcnemar_exact(rows)
        self.assertEqual((m["weave_only"], m["native_only"]), (2, 0))
        self.assertAlmostEqual(m["p"], 0.5)


class Runner(unittest.TestCase):
    def test_pypi_requires_separate_opt_in_before_setup_and_dispatch(self):
        from unittest import mock
        from bench.v4.real import RealWorld, ToolFailure, fetch_pypi

        external = next(t for t in SUITES["real"] if t.family == "pypi_major")
        with mock.patch.dict(os.environ, WEAVE_BENCH_NET="0", WEAVE_BENCH_LIVE="1"), \
                mock.patch("urllib.request.urlopen") as network, tempfile.TemporaryDirectory() as tmp:
            with self.assertRaisesRegex(ToolFailure, "WEAVE_BENCH_NET"):
                fetch_pypi("example")
            with self.assertRaisesRegex(ToolFailure, "WEAVE_BENCH_NET"):
                RealWorld(external)
            for extra in ([], ["--local-only", "--tasks", external.id]):
                with self.assertRaises(SystemExit) as cm:
                    main(["--mock", "--suite", "real", "--out", tmp, *extra])
                self.assertEqual(cm.exception.code, 2)
            self.assertEqual(list(Path(tmp).iterdir()), [])
            network.assert_not_called()

    def test_local_only_records_the_exact_subset(self):
        from unittest import mock

        external = next(t for t in SUITES["real"] if t.family == "pypi_major")
        local = SUITES["dev"][0]
        with mock.patch.dict(os.environ, WEAVE_BENCH_NET="0"), \
                mock.patch.dict(SUITES, dev=(local, external)), \
                mock.patch("urllib.request.urlopen") as network, tempfile.TemporaryDirectory() as tmp:
            main(["--mock", "--local-only", "--suite", "dev", "--out", tmp,
                  "--repeats", "1", "--latency-ms", "0"])
            (path,) = Path(tmp).glob("*/summary.json")
            summary = json.loads(path.read_text())
            self.assertEqual(summary["task_subset"], [local.id])
            self.assertEqual(summary["excluded_tasks"], [external.id])
            self.assertEqual(summary["completed_trials"], 2)
            self.assertFalse(summary["pypi_enabled"])
            network.assert_not_called()

    def test_pypi_opt_in_uses_mock_transport_and_does_not_enable_models(self):
        import io
        from unittest import mock
        from bench.v4.real import fetch_pypi

        response = io.BytesIO(b'{"info":{"name":"example","version":"1.0"}}')
        with mock.patch.dict(os.environ, WEAVE_BENCH_NET="1", WEAVE_BENCH_LIVE="0"), \
                mock.patch("urllib.request.urlopen", return_value=response) as network:
            self.assertEqual(fetch_pypi("example")["version"], "1.0")
            network.assert_called_once()
            with self.assertRaisesRegex(SystemExit, "refusing"):
                main(["--allow-live", "--model", "example"])
            with self.assertRaises(SystemExit):
                main(["--mock", "--local-only"])

    def test_live_needs_both_opt_ins(self):
        os.environ.pop("WEAVE_BENCH_LIVE", None)
        with self.assertRaises(SystemExit) as cm:
            main(["--allow-live", "--model", "x", "--suite", "dev"])
        self.assertIn("refusing", str(cm.exception))

    def test_trial_seed_is_stable_across_processes(self):
        code = (
            "from bench.v4.run import _trial_seed; "
            "print(_trial_seed(2026, 'example', 0, 200.0))"
        )
        expected = _trial_seed(2026, "example", 0, 200.0)
        for hash_seed in ("1", "2", "3"):
            result = subprocess.run([sys.executable, "-c", code], cwd=ROOT, check=True,
                                    capture_output=True, text=True,
                                    env={**os.environ, "PYTHONHASHSEED": hash_seed})
            self.assertEqual(int(result.stdout), expected)
        for other in ((2027, "example", 0, 200.0), (2026, "other", 0, 200.0),
                      (2026, "example", 1, 200.0), (2026, "example", 0, 0.0)):
            self.assertNotEqual(_trial_seed(*other), expected)

    def test_mock_run_writes_results(self):
        with tempfile.TemporaryDirectory() as tmp:
            main(["--mock", "--suite", "dev", "--repeats", "1", "--latency-ms", "0,50", "--out", tmp])
            (out,) = Path(tmp).iterdir()
            summary = json.loads((out / "summary.json").read_text())
            rows = [json.loads(line) for line in (out / "rows.jsonl").read_text().splitlines()]
            self.assertEqual(len(rows), len(SUITES["dev"]) * 2 * 2)
            self.assertTrue(all(r["passed"] for r in rows))
            self.assertEqual(summary["trial_seed_scheme"], TRIAL_SEED_SCHEME)
            for row in rows:
                self.assertEqual(row["trial_seed"], _trial_seed(
                    summary["seed"], row["task"], row["repeat"], row["latency_ms"]))

    def test_footprints_close_the_write_loop_gap(self):
        # The oracle's triage script reads every ticket and closes some in one
        # loop. With declared footprints the reads of other tickets no longer
        # wait for each close, so execution time drops to about native's.
        task = next(t for t in SUITES["held_out"] if t.family == "triage")
        exec_s = {}
        for mode, fp in (("weave", True), ("weave_nofp", False), ("native", True)):
            real = "native" if mode == "native" else "weave"
            row = trial(task, real, OracleClient(task, real), latency_ms=100, footprints=fp)
            self.assertTrue(row["passed"], row)
            exec_s[mode] = row["exec_s"]
        self.assertLess(exec_s["weave"], 0.7 * exec_s["weave_nofp"], exec_s)
        self.assertLess(exec_s["weave"], 1.3 * exec_s["native"], exec_s)


class Accounting(unittest.TestCase):
    """Provider-billed usage of a failed request is kept, not recorded as 0 (round 4)."""

    def _incomplete_body(self):
        return json.dumps({"model": "m", "status": "incomplete", "incomplete_details": {"reason": "max_output_tokens"},
                           "usage": {"input_tokens": 1500, "output_tokens": 4096,
                                     "input_tokens_details": {"cached_tokens": 0},
                                     "output_tokens_details": {"reasoning_tokens": 0}},
                           "output": [{"type": "function_call", "call_id": "c", "name": "run_weave",
                                       "arguments": "x" * 5000}]}).encode()

    def test_incomplete_response_raises_with_billed_usage(self):
        from unittest import mock
        from bench.v4 import providers

        class Resp:
            status = 200
            def __init__(self, body): self.body = body
            def read(self): return self.body
            def __enter__(self): return self
            def __exit__(self, *a): return False

        client = providers.ChatClient.__new__(providers.ChatClient)
        client.__dict__.update(provider="openai", model="m", max_tokens=4096, reasoning_effort=None, temperature=0,
                               retries=0, request_cap=10, sent=0, min_interval_s=0.0, timeout_s=5,
                               base="http://x", _key="k")
        with mock.patch("urllib.request.urlopen", return_value=Resp(self._incomplete_body())):
            with self.assertRaises(providers.ProviderError) as cm:
                client.complete([{"role": "user", "content": "hi"}], [])
        self.assertEqual(cm.exception.kind, "incomplete")
        self.assertEqual(cm.exception.finish_reason, "token_limit")
        self.assertEqual(cm.exception.usage["output"], 4096)
        self.assertEqual(cm.exception.usage["input"], 1500)
        self.assertIn("omitted", cm.exception.partial)
        self.assertLess(len(cm.exception.partial), 1700)

    def test_trial_row_counts_billed_tokens_of_a_failed_turn(self):
        from bench.v4.providers import ProviderError

        class Client:
            provider, model = "fake", "fake"
            def complete(self, messages, tools):
                raise ProviderError("incomplete", "max_output_tokens",
                                    usage={"input": 1000, "output": 4096, "cached": 0, "reasoning": 0}, partial="abc")

        task = next(t for t in SUITES["dev"])
        row = trial(task, "weave", Client(), latency_ms=0)
        self.assertEqual(row["status"], "provider_error:incomplete")
        self.assertFalse(row["passed"])
        self.assertEqual(row["total_tokens"], 5096)
        self.assertEqual(row["billed_on_error"]["output"], 4096)
        self.assertEqual(row["partial_output"], "abc")


class FinishTelemetry(unittest.TestCase):
    def test_only_known_provider_reasons_are_retained(self):
        from bench.v4.providers import normalize_finish_reason, response_finish_reason

        self.assertEqual(normalize_finish_reason("length"), "token_limit")
        self.assertEqual(normalize_finish_reason("tool_calls"), "tool_calls")
        for unknown in (None, {}, "arbitrary vendor content"):
            self.assertEqual(normalize_finish_reason(unknown), "unknown")
        self.assertEqual(response_finish_reason(
            {"status": "incomplete", "incomplete_details": {"reason": "max_output_tokens"}}),
            "token_limit")
        self.assertEqual(response_finish_reason(
            {"status": "incomplete", "incomplete_details": {"reason": "unrecognized"}}),
            "incomplete")

    def test_chat_transport_records_allowlisted_finish_reason(self):
        from unittest import mock
        from bench.v4.providers import ChatClient

        client = ChatClient.__new__(ChatClient)
        client.__dict__.update(provider="gemini", model="m", max_tokens=1024,
                               reasoning_effort=None, temperature=None, retries=0,
                               request_cap=2, sent=0, min_interval_s=0, timeout_s=1,
                               base="http://unused.invalid", _key="fake")
        with mock.patch("urllib.request.urlopen") as request:
            response = request.return_value.__enter__.return_value
            response.status = 200
            for raw, expected in (("length", "token_limit"), ("private value", "unknown")):
                response.read.return_value = json.dumps({
                    "choices": [{"message": {"content": ""}, "finish_reason": raw}],
                }).encode()
                _, _, attempts = client.complete([], [])
                self.assertEqual(attempts[-1]["finish_reason"], expected)

    def test_ollama_terminal_reason_and_empty_answer_are_independent_of_score(self):
        class Client:
            provider, model = "local", "offline"

            def __init__(self, reason):
                self.reason = reason

            def complete(self, messages, tools):
                return {"content": "", "reasoning": "not retained"}, {
                    "input": 100, "output": 1024, "cached": 0, "reasoning": 1024,
                }, [{"status": 503}, {"done_reason": self.reason}]

        task = next(iter(SUITES["dev"]))
        for raw, normalized in (("length", "token_limit"), ("stop", "stop"), ("private string", "unknown")):
            row = trial(task, "native", Client(raw), latency_ms=0)
            self.assertEqual(row["finish_reason"], normalized)
            self.assertTrue(row["final_output_empty"])
            self.assertEqual(row["backend_calls"], 0)
            self.assertEqual(row["status"], "answered")
            self.assertFalse(row["passed"])
            self.assertNotIn("not retained", json.dumps(row))

    def test_transport_has_no_final_output(self):
        from bench.v4.providers import ProviderError

        class Client:
            provider, model = "fake", "fake"

            def complete(self, messages, tools):
                raise ProviderError("transport")

        row = trial(next(iter(SUITES["dev"])), "native", Client(), latency_ms=0)
        self.assertEqual(row["finish_reason"], "transport")
        self.assertIsNone(row["final_output_empty"])
        self.assertFalse(row["passed"])


class RequestOptions(unittest.TestCase):
    def test_weave_arm_sends_one_script_per_turn_and_native_keeps_parallel_calls(self):
        seen = {}

        class Client:
            provider, model = "fake", "fake"
            parallel_tool_calls = True
            def __init__(self, mode): self.mode = mode
            def complete(self, messages, tools):
                seen[self.mode] = self.parallel_tool_calls
                return {"content": "0"}, {"input": 1, "output": 1, "cached": 0, "reasoning": 0}, [{}]

        task = next(t for t in SUITES["dev"])
        for mode in ("weave", "native"):
            trial(task, mode, Client(mode), latency_ms=0)
        self.assertEqual(seen, {"weave": False, "native": True})
        seen.clear()
        for mode, ptc in (("weave", True), ("native", False)):  # the round-5 ablation arms
            trial(task, mode, Client(mode), latency_ms=0, parallel_tool_calls=ptc)
        self.assertEqual(seen, {"weave": True, "native": False})


if __name__ == "__main__":
    unittest.main()
