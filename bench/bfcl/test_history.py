"""Offline regressions for the BFCL Weave arm harness.

Covers:
- Keeping assistant text replies in chat history across turns (matching native FC).
- Injecting BFCL's DEFAULT_USER_PROMPT_FOR_ADDITIONAL_FUNCTION_FC on miss_func
  holdout turns after a text-only turn, without mutating the caller's entry.
- Preserving native tools and direct routing in `hybrid` mode on holdout turns.
- Keeping preregistered `recover` wording distinct from `recover_v2`.

No network and no live model. Stubs `bfcl_eval` when it is not installed so the
check can run in the regular Python CI job.
"""

from __future__ import annotations

import json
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
    prompts.DEFAULT_USER_PROMPT_FOR_ADDITIONAL_FUNCTION_FC = (
        "I have updated some more functions you can choose from. What about now?"
    )
    checker = types.ModuleType("bfcl_eval.eval_checker")
    multi = types.ModuleType("bfcl_eval.eval_checker.multi_turn_eval")
    utils = types.ModuleType("bfcl_eval.eval_checker.multi_turn_eval.multi_turn_utils")

    def execute_multi_turn_func_call(calls, *args, **kwargs):
        if not calls:
            return [], {}
        return ["ok"] * len(calls), {}

    enums = types.ModuleType("bfcl_eval.constants.enums")
    enums.ModelStyle = types.SimpleNamespace(OPENAI_COMPLETIONS="openai_completions")
    type_mappings = types.ModuleType("bfcl_eval.constants.type_mappings")
    type_mappings.GORILLA_TO_OPENAPI = {"dict": "object", "string": "string"}
    model_handler = types.ModuleType("bfcl_eval.model_handler")
    mh_utils = types.ModuleType("bfcl_eval.model_handler.utils")

    def convert_to_tool(functions, _mapping, _style):
        return [
            {
                "type": "function",
                "function": {
                    "name": f["name"],
                    "description": f.get("description", ""),
                    "parameters": f.get("parameters", {"type": "object", "properties": {}}),
                },
            }
            for f in functions
        ]

    mh_utils.convert_to_tool = convert_to_tool
    utils.execute_multi_turn_func_call = execute_multi_turn_func_call
    sys.modules.update({
        "bfcl_eval": bfcl,
        "bfcl_eval.constants": constants,
        "bfcl_eval.constants.default_prompts": prompts,
        "bfcl_eval.constants.enums": enums,
        "bfcl_eval.constants.type_mappings": type_mappings,
        "bfcl_eval.model_handler": model_handler,
        "bfcl_eval.model_handler.utils": mh_utils,
        "bfcl_eval.eval_checker": checker,
        "bfcl_eval.eval_checker.multi_turn_eval": multi,
        "bfcl_eval.eval_checker.multi_turn_eval.multi_turn_utils": utils,
    })


_ensure_bfcl_stub()

