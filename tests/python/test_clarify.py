"""Closed-world proposal checks. Real tools must never run."""
from __future__ import annotations

import itertools
import random
from dataclasses import replace

import pytest

import weave
from weave.clarify import Case, Question, clarify

LOG = []


@weave.declare(effect="irreversible")
def dispatch(route, *, count=1):
    LOG.append((route, count))


@weave.declare(effect="reversible")
def mark(code):
    LOG.append(code)


@pytest.fixture(autouse=True)
def no_writes():
    LOG.clear()
    yield
    assert not LOG


def run(source, cases, questions=(), **kwargs):
    return clarify(source, actions=[dispatch, mark], cases=cases, questions=questions,
                   complete=kwargs.pop("complete", True), **kwargs)


def test_stop_at_the_action_instead_of_asking_for_identity():
    cases = [Case({"rush": r, "country": c, "color": k}, {"rush": str(r), "country": c, "color": k})
             for r, c, k in itertools.product((True, False), ("US", "CA"), ("red", "blue"))]
    source = 'if fact("rush"):\n    dispatch("priority")\nelse:\n    dispatch(fact("country"))'
    qs = [Question("country", "Country?"), Question("color", "Color?"), Question("rush", "Express?")]
    tree = run(source, cases, qs)
    assert (tree.status, tree.simulations, tree.worst_cost) == ("ask", 3, 2)
    assert tree.question.key == "rush" and tree.proposals is None
    assert tree.answer("True").proposals[0].arguments == {"route": "priority", "count": 1}
    standard = tree.answer("False")
    assert standard.question.key == "country" and standard.options == ("CA", "US")
    assert tree.answer("maybe").reason == "unknown_answer"
    assert standard.answer("US").proposals[0].arguments["route"] == "US"
    assert replace(tree, simulations=8) == run(source, cases, qs, reuse=False)


def test_explicitly_bound_arguments_and_returned_values_do_not_alias():
    cases = [Case({"first": x}, {}) for x in (True, False)]
    src = 'if fact("first"):\n    dispatch(["east"])\nelse:\n    dispatch(route=["east"], count=1)'
    leaf = run(src, cases)
    assert leaf.status == "stable"
    args = leaf.proposals[0].arguments
    args["route"].append("other")
    assert leaf.proposals[0].arguments["route"] == ["east"]
    with pytest.raises(ValueError):
        leaf.answer("east")


@pytest.mark.parametrize("alternative", [
    'mark("a")', 'dispatch("a")\ndispatch("a")', 'dispatch("a", count=2)', 'pass',
    'dispatch("b")', 'dispatch("b")\ndispatch("a")',
])
def test_different_actions_and_no_op_are_not_agreement(alternative):
    source = 'if fact("test"):\n    dispatch("a")\nelse:\n    ' + alternative.replace("\n", "\n    ")
    result = run(source, [Case({"test": x}, {}) for x in (True, False)])
    assert result.status == "blocked" and result.reason == "indistinguishable"
    assert result.witness == (0, 1) and result.proposals is None


def test_order_and_multiplicity_are_observable():
    cases = [Case({"xs": ids}, {"list": k}) for k, ids in (("A", ["a", "b"]), ("B", ["b", "a"]))]
    tree = run('for x in fact("xs"):\n    dispatch(x)', cases, [Question("list", "List?")])
    assert tree.status == "ask"
    assert [p.arguments["route"] for p in tree.answer("B").proposals] == ["b", "a"]
    assert run("pass", cases).proposals == ()


def test_dynamic_keys_and_type_sensitive_reuse():
    options = [False, 0, 0.0, "0", None, {"x": 1}, {"x": True}]
    cases = [Case({"selected": "value", "value": v}, {"id": str(i)}) for i, v in enumerate(options)]
    cases.append(Case({"selected": "other", "value": False, "other": "north"}, {"id": "extra"}))
    src = 'dispatch(fact(fact("selected")))'
    q = [Question("id", "Which?")]
    tree = run(src, cases, q)
    assert tree.simulations == len(cases)
    assert tree == run(src, cases, q, reuse=False)
    assert tree.answer("extra").proposals[0].arguments["route"] == "north"
    assert len({tree.answer(str(i)).proposals for i in range(len(options))}) == len(options)


