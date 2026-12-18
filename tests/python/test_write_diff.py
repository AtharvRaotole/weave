"""Write changes, sufficient conditions and pinned expectations. No live tools."""
from __future__ import annotations

import itertools
import json
import random
import runpy
from pathlib import Path

import pytest

from weave._diff_view import render
from weave.cli import main
from weave.diff import compare, compare_file

EXAMPLE = Path(__file__).resolve().parents[2] / "examples" / "report-change.json"


def call(value):
    return {"tool": "notify", "args": {"recipient": value}}


def paired(before, after):
    return {"axes": {}, "rows": [{"facts": {}, "before": before, "after": after}]}


def test_identical_name_and_count_still_find_the_recipient_change():
    report = compare_file(EXAMPLE)
    assert (report["changed"], report["total"]) == (4, 16)
    rule, = report["rules"]
    assert rule["when"] == {"workspace": "shared", "visibility": "private"}
    assert len(rule["members"]) == 4
    for i in rule["members"]:
        assert report["cases"][i]["change"] == {
            "slot": 0, "tool": "send_report",
            "before": {"recipient": "requester"},
            "after": {"recipient": "team-inbox"},
        }
    for field, (a, b) in rule["witnesses"].items():
        left, right = report["cases"][a], report["cases"][b]
        assert left["change"] and right["change"] is None
        assert [k for k in left["facts"] if left["facts"][k] != right["facts"][k]] == [field]


def test_equal_calls_and_a_branch_failure_are_different_verdicts():
    spec = {
        "axes": {"send": [True, False]},
        "actions": {"dispatch": ["recipient"]},
        "before": "dispatch('team')",
        "after": "dispatch(recipient='team')",
    }
    assert compare(spec)["changed"] == 0
    spec["after"] = ["if fact('send'):", "    dispatch('team')", "else:", "    dispatch(fact('missing'))"]
    with pytest.raises(ValueError, match="no verdict"):
        compare(spec)
    spec["after"] = "value = dispatch('team')"
    with pytest.raises(ValueError, match="unsupported"):
        compare(spec)


def test_provider_import_ignores_declared_reads_and_transient_ids_only():
    report = compare_file(EXAMPLE.with_name("call-change.json"))
    assert report["changed"] == 1
    assert report["rules"][0]["when"] == {"visibility": "private"}
    assert report["cases"][0]["before"] == [
        {"tool": "send_report", "args": {"recipient": "requester"}}
    ]
    assert report["cases"][1]["change"] is None


def test_model_swap_can_stringify_just_one_argument():
    # Only the outer OpenAI JSON envelope is decoded. A nested string is
    # different from an array even if parsing that string would yield the array.
    old = {"name": "save", "args": {"items": ["a", "b"], "folder": "same"}}
    new = {
        "type": "function_call",
        "name": "save",
        "arguments": json.dumps({"items": '["a","b"]', "folder": "same"}),
    }
    report = compare({**paired([old], [new]), "effects": {"save": "reversible"}})
    change = report["cases"][0]["change"]
    assert change["before"] == {"items": ["a", "b"]}
    assert change["after"] == {"items": '["a","b"]'}


@pytest.mark.parametrize("item", [
    {"name": "not-declared", "args": {}},
    {"name": "send", "type": "invalid_tool_call", "args": {}},
    {"type": "function", "function": {"name": "send", "arguments": "{"}},
    {"type": "function_call", "name": "send", "arguments": '{"x":1,"x":2}'},
    {"type": "function_call", "name": "send", "arguments": "{}", "status": "incomplete"},
    {"type": "function_call", "name": "send", "arguments": "{}", "namespace": "other"},
    {"type": "tool_call", "name": "send"},
])
def test_provider_import_fails_closed(item):
    with pytest.raises(ValueError):
        compare({**paired([], [item]), "effects": {"send": "irreversible"}})


