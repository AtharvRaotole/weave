"""Tests for weave.Loom: plain-text code channel, memo, store buffer, provenance. No network."""

from __future__ import annotations

import weave
from weave.loom import Attempt, extract_code, looks_like_code, repair, reflow_line


STOCK = {"SKU-1": 10, "SKU-2": 3}
CUSTOMERS = {"C-1": {"id": "C-1", "name": "Ada"}, "C-2": {"id": "C-2", "name": "Grace"}}
WRITES: list = []


@weave.declare(effect="read", arity=1)
def list_skus(category: str):
    """SKU ids in a category."""
    return list(STOCK)


@weave.declare(effect="read", arity=1)
def get_stock(sku: str):
    """On-hand units for one SKU."""
    if sku not in STOCK:
        raise weave.ToolError(f"unknown sku {sku}")
    return {"sku": sku, "on_hand": STOCK[sku]}


@weave.declare(effect="irreversible", arity=2)
def send_message(user_id: str, text: str):
    """Send a message (write)."""
    WRITES.append((user_id, text))
    return {"ok": True}


@weave.declare(effect="read", arity=1)
def get_customer(cid: str):
    """Customer record."""
    return CUSTOMERS[cid]


get_customer.__weave_returns__ = {
    "type": "object",
    "properties": {"id": {"type": "string"}, "name": {"type": "string"}},
    "required": ["id", "name"],
}


def test_extract_fenced_and_unfenced_code():
    fenced = "Sure.\n```python\nx = 1\nanswer(x)\n```\n"
    assert extract_code(fenced).strip() == "x = 1\nanswer(x)"
    bare = 'total = 0\nfor s in list_skus("a"):\n    total += get_stock(s)["on_hand"]\nanswer(total)\n'
    assert extract_code(bare, names=["list_skus", "get_stock"]).strip().startswith("total = 0")
    assert extract_code("The total is 13.") is None
    assert looks_like_code(bare, ["list_skus", "get_stock"])
    unterminated = "```python\nanswer(1)\n"
    assert extract_code(unterminated).strip() == "answer(1)"


def test_reflow_and_repair_one_line_compounds():
    lines = reflow_line("for x in y: try: a except E: pass")
    assert lines[0] == "for x in y:"
    assert any("try:" in ln for ln in lines)
    # Nested one-liners are a SyntaxError until reflowed.
    src, notes = repair("for x in y: try: total += 1 except Exception: pass\n")
    assert "reflowed" in "; ".join(notes)
    assert "for x in y:" in src and "try:" in src
    src, notes = repair("while True:\n    break\n")
    assert any("while" in n for n in notes)
    assert "for _loop in range(1000):" in src


def test_store_buffer_commits_only_on_clean_answer():
    WRITES.clear()
    loom = weave.Loom([list_skus, get_stock, send_message])
    bad = loom.run('send_message("u", "hi")\nraise ValueError("boom")\n')
    assert bad.status == "runtime_error"
    assert WRITES == []
    assert bad.pending_writes == []
    good = loom.run('send_message("u", "hi")\nanswer("done")\n')
    assert good.status == "answered"
    assert WRITES == [("u", "hi")]


def test_read_memo_avoids_repeat_calls():
    calls = {"n": 0}

    @weave.declare(effect="read", arity=1)
    def ping(x: str):
        """Count calls."""
        calls["n"] += 1
        return {"x": x}

    loom = weave.Loom([ping])
    a1 = loom.run('print(ping("a")["x"])\n')
    assert a1.status == "printed" and calls["n"] == 1
    a2 = loom.run('print(ping("a")["x"])\nanswer(ping("a")["x"])\n')
    assert a2.status == "answered" and calls["n"] == 1  # memoised
    assert a2.answer == "a"


def test_writes_are_idempotent_across_replans():
    WRITES.clear()
    loom = weave.Loom([send_message])
    loom.run('send_message("u", "once")\nanswer(1)\n')
    loom.run('send_message("u", "once")\nanswer(2)\n')
    assert WRITES == [("u", "once")]


def test_frame_points_at_failing_line():
    loom = weave.Loom([get_stock])
    att = loom.run('x = get_stock("nope")\nanswer(x)\n')
    assert att.status == "runtime_error"
    fr = loom.frame(att)
    assert "no changes were made" in fr
    assert "unknown sku" in fr or "nope" in fr


def test_solve_with_scripted_complete():
    WRITES.clear()
    scripts = [
        '```python\nskus = list_skus("all")\ntotal = 0\nfor s in skus:\n    total += get_stock(s)["on_hand"]\nanswer(total)\n```'
    ]
    it = iter(scripts)
    loom = weave.Loom([list_skus, get_stock, send_message])
    result = loom.solve("sum stock", complete=lambda msgs, hot=False: (next(it), {"input": 10, "output": 5}))
    assert result.answer == 13
    assert result.tokens["input"] == 10
    assert result.attempts[-1].status == "answered"


def test_solve_retries_after_static_error():
    scripts = [
        "```python\nanswer(unknown_name)\n```",
        "```python\nanswer(42)\n```",
    ]
    it = iter(scripts)
    loom = weave.Loom([list_skus], do_repair=True)
    result = loom.solve("just 42", complete=lambda msgs, hot=False: (next(it), None))
    assert result.answer == 42
    assert result.attempts[0].status == "static_error"
    assert result.frames and "did not run" in result.frames[0]