def test_incomplete_missing_and_invalid_candidates_never_disappear():
    assert run('dispatch(1)', [], complete=True).reason == "incomplete_candidates"
    assert run('dispatch(1)', [Case({}, {})], complete=False).reason == "incomplete_candidates"
    cases = [Case({"x": None}, {}), Case({}, {})]
    assert run('dispatch(fact("x"))', cases).reason == "simulation_failed"
    assert run('dispatch(1)', cases, [Question("x", "Which?")]).reason == "missing_answer"
    for invalid in (float("inf"), float("nan"), {1: "x"}, (1, 2)):
        assert run('dispatch(1)', [Case({"x": invalid}, {})]).status == "blocked"


@pytest.mark.parametrize("src", [
    'dispatch(1)\nx = 1 / 0', 'dispatch(typo=1)', 'dispatch(read_live())',
    'if dispatch(1):\n    mark(1)', 'x = dispatch(1)', 'for x in range(65):\n    dispatch(x)',
    'try:\n    dispatch(1)\nexcept ToolError:\n    pass', 'dispatch(', 'import os', 'mark(dispatch(1))',
])
def test_incomplete_or_unrepresentable_plans_block(src):
    result = run(src, [Case({}, {})])
    assert result.status == "blocked" and result.proposals is None


def test_policy_runs_on_every_case_including_reused_hardcoded_proposal():
    calls = []
    cases = [Case({"id": x}, {}) for x in ("A", "B")]
    # Equality alone cannot detect a uniformly wrong or hardcoded action.
    assert run('dispatch("A")', cases).status == "stable"

    def approve(facts, proposals):
        calls.append(facts["id"])
        return proposals[0].arguments["route"] == facts["id"]

    result = run('dispatch("A")', cases, accept=approve)
    assert calls == ["A", "B"]
    assert result.reason == "policy_rejected" and result.witness == (1,)

    def fail(*_):
        raise RuntimeError("private host text")

    result = run("pass", cases, accept=fail)
    assert result.reason == "policy_rejected" and "private host text" not in repr(result)


def test_limits_are_conservative():
    cases = [Case({"id": i}, {"id": str(i)}) for i in range(3)]
    q = [Question("id", "ID?")]
    assert run('mark(fact("id"))', cases, q, max_states=1).reason == "limit"
    assert run("pass", cases * 22, q).reason == "limit"
    with pytest.raises(ValueError):
        run("pass", cases, q * 2)
    with pytest.raises(ValueError):
        run("pass", cases, [Question("id", "ID?", 0)])


def test_shape_and_action_registration():
    @weave.declare(effect="read")
    def lookup(x):
        raise AssertionError

    for actions in ([lookup], [mark, mark], []):
        with pytest.raises(ValueError):
            clarify("pass", actions=actions, cases=[Case({}, {})], questions=[], complete=True)


def test_weighted_optimum_against_exhaustive_tree_enumeration():
    # Small enough to enumerate all legal trees with no caching or pruning.
    def enumerate_costs(rows, questions):
        if len({r.facts["label"] for r in rows}) == 1:
            yield [0] * len(rows)
            return
        for q in questions:
            values = sorted({r.answers[q.key] for r in rows})
            if len(values) == 1:
                continue
            children = [enumerate_costs([r for r in rows if r.answers[q.key] == v], questions)
                        for v in values]
            for combination in itertools.product(*children):
                yield sorted((x + q.cost for path in combination for x in path), reverse=True)

    rng = random.Random(317)
    for _ in range(60):
        qs = [Question(k, k + "?", rng.randint(1, 4)) for k in "abc"]
        cases = [Case({"label": rng.randint(0, 2)}, dict(zip("abc", bits)))
                 for bits in itertools.product("01", repeat=3)]
        source = 'mark(fact("label"))'
        tree = run(source, cases, qs)
        assert tree == replace(run(source, cases, qs[::-1], reuse=False), simulations=tree.simulations)
        costs = []
        for case in cases:
            node, total = tree, 0
            while node.status == "ask":
                total += node.question.cost
                node = node.answer(case.answers[node.question.key])
            assert node.proposals[0].arguments == {"code": case.facts["label"]}
            costs.append(total)
        assert max(costs) == tree.worst_cost
        assert sorted(costs, reverse=True) == min(enumerate_costs(cases, qs))