from bench.bfcl.weave_arm import (  # noqa: E402
    DEFAULT_USER_PROMPT_FOR_ADDITIONAL_FUNCTION_FC,
    RECOVER,
    RECOVER_V2,
    inference_multi_turn_weave,
)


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
        function=types.SimpleNamespace(name="run_weave", arguments=json.dumps({"source": source})),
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

    def test_miss_func_holdout_injects_bfcl_prompt_after_text_reply(self):
        entry = {
            "id": "multi_turn_miss_func_holdout",
            "question": [
                [{"role": "user", "content": "Show my watchlist."}],
                [],
            ],
            "function": [{
                "name": "ping",
                "description": "Return a constant.",
                "parameters": {"type": "dict", "properties": {}},
            }],
            "missed_function": {
                "1": [{
                    "name": "get_watchlist",
                    "description": "Return the current stock watchlist.",
                    "parameters": {"type": "dict", "properties": {}},
                }],
            },
            "initial_config": {},
            "involved_classes": [],
        }
        original_func_count = len(entry["function"])
        handler = types.SimpleNamespace(model_name="offline", temperature=0)
        seen_calls = []

        def create(**kw):
            messages = kw["messages"]
            roles = [m.get("role") if isinstance(m, dict) else getattr(m, "role", None) for m in messages]
            contents = [m.get("content") if isinstance(m, dict) else getattr(m, "content", None) for m in messages]
            tool_desc = kw["tools"][0]["function"]["description"]
            seen_calls.append((roles, contents, tool_desc))
            if len(seen_calls) == 1:
                self.assertEqual(roles, ["user"])
                self.assertNotIn("get_watchlist", tool_desc)
                msg = _message("I do not have a watchlist tool yet.")
            elif len(seen_calls) == 2:
                # Holdout turn must follow the assistant text reply with BFCL's user prompt.
                self.assertEqual(roles, ["user", "assistant", "user"])
                self.assertEqual(contents[1], "I do not have a watchlist tool yet.")
                self.assertEqual(contents[2], DEFAULT_USER_PROMPT_FOR_ADDITIONAL_FUNCTION_FC)
                self.assertIn("get_watchlist", tool_desc)
                msg = _message(None, [_tool_call("get_watchlist()\n")])
            else:
                msg = _message("Here is your watchlist.")
            usage = types.SimpleNamespace(prompt_tokens=1, completion_tokens=1)
            return types.SimpleNamespace(choices=[types.SimpleNamespace(message=msg)], usage=usage)

        turns, _ = inference_multi_turn_weave(handler, entry, "holdout", create, config="compact")
        self.assertEqual(len(entry["function"]), original_func_count)
        self.assertEqual(turns[0], ["I do not have a watchlist tool yet."])
        self.assertEqual(turns[1][0], [{"get_watchlist": "{}"}])
        self.assertEqual(turns[1][1], "Here is your watchlist.")

    def test_recover_and_recover_v2_are_distinct_configs(self):
        entry = {
            "id": "multi_turn_base_recover",
            "question": [[{"role": "user", "content": "hi"}]],
            "function": [{
                "name": "ping",
                "description": "Return a constant.",
                "parameters": {"type": "dict", "properties": {}},
            }],
            "initial_config": {},
            "involved_classes": [],
        }
        handler = types.SimpleNamespace(model_name="offline", temperature=0)

        def capture_desc(config: str) -> str:
            captured = []

            def create(**kw):
                captured.append(kw["tools"][0]["function"]["description"])
                usage = types.SimpleNamespace(prompt_tokens=1, completion_tokens=1)
                return types.SimpleNamespace(
                    choices=[types.SimpleNamespace(message=_message("ok"))],
                    usage=usage,
                )

            inference_multi_turn_weave(handler, entry, f"cfg_{config}", create, config=config)
            return captured[0]

        desc_v1 = capture_desc("compact,recover")
        desc_v2 = capture_desc("compact,recover_v2")
        self.assertIn(RECOVER, desc_v1)
        self.assertIn("Never make up credentials or placeholders.", desc_v1)
        self.assertIn(RECOVER_V2, desc_v2)
        self.assertNotIn("Never make up credentials", desc_v2)
        self.assertIn("ask the user instead of guessing", desc_v2)
        self.assertIn("call the appropriate function", desc_v2)

        with self.assertRaises(ValueError):
            capture_desc("compact,recover,recover_v2")


    def test_hybrid_holdout_preserves_native_tools_and_updates_direct(self):
        entry = {
            "id": "multi_turn_miss_func_hybrid_holdout",
            "question": [
                [{"role": "user", "content": "Show my watchlist."}],
                [],
            ],
            "function": [{
                "name": "ping",
                "description": "Return a constant.",
                "parameters": {"type": "dict", "properties": {}},
            }],
            "missed_function": {
                "1": [{
                    "name": "get_watchlist",
                    "description": "Return the current watchlist.",
                    "parameters": {"type": "dict", "properties": {}},
                }],
            },
            "initial_config": {},
            "involved_classes": [],
        }
        original_func_count = len(entry["function"])
        handler = types.SimpleNamespace(model_name="offline", temperature=0)
        seen_tool_names: list[list[str]] = []
        seen_tool_results: list[str] = []
        step = {"n": 0}

        def create(**kw):
            step["n"] += 1
            seen_tool_names.append([t["function"]["name"] for t in kw["tools"]])
            tool_msgs = [m["content"] for m in kw["messages"] if isinstance(m, dict) and m.get("role") == "tool"]
            seen_tool_results.extend(tool_msgs[len(seen_tool_results):])
            usage = types.SimpleNamespace(prompt_tokens=1, completion_tokens=1)
            if step["n"] == 1:
                msg = _message("Watchlist tool is not available yet.")
            elif step["n"] == 2:
                # Call the newly added holdout function directly via hybrid native routing.
                direct_call = types.SimpleNamespace(
                    id="c1",
                    type="function",
                    function=types.SimpleNamespace(name="get_watchlist", arguments="{}"),
                )
                msg = _message(None, tool_calls=[direct_call])
            else:
                msg = _message("Here is your watchlist.")
            return types.SimpleNamespace(choices=[types.SimpleNamespace(message=msg)], usage=usage)

        turns, meta = inference_multi_turn_weave(
            handler, entry, "hybrid_holdout", create, config="compact,hybrid"
        )

        self.assertEqual(seen_tool_names[0], ["ping", "run_weave"])
        self.assertEqual(seen_tool_names[1], ["ping", "get_watchlist", "run_weave"])
        self.assertEqual(len(seen_tool_results), 1)
        self.assertNotIn("the only tool is", seen_tool_results[0])
        self.assertEqual(meta["weave"]["direct_calls"], 1)
        self.assertEqual(meta["weave"]["script_errors"], 0)
        self.assertEqual(len(entry["function"]), original_func_count)
        self.assertEqual(turns[0], ["Watchlist tool is not available yet."])
        self.assertEqual(turns[1][0], [{"get_watchlist": "{}"}])
        self.assertEqual(turns[1][1], "Here is your watchlist.")


if __name__ == "__main__":
    unittest.main()
