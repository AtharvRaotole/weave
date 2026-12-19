"""Portable proposal checks, without provider credentials or network calls."""

import json
from collections import UserDict
from types import SimpleNamespace as Obj

import pytest

from weave.callcheck import assert_same_writes, main, writes
from weave.diff import compare


def formats(recipient):
    args = {"to": recipient}
    encoded = json.dumps(args)
    return [
        {"type": "tool_call", "name": "send", "args": args, "id": "lc"},
        {"type": "function", "function": {"name": "send", "arguments": encoded}},
        {"type": "function_call", "status": "completed", "name": "send", "arguments": encoded},
        {"type": "tool_use", "name": "send", "input": args, "id": "anthropic"},
        {"type": "tool-call", "toolName": "send", "input": args, "toolCallId": "ai"},
        {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
         "params": {"name": "send", "arguments": args}},
    ]


def test_all_supported_records_agree_across_frameworks_and_with_grid_diff():
    first = formats("owner")[0]
    for equivalent, changed in zip(formats("owner"), formats("team")):
        assert_same_writes([first], [equivalent])
        with pytest.raises(AssertionError, match="arguments changed"):
            assert_same_writes([first], [changed])
        for item, expected in ((equivalent, 0), (changed, 1)):
            spec = {
                "axes": {}, "effects": {"send": "irreversible"},
                "rows": [{"facts": {}, "before": [first], "after": [item]}],
            }
            assert compare(spec)["changed"] == expected


def test_sdk_fields_are_read_without_serializing_the_rest_of_a_response():
    chat = Obj(type="function", function=Obj(name="send", arguments='{"to":"owner"}'))
    responses = Obj(type="function_call", name="send", arguments='{"to":"owner"}')
    claude = Obj(type="tool_use", name="send", input={"to": "owner"})
    for obj in (chat, responses, claude):
        assert_same_writes([obj], [formats("owner")[0]])
    with pytest.raises(ValueError):
        writes([Obj(type="message", content=[claude])])


def test_direct_tool_use_accepts_mappings_and_sdk_objects():
    call = formats("owner")[3]
    for caller in (None, {"type": "direct"}, Obj(type="direct")):
        assert_same_writes([UserDict(call, caller=caller)], [Obj(**call, caller=caller)])


@pytest.mark.parametrize("caller", [
    {}, "direct", {"type": "code_execution_20260120"}, Obj(type="code_execution_20250825"),
])
def test_unresolved_tool_use_cannot_match_direct_calls_even_for_reads(caller):
    call = formats("private")[3]
    for item in (dict(call, caller=caller), Obj(**call, caller=caller)):
        for reads in ([], ["send"]):
            with pytest.raises(ValueError, match="cannot compare call 1") as exc:
                assert_same_writes([call], [item], reads=reads)
            assert "private" not in str(exc.value)


def test_grid_comparison_rejects_programmatic_callers():
    call = formats("owner")[3]
    indirect = dict(call, caller={"type": "code_execution_20260120"})
    with pytest.raises(ValueError):
        compare({
            "axes": {}, "effects": {"send": "irreversible"},
            "rows": [{"facts": {}, "before": [call], "after": [indirect]}],
        })


def test_only_explicit_reads_are_ignored_and_their_inputs_still_must_parse():
    read = {"name": "lookup", "args": {"ticket": 3}}
    send = formats("owner")[0]
    assert_same_writes([read, send], [send], reads={"lookup"})
    with pytest.raises(AssertionError):
        assert_same_writes([read, send], [send])
    with pytest.raises(AssertionError):
        assert_same_writes([send], [send, read], reads={"look"})
    with pytest.raises(ValueError):
        assert_same_writes([read], [], reads="lookup")
    with pytest.raises(ValueError):
        writes([{"name": "lookup", "args": None}], reads=["lookup"])