def test_order_repetition_types_and_missing_keys_survive():
    a, b = call("team"), call("requester")
    for left, right, slot in [
        ([], [a], 0),
        ([a, a], [a], 1),
        ([a, b], [b, a], 0),
        ([call(1)], [call(True)], 0),
        ([call(1)], [call(1.0)], 0),
        ([call(0.0)], [call(-0.0)], 0),
        ([call(None)], [{"tool": "notify", "args": {}}], 0),
        ([a], [{"tool": "queue", "args": a["args"]}], 0),
    ]:
        report = compare(paired(left, right))
        assert report["cases"][0]["change"]["slot"] == slot
        assert report["rules"] == [{"when": {}, "members": [0], "witnesses": {}}]
    assert not compare(paired([], []))["rules"]
    assert not compare(paired([call({"a": 1, "b": 2})], [call({"b": 2, "a": 1})]))["rules"]


def test_equal_recordings_are_independently_validated_and_detached():
    identical = [call({"nested": [1, 2]})]
    report = compare(paired(identical, identical))
    assert report["changed"] == 0
    assert report["rules"] == []
    report["cases"][0]["before"][0]["args"]["recipient"]["nested"].append(3)
    assert report["cases"][0]["after"] == identical
    assert identical == [call({"nested": [1, 2]})]

    invalid = [call(float("nan"))]
    with pytest.raises(ValueError):
        compare(paired(invalid, invalid))


def test_missing_or_duplicate_inputs_are_not_implicitly_unchanged():
    row = {"facts": {"x": 0}, "before": [], "after": [call("A")]}
    for rows in ([row], [row, row], [row, {**row, "facts": {"x": 2}}]):
        with pytest.raises(ValueError):
            compare({"axes": {"x": [0, 1]}, "rows": rows})
    mixed = [False, 0, 0.0, None, "0"]
    result = compare({
        "axes": {"x": mixed},
        "rows": [{**row, "facts": {"x": x}} for x in reversed(mixed)],
    })
    assert result["changed"] == 5
    assert result["rules"][0]["when"] == {}


def test_different_argument_transitions_do_not_merge():
    spec = {
        "axes": {"channel": ["A", "B"]},
        "rows": [
            {"facts": {"channel": x}, "before": [call("old")], "after": [call(x)]}
            for x in ("B", "A")
        ],
    }
    report = compare(spec)
    assert [r["when"] for r in report["rules"]] == [{"channel": "A"}, {"channel": "B"}]


@pytest.mark.parametrize("axis", [[], [1, 1], list(range(257)), [float("nan")]])
def test_invalid_axes(axis):
    with pytest.raises(ValueError):
        compare({"axes": {"k": axis}, "rows": []})


def test_smallest_reason_matches_exhaustive_reference():
    rng = random.Random(73561)
    for _ in range(45):
        axes = {k: list(range(rng.choice([2, 3]))) for k in "abcd"}
        rows = []
        for values in itertools.product(*axes.values()):
            facts = dict(zip(axes, values))
            after = rng.choice(["unchanged", "X", "Y"])
            rows.append({"facts": facts, "before": [call("unchanged")], "after": [call(after)]})
        report = compare({"axes": axes, "rows": rows})
        for i, case in enumerate(report["cases"]):
            if case["change"] is None:
                continue
            rule = report["rules"][case["rule"]]
            possibilities = []
            for n in range(5):
                for fields in itertools.combinations(axes, n):
                    group = [j for j, r in enumerate(rows) if all(
                        r["facts"][k] == rows[i]["facts"][k] for k in fields
                    )]
                    if all(rows[j]["after"] == rows[i]["after"] for j in group):
                        possibilities.append((n, -len(group), fields, group))
            _, _, best, members = min(possibilities)
            assert tuple(rule["when"]) == best and rule["members"] == members
            assert set(rule["witnesses"]) == set(best)
            for field, (a, b) in rule["witnesses"].items():
                assert a in members and b not in members
                assert rows[a]["after"] != rows[b]["after"]
                assert [k for k in axes if rows[a]["facts"][k] != rows[b]["facts"][k]] == [field]


