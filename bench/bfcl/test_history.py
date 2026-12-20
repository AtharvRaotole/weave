"""Offline regression: a Weave text reply must stay in the BFCL chat history.

No network and no live model. Stubs `bfcl_eval` when it is not installed so the
check can run in the regular Python CI job.
"""

from __future__ import annotations

import sys
import types
import unittest


def _ensure_bfcl_stub() -> None:
    if "bfcl_eval" in sys.modules:
        return
    try:
        import bfcl_eval  # noqa: F401
        return
    except ImportError:
        pass

    bfcl = types.ModuleType("bfcl_eval")
    constants = types.ModuleType("bfcl_eval.constants")
    prompts = types.ModuleType("bfcl_eval.constants.default_prompts")
    prompts.MAXIMUM_STEP_LIMIT = 20
    checker = types.ModuleType("bfcl_eval.eval_checker")
    multi = types.ModuleType("bfcl_eval.eval_checker.multi_turn_eval")
    utils = types.ModuleType("bfcl_eval.eval_checker.multi_turn_eval.multi_turn_utils")

    def execute_multi_turn_func_call(calls, *args, **kwargs):
        if not calls:
            return [], {}
        return ["ok"] * len(calls), {}

    utils.execute_multi_turn_func_call = execute_multi_turn_func_call
    sys.modules.update({
        "bfcl_eval": bfcl,
        "bfcl_eval.constants": constants,
        "bfcl_eval.constants.default_prompts": prompts,
        "bfcl_eval.eval_checker": checker,
        "bfcl_eval.eval_checker.multi_turn_eval": multi,
        "bfcl_eval.eval_checker.multi_turn_eval.multi_turn_utils": utils,
    })


_ensure_bfcl_stub()

from bench.bfcl.weave_arm import inference_multi_turn_weave  # noqa: E402


def _message(content, tool_calls=None):
    msg = types.SimpleNamespace(content=content, tool_calls=tool_calls, role="assistant")
    msg.model_dump = lambda: {
        "role": "assistant",
        "content": content,
        "tool_calls": None if not tool_calls else [
            {"id": c.id, "type": "function",
             "function": {"name": c.function.name, "arguments": c.function.arguments}}
            for c in tool_calls
        ],
    }
    return msg


def _tool_call(source: str):
    return types.SimpleNamespace(
        id="c0",
        type="function",
        function=types.SimpleNamespace(name="run_weave", arguments='{"source": %s}' % __import__("json").dumps(source)),
    )


class HistoryTests(unittest.TestCase):
    def test_text_reply_is_kept_for_the_next_turn(self):
        entry = {
            "id": "multi_turn_base_history",
            "question": [
                [{"role": "user", "content": "first"}],
                [{"role": "user", "content": "second"}],
            ],
            "function": [{
                "name": "ping",
                "description": "Return a constant.",
                "parameters": {"type": "dict", "properties": {}},
            }],
            "initial_config": {},
            "involved_classes": [],
        }
        handler = types.SimpleNamespace(model_name="offline", temperature=0)
        seen = []

        def create(**kw):
            messages = kw["messages"]
            seen.append([
                (m.get("role") if isinstance(m, dict) else getattr(m, "role", None),
                 m.get("content") if isinstance(m, dict) else getattr(m, "content", None))
                for m in messages
            ])
            users = sum(1 for role, _ in seen[-1] if role == "user")
            assistants_with_tools = [
                m for m in messages
                if (m.get("role") if isinstance(m, dict) else getattr(m, "role", None)) == "assistant"
                and (m.get("tool_calls") if isinstance(m, dict) else getattr(m, "tool_calls", None))
            ]
            if users == 1 and not assistants_with_tools:
                msg = _message(None, [_tool_call("ping()\n")])
            elif users == 1:
                msg = _message("turn0 done")
            else:
                # Second turn: the previous assistant text must still be present.
                texts = [content for role, content in seen[-1] if role == "assistant"]
                self.assertIn("turn0 done", texts)
                roles = [role for role, _ in seen[-1]]
                self.assertFalse(
                    any(roles[i] == "user" and roles[i - 1] == "user" for i in range(1, len(roles))),
                    roles,
                )
                msg = _message("turn1 done")
            usage = types.SimpleNamespace(prompt_tokens=1, completion_tokens=1)
            return types.SimpleNamespace(choices=[types.SimpleNamespace(message=msg)], usage=usage)

        turns, meta = inference_multi_turn_weave(handler, entry, "history", create, config="compact")
        self.assertEqual(turns[0][-1], "turn0 done")
        self.assertEqual(turns[1][-1], "turn1 done")
        roles = [
            m.get("role") if isinstance(m, dict) else getattr(m, "role", None)
            for m in meta["messages"]
        ]
        self.assertEqual(roles[-1], "assistant")
        self.assertIn("turn1 done", [
            m.get("content") if isinstance(m, dict) else getattr(m, "content", None)
            for m in meta["messages"]
        ])


if __name__ == "__main__":
    unittest.main()