def test_budget_separates_resolvable_cases_from_ambiguous_ones():
    cases = [Case({"id": n}, {"area": a}) for n, a in [(0, "North"), (1, "South"), (2, "South")]]
    questions = [Question("area", "Which area?", cost=2)]
    src = 'dispatch(fact("id"))'
    assert run(src, cases, questions).reason == "indistinguishable"
    assert run(src, cases, questions, max_cost=1).status == "blocked"
    tree = run(src, cases, questions, max_cost=2)
    assert (tree.total_cases, tree.resolved_cases, tree.worst_cost) == (3, 1, 2)
    assert tree.answer("North").proposals[0].arguments["route"] == 0
    assert tree.answer("South").status == "blocked"
    assert tree.answer("South").proposals is None
    assert tree.answer("unknown").status == "blocked"
    # A missing input invalidates the entire set, even under a budget.
    invalid = cases + [Case({}, {"area": "West"})]
    assert run(src, invalid, questions, max_cost=2).reason == "simulation_failed"


def test_no_question_if_it_cannot_resolve_anything():
    cases = [Case({"id": i}, {"first": str(i//2), "second": str(i%2)}) for i in range(4)]
    qs = [Question("first", "First?"), Question("second", "Second?")]
    src = 'dispatch(fact("id"))'
    for cost in (0,1):
        result = run(src, cases, qs, max_cost=cost)
        assert (result.status, result.resolved_cases, result.worst_cost) == ("blocked", 0, 0)
    assert run(src, cases, qs, max_cost=2).resolved_cases == 4
    assert run("dispatch(0)", cases, qs, max_cost=0).resolved_cases == 4
    for bad in (True, 1.5, -1):
        with pytest.raises(ValueError):
            run(src, cases, qs, max_cost=bad)


def test_budgeted_solver_matches_all_weighted_trees_and_no_write_on_disagreement():
    def enumerate_scores(group, qs, budget):
        if len({r.facts["id"] for r in group}) == 1:
            yield (len(group), 0)
            return
        yield (0, 0)
        for q in qs:
            answers = {r.answers[q.key] for r in group}
            if q.cost <= budget and len(answers) > 1:
                sub = [enumerate_scores([r for r in group if r.answers[q.key] == answer],
                                        qs, budget-q.cost) for answer in answers]
                for combination in itertools.product(*sub):
                    yield (sum(n for n,_ in combination), sum(c for _,c in combination)-q.cost*len(group))

    rng = random.Random(313)
    for _ in range(120):
        qs = [Question(k, k+"?", rng.randint(1,3)) for k in ("a","b","c")]
        cases = [Case({"id": rng.randrange(3)}, dict(zip("abc",bits)))
                 for bits in itertools.product("01",repeat=3)]
        budget = rng.randrange(6)
        root = run('mark(fact("id"))', cases, qs, max_cost=budget)
        correct, spent = 0, 0
        for case in cases:
            cost, node, candidates = 0, root, cases
            while node.status == "ask":
                cost += node.question.cost
                k = node.question.key
                candidates = [c for c in candidates if c.answers[k]==case.answers[k]]
                node = node.answer(case.answers[k])
            assert cost <= budget
            spent += cost
            if node.status=="stable":
                assert all(c.facts["id"] == node.proposals[0].arguments["code"] for c in candidates)
                correct += 1
            else:
                assert node.proposals is None
        assert root.resolved_cases == correct
        assert (correct,-spent) == max(enumerate_scores(cases,qs,budget))