def test_cli_private_by_default_and_invalid_is_distinct(tmp_path, capsys):
    source = tmp_path / "private.json"
    source.write_text(json.dumps(paired([], [call("example-person")])))
    assert main(["diff", str(source), "--json"]) == 3
    assert json.loads(capsys.readouterr().out) == {"total": 1, "changed": 1}
    dest = tmp_path / "report.html"
    assert main(["diff", str(source), "--html", str(dest)]) == 2
    assert not dest.exists()
    source.write_text('{"axes":{},"axes":{},"private-name":1}')
    assert main(["diff", str(source)]) == 2
    assert "private-name" not in capsys.readouterr().err
    source.write_text(json.dumps(paired([], [])))
    assert main(["diff", str(source)]) == 0


def test_incomplete_recordings_offer_a_private_next_input(tmp_path, capsys):
    source = tmp_path / "partial.json"
    source.write_text(json.dumps({"axes": {"plan": ["private-id", "free"]}, "rows": []}))
    assert main(["diff", str(source)]) == 2
    assert "private-id" not in capsys.readouterr().err
    assert main(["diff", str(source), "--show-values"]) == 2
    detail = capsys.readouterr().err
    assert "2 missing combinations" in detail
    assert '{"plan":"private-id"}' in detail


def test_html_data_round_trips_as_text_without_numeric_loss():
    value = "</script><p>private & 'quoted'</p>"
    report = compare(paired([call(2**60 + 1)], [call(value)]))
    page = render(report)
    assert value not in page
    payload = page.split('id="payload">', 1)[1].split("</script>", 1)[0]
    item = json.loads(payload)["cases"][0]
    assert item["before"][0]["args"][0][1] == str(2**60 + 1)
    assert json.loads(item["after"][0]["args"][0][1]) == value


def test_frozen_test_detects_a_rewritten_baseline_then_accepts_a_fix(tmp_path):
    source = tmp_path / "case's.json"
    output = tmp_path / "test_pin.py"
    old, new = [call("A's")], [call("B")]
    source.write_text(json.dumps(paired(old, new)))
    args = ["diff", str(source), "--show-values", "--pytest", str(output)]
    assert main(args) == 3
    saved = output.read_bytes()
    assert main(args) == 2 and output.read_bytes() == saved
    pin = runpy.run_path(str(output))["test_candidate_preserves_pinned_writes"]
    with pytest.raises(AssertionError):
        pin()
    source.write_text(json.dumps(paired(new, new)))
    with pytest.raises(AssertionError):
        pin()
    source.write_text(json.dumps(paired(old, old)))
    pin()


def test_structural_match_agrees_with_canonical_json():
    from weave.clarify import _json
    from weave.diff import _same_json

    atoms = (None, True, False, 0, -1, 1, 0.0, -0.0, -1.0, 1.0, 1e-100, 1e100, "", "1", "weave", "\x00", "🧵")
    vals = [*atoms, [], {}, *([x] for x in atoms), *({ "x": x } for x in atoms),
            *({"a":[x, y], "b":{"c":x}} for x,y in itertools.product(atoms[:12], atoms[:8])),
            {"b":{"c":1}, "a":[1, True]}, {"a":[1,True],"b":{"c":1}}]
    encoded = [_json(x) for x in vals]
    for i, a in enumerate(vals):
        for j, b in enumerate(vals):
            assert _same_json(a,b) == (encoded[i]==encoded[j])


def test_comparison_uses_normalized_json_semantics():
    left = [call({"b": [True, -0.0], "a": "🧵"})]
    equivalent = [call({"a": "\ud83e\uddf5", "b": [True, -0.0]})]
    assert compare(paired(left, equivalent))["changed"] == 0
    for values in ([True, 0.0], [-0.0, True], [1, -0.0], [True, 0]):
        right = [call({"a": "🧵", "b": values})]
        assert compare(paired(left, right))["changed"] == 1


@pytest.mark.parametrize("value", [float("nan"), float("inf"), {1: "invalid"}, "x" * 65537])
def test_comparison_rejects_invalid_or_oversized_json(value):
    with pytest.raises(ValueError):
        compare(paired([call(value)], [call(value)]))


def test_comparison_rejects_duplicate_json_keys(tmp_path):
    path = tmp_path / "duplicate.json"
    path.write_text('{"axes":{},"rows":[{"facts":{},"before":[],"after":[],'
                    '"after":[]}]}', encoding="utf-8")
    with pytest.raises(ValueError, match="duplicate"):
        compare_file(path)