def test_order_repeats_and_typed_json_are_preserved():
    a, b = formats("a")[0], formats("b")[0]
    for changed in ([b, a], [a, b, b], [a], []):
        with pytest.raises(AssertionError):
            assert_same_writes([a, b], changed)
    one = formats(1)[0]
    for value in (1.0, True, "1", None):
        with pytest.raises(AssertionError):
            assert_same_writes([one], [formats(value)[0]])
    before = {"name": "update", "args": {"a": "x", "b": [1]}}
    after = {"name": "update", "args": {"b": [1], "a": "x"}}
    assert_same_writes([before], [after])
    rows = writes([before])
    before["args"]["b"].clear()
    assert rows == [{"tool": "update", "args": after["args"]}]
    assert_same_writes([], [])


@pytest.mark.parametrize("bad", [
    {"type": "function_call", "name": "send", "arguments": '{"x":1,"x":2}'},
    {"type": "function_call", "name": "send", "arguments": "{}", "status": "incomplete"},
    {"type": "function_call", "name": "send", "arguments": "{}", "namespace": "second"},
    {"type": "tool_use", "name": "send", "input": {}, "toolset_name": "other"},
    {"type": "tool-call", "toolName": "send", "input": {}, "invalid": True},
    {"type": "tool-call", "toolName": "send", "input": {}, "providerExecuted": True},
    {"type": "invalid_tool_call", "name": "send", "args": {}},
    {"type": "tool_call_chunk", "name": "send", "args": {}},
    {"type": "function", "index": 0, "function": {"name": "send", "arguments": "{}"}},
    {"type": "text", "text": "ok"},
    {"name": "send", "args": {1: 2}},
    {"name": "send", "args": {"v": float("inf")}},
    {"name": "send", "args": {"v": (1,)}},
    {"jsonrpc": "2.0", "method": "tools/call", "params": {"name": "send", "_meta": {}}},
    {"jsonrpc": "2.0", "method": "tools/list", "params": {"name": "send"}},
])
def test_unknown_partial_and_lossy_call_shapes_are_not_silently_skipped(bad):
    with pytest.raises(ValueError, match="call 2"):
        writes([formats("a")[0], bad], reads={"send"})


def test_bounded_input_and_private_failure_text():
    with pytest.raises(ValueError):
        writes([formats("a")[0]] * 257)
    with pytest.raises(ValueError):
        writes({"tool_calls": []})
    with pytest.raises(AssertionError) as err:
        assert_same_writes([formats("secret")[0]], [formats("private")[1]])
    assert str(err.value) == "proposal 1 differs (arguments changed)"


def test_cli_distinguishes_changes_from_no_verdict(tmp_path, capsys):
    from weave.cli import main as cli

    a = tmp_path / "sensitive-file-a"
    b = tmp_path / "sensitive-file-b"
    a.write_text(json.dumps([formats("private-person")[2]]))
    b.write_text(json.dumps([formats("private-person")[4]]))
    args = ["callcheck", str(a), str(b)]
    assert cli(args) == 0
    assert cli([*args, "--read", "send"]) == 0
    assert "zero proposals" in capsys.readouterr().out
    b.write_text(json.dumps([formats("secret-person")[3]]))
    assert cli(args) == 3
    b.write_text('[{"args": {}, "args": {}, "name": "send"}]')
    assert cli(args) == 2
    assert main([str(a), str(tmp_path / "sensitive-file-missing")]) == 2
    out, err = capsys.readouterr()
    for secret in ("sensitive-file", "secret-person", "private-person", "send"):
        assert secret not in out + err


def test_demo_is_distinct_from_an_actual_comparison(capsys):
    assert main(["--demo"]) == 0
    output = capsys.readouterr().out
    assert "matching proposals" in output and "arguments changed" in output
    with pytest.raises(SystemExit) as error:
        main(["--demo", "file.json"])
    assert error.value.code == 2


def test_later_invalid_call_takes_priority_over_first_difference():
    before = [formats("owner")[1]]
    after = [formats("team")[2], {"type": "tool_call_chunk"}]
    with pytest.raises(ValueError, match="call 2"):
        assert_same_writes(before, after)
