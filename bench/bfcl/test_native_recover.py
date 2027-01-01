"""Offline checks for the native fairness-ablation flags in bench.bfcl.run.

- `--native-recover-v3` puts the Weave arm's RECOVER_V3 text once, as the first
  system message, and leaves the rest of the first turn unchanged.
- `--capture-requests` stores each request's messages and tools on the meter.

No network and no live model. Run: PYTHONPATH=. python bench/bfcl/test_native_recover.py
"""

from __future__ import annotations

import sys
import types
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_history  # noqa: E402  (installs the bfcl_eval stub when bfcl_eval is missing)

from bench.bfcl import run as R  # noqa: E402
from bench.bfcl.weave_arm import RECOVER_V3  # noqa: E402


class NativeRecoverTests(unittest.TestCase):
    def test_prompt_is_the_first_system_message_once(self):
        handler = types.SimpleNamespace()

        def add_first(inference_data, first_turn_message):
            inference_data["message"].extend(first_turn_message)
            return inference_data

        handler.add_first_turn_message_FC = add_first
        R.prepend_native_recover_v3(handler)
        data = handler.add_first_turn_message_FC({"message": []}, [{"role": "user", "content": "hi"}])
        self.assertEqual(data["message"][0], {"role": "system", "content": RECOVER_V3})
        self.assertEqual(data["message"][1:], [{"role": "user", "content": "hi"}])
        self.assertEqual(sum(m.get("content") == RECOVER_V3 for m in data["message"]), 1)

    def test_capture_records_messages_and_tools(self):
        seen = []
        client = types.SimpleNamespace(chat=types.SimpleNamespace(
            completions=types.SimpleNamespace(create=lambda **kw: seen.append(kw) or types.SimpleNamespace(
                usage=types.SimpleNamespace(prompt_tokens=1, completion_tokens=1), model="m"))))
        handler = types.SimpleNamespace(client=client)
        meter = {"capture": [], "calls": 0, "input": 0, "output": 0, "cached": 0, "reasoning": 0, "llm_s": 0.0}
        R.metered(handler, meter, None)
        msgs = [{"role": "system", "content": RECOVER_V3}]
        handler.client.chat.completions.create(model="m", messages=msgs, tools=[{"type": "function"}])
        self.assertEqual(len(seen), 1)
        self.assertEqual(meter["capture"], [{"messages": msgs, "tools": [{"type": "function"}]}])

    def test_flags_are_registered(self):
        import subprocess
        out = subprocess.run([sys.executable, "-m", "bench.bfcl.run", "--help"], capture_output=True, text=True,
                             cwd=Path(__file__).resolve().parents[2])
        self.assertEqual(out.returncode, 0, out.stderr)
        self.assertIn("--native-recover-v3", out.stdout)
        self.assertIn("--capture-requests", out.stdout)


if __name__ == "__main__":
    unittest.main()