def test_provenance_flags_id_when_task_asks_for_name():
    loom = weave.Loom([get_customer], provenance=True)
    loom.task_text = "Find the top customer. Answer with only that customer's name."
    # Seed the memo as if the model already fetched the record.
    loom.memo[("get_customer", '{"cid": "C-1"}')] = ("ok", CUSTOMERS["C-1"])
    facts = loom.slot_facts("C-1")
    assert facts and "name" in facts[0] and "C-1" in facts[0]
    att = loom.run('c = get_customer("C-1")\nanswer(c["id"])\n')
    assert att.status == "provenance"
    assert "name" in att.error


def test_provenance_accepts_matching_field():
    loom = weave.Loom([get_customer], provenance=True)
    loom.task_text = "Answer with only that customer's name."
    att = loom.run('c = get_customer("C-1")\nanswer(c["name"])\n')
    assert att.status == "answered" and att.answer == "Ada"


def test_shape_check_blocks_wrong_arity():
    loom = weave.Loom([get_customer], provenance=True, shape_check=True, typed_budget=2)
    loom.task_text = "Answer exactly as '<value of the last record>,<sum of the values>'."
    att = loom.run("answer(42)\n")
    assert att.status == "provenance"
    assert "exactly 2 comma-separated parts" in att.error
    assert loom.slot_challenges == 1


def test_typed_budget_allows_after_exhaustion():
    loom = weave.Loom([get_customer], provenance=True, typed_budget=2, shape_check=False)
    loom.task_text = "Answer with only that customer's name."
    loom.memo[("get_customer", '{"cid": "C-1"}')] = ("ok", CUSTOMERS["C-1"])
    a1 = loom.run('answer("C-1")\n')
    assert a1.status == "provenance" and loom.slot_challenges == 1
    a2 = loom.run('answer("C-1")\n')
    assert a2.status == "provenance" and loom.slot_challenges == 2
    a3 = loom.run('answer("C-1")\n')
    assert a3.status == "answered" and a3.answer == "C-1"


def test_lineage_hints_quote_last_matching_read():
    loom = weave.Loom(
        [get_customer], provenance=True, typed_budget=2, lineage_hints=True, shape_check=False
    )
    loom.task_text = "Answer with only that customer's name."
    att = loom.run('c = get_customer("C-1")\nanswer(c["id"])\n')
    assert att.status == "provenance"
    assert "In your script:" in att.error
    assert "get_customer" in att.error and "Ada" in att.error


def test_coerce_when_exactly_one_candidate():
    loom = weave.Loom(
        [get_customer],
        provenance=True,
        typed_budget=2,
        coerce=True,
        lineage_hints=False,
        shape_check=False,
    )
    loom.task_text = "Answer with only that customer's name."
    loom.memo[("get_customer", '{"cid": "C-1"}')] = ("ok", CUSTOMERS["C-1"])
    # First challenge spends budget slot 1; coerce only kicks in on later challenges.
    blocked = loom.run('answer("C-1")\n')
    assert blocked.status == "provenance" and loom.slot_challenges == 1
    coerced = loom.run('answer("C-1")\n')
    assert coerced.status == "answered" and coerced.answer == "Ada"
    assert loom.coercions and loom.coercions[-1] == ("C-1", "Ada")


def test_stdlib_hints_for_counter():
    loom = weave.Loom([list_skus], stdlib_hints=True, do_repair=True)
    att = loom.run("x = Counter([1, 1, 2])\nanswer(x)\n")
    assert att.status == "static_error"
    assert "Count with a dict" in att.error


def test_defaults_unchanged_without_loom31c_flags():
    """Provenance still one-shots; shape / coerce / stdlib off by default."""
    loom = weave.Loom([get_customer], provenance=True)
    assert loom.typed_budget == 0 and not loom.shape_check and not loom.coerce and not loom.stdlib_hints
    loom.task_text = "Answer with only that customer's name."
    loom.memo[("get_customer", '{"cid": "C-1"}')] = ("ok", CUSTOMERS["C-1"])
    a1 = loom.run('answer("C-1")\n')
    assert a1.status == "provenance"
    a2 = loom.run('answer("C-1")\n')
    assert a2.status == "provenance"  # still blocked; no budget exhaustion path


def test_as_tool_shares_memo_with_weavetool_path():
    calls = {"n": 0}

    @weave.declare(effect="read", arity=1)
    def ping(x: str):
        """Count."""
        calls["n"] += 1
        return x

    loom = weave.Loom([ping])
    tool = loom.as_tool()
    assert tool.run('print(ping("z"))\n') == "z\n"
    assert calls["n"] == 1
    assert tool.run('print(ping("z"))\n') == "z\n"
    assert calls["n"] == 1


def test_messages_fold_last_script_and_frame():
    loom = weave.Loom([list_skus])
    msgs = loom.messages("task", last_script="```python\nanswer(1)\n```", frame="fix it")
    assert msgs[0]["role"] == "system" and "list_skus" in msgs[0]["content"]
    assert msgs[1] == {"role": "user", "content": "task"}
    assert msgs[2]["role"] == "assistant"
    assert msgs[3]["content"] == "fix it"


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("test_"):
            fn()
            print("ok", name)
