"""Offline clarification for a finite set of candidate inputs.

The script reads fact(key) or candidate() and proposes writes using declared tool names.
Only local recorders are installed. A stable proposal still needs validation,
freshness checks and the host's normal approval. See docs/clarify.md.
"""
from __future__ import annotations

import ast
import builtins
import inspect
import json
from dataclasses import dataclass, replace
from functools import lru_cache
from time import monotonic
from typing import Any, Callable, Sequence

from weave._native import Engine


@dataclass(frozen=True)
class Case:
    """One possible input and its trusted answer to each allowed question."""

    facts: dict
    answers: dict[str, str]


@dataclass(frozen=True)
class Question:
    key: str
    text: str
    cost: int = 1


@dataclass(frozen=True)
class Proposal:
    """Bound arguments, including defaults, stored independently of host data."""

    tool: str
    arguments_json: str

    @property
    def arguments(self) -> dict:
        return json.loads(self.arguments_json)


@dataclass(frozen=True)
class Decision:
    """Only stable leaves expose proposals. An empty tuple is an explicit no-op."""

    status: str
    proposals: tuple[Proposal, ...] | None = None
    question: Question | None = None
    branches: tuple[tuple[str, Decision], ...] = ()
    worst_cost: int | None = None
    witness: tuple[int, ...] = ()
    reason: str = ""
    simulations: int = 0  # Work done to build this tree. Answering does no further work.
    resolved_cases: int = 0
    total_cases: int = 0

    @property
    def options(self) -> tuple[str, ...]:
        return tuple(answer for answer, _ in self.branches)

    def answer(self, value: str) -> Decision:
        """Select a precomputed branch. Never interpolate an answer into source."""
        if self.status != "ask":
            raise ValueError("this decision has no question")
        for answer, child in self.branches:
            if type(value) is str and value == answer:
                return child
        return Decision("blocked", reason="unknown_answer")


class _Limit(Exception):
    pass


def _json(value: Any) -> str:
    # Reject lossy conversions such as {1: 'x'} becoming {'1': 'x'}.
    def check(v):
        kind = type(v)
        if kind is dict:
            for key, child in v.items():
                if type(key) is not str:
                    raise ValueError("expected JSON values and string keys")
                check(child)
        elif kind is list:
            for child in v:
                check(child)
        elif not (kind is str or kind is int or kind is bool or kind is float or v is None):
            raise ValueError("expected JSON values and string keys")

    check(value)
    encoded = json.dumps(value, sort_keys=True, allow_nan=False, separators=(",", ":"))
    if len(encoded) > 65_536:
        raise _Limit
    return encoded


def _signatures(actions):
    signatures = {}
    for fn in actions:
        name = fn.__name__
        if (name in {"candidate", "fact", "parse_json"} or name.startswith("__weave_") or
                hasattr(builtins, name) or name in signatures or not name.isidentifier()):
            raise ValueError("actions need distinct, non-reserved names")
        effect = getattr(fn, "__weave__", {}).get("effect")
        if effect not in ("reversible", "irreversible"):
            raise ValueError(f"declare the write effect of {name}")
        sig = inspect.signature(fn)
        for p in sig.parameters.values():
            if p.kind not in (p.POSITIONAL_OR_KEYWORD, p.KEYWORD_ONLY):
                raise ValueError("actions require named parameters")
            if p.default is not p.empty:
                _json(p.default)
        signatures[name] = sig
    if not signatures:
        raise ValueError("provide at least one declared action")
    return signatures


def _check_source(source, names):
    # Recorders cannot supply a real return value. In particular an agent
    # cannot branch on the supposed success of a write or catch a failed probe.
    tree = ast.parse(source)
    bare = {id(n.value.func) for n in ast.walk(tree) if isinstance(n, ast.Expr)
            and isinstance(n.value, ast.Call) and isinstance(n.value.func, ast.Name)}
    for node in ast.walk(tree):
        if isinstance(node, (ast.Try, ast.FunctionDef, ast.AsyncFunctionDef)) or type(node).__name__ == "TryStar":
            raise ValueError("handlers and function definitions are unsupported in a proposal")
        if isinstance(node, ast.Name) and node.id in names and id(node) not in bare:
            raise ValueError("a proposed write must be a standalone statement")
        if isinstance(node, ast.Attribute) and node.attr in names:
            raise ValueError("use the bare action name")


def _simulate(source, facts, signatures, remaining_ms):
    calls = []
    observed = set()

    def fact(key):
        observed.add(key)
        return facts[key]

    def candidate():
        # Whole-object reads can observe absent fields too. Do not share them.
        observed.add(None)
        return facts

    engine = Engine()
    engine.set_limits(max_wall_time_ms=min(250, remaining_ms), max_steps=50_000,
                      max_trace_bytes=1_048_576, max_output_bytes=4096)
    engine.tool("candidate", candidate, effect="pure")
    engine.tool("fact", fact, effect="pure")

    def recorder(name, sig):
        def record(*args, **kwargs):
            bound = sig.bind(*args, **kwargs)
            bound.apply_defaults()
            if len(calls) >= 64:
                raise _Limit
            calls.append(Proposal(name, _json(dict(bound.arguments))))

        record.__signature__ = sig
        return record

    for name, sig in signatures.items():
        # All recorders are ordered, even for a reversible host action.
        engine.tool(name, recorder(name, sig), effect="irreversible")
    problems = engine.check(source)
    if problems:
        raise ValueError("invalid program")
    engine.run(source)
    return tuple(calls), frozenset(observed)


def _solve(outcomes, answers, questions, max_states, deadline, max_cost):
    """Find the lexicographically smallest descending vector of path costs.

    Adding a fixed question cost and merging with any fixed multiset of sibling
    costs preserves this ordering. Thus each child can be optimized separately.
    """
    visits = 0

    @lru_cache(maxsize=None)
    def solve(ids, remaining):
        nonlocal visits
        visits += 1
        if visits > max_states or monotonic() >= deadline:
            raise _Limit
        first = ids[0]
        other = next((i for i in ids if outcomes[i] != outcomes[first]), None)
        if other is None:
            return (0,) * len(ids), Decision("stable", proposals=outcomes[first], worst_cost=0,
                                              resolved_cases=len(ids), total_cases=len(ids))
        best = None
        if remaining is not None:
            # Abstention costs no questions. A split must resolve at least
            # one additional case to beat this option.
            zero = (0,) * len(ids)
            stop = Decision("blocked", reason="budget", worst_cost=0,
                            witness=(first, other), total_cases=len(ids))
            best = (0, 0, zero), zero, stop
        for q in questions:
            if remaining is not None and q.cost > remaining:
                continue
            groups = {}
            for i in ids:
                groups.setdefault(answers[i][q.key], []).append(i)
            if len(groups) == 1:
                continue
            branches, costs = [], []
            resolved = 0
            for value, group in sorted(groups.items()):
                subcosts, child = solve(tuple(group), None if remaining is None else remaining - q.cost)
                branches.append((value, child))
                costs.extend(q.cost + c for c in subcosts)
                resolved += child.resolved_cases
            vector = tuple(sorted(costs, reverse=True))
            score = (-resolved, sum(costs), vector) if remaining is not None else (0, 0, vector)
            if best is None or score < best[0]:
                best = score, vector, Decision("ask", question=q, branches=tuple(branches),
                                               worst_cost=vector[0], witness=(first, other),
                                               resolved_cases=resolved, total_cases=len(ids))
        assert best is not None
        return best[1], best[2]

    try:
        return solve(tuple(range(len(outcomes))), max_cost)[1]
    finally:
        solve.cache_clear()


def clarify(source: str, *, actions: Sequence[Callable], cases: Sequence[Case],
            questions: Sequence[Question], complete: bool,
            accept: Callable[[dict, tuple[Proposal, ...]], bool] | None = None,
            reuse: bool = True, max_states: int = 4096, timeout_ms: int = 2000,
            max_cost: int | None = None) -> Decision:
    """Compile a finite clarification tree without calling any action.

    The host supplies trusted facts, answer labels and questions. Set complete
    only for a closed set of possibilities. The optional, trusted, side-effect-free
    accept(facts, proposals) must return True for every case. A failure blocks
    the entire request, never just the inconvenient case. With max_cost, maximize
    the number of cases resolved within that cost, then minimize total cost.
    Unresolved branches stop without a proposal. With reuse enabled,
    a successful run can cover another case that agrees on every value it read
    through fact(key). candidate() disables reuse for that path. This is a preview.
    """
    if complete is not True or not cases:
        return Decision("blocked", reason="incomplete_candidates")
    if max_cost is not None and (type(max_cost) is not int or max_cost < 0):
        raise ValueError("max_cost must be a nonnegative integer or None")
    if type(timeout_ms) is not int or type(max_states) is not int or min(timeout_ms, max_states) <= 0:
        raise ValueError("timeout_ms and max_states must be positive integers")
    if len(cases) > 64 or len(questions) > 12 or len(actions) > 32 or len(source) > 16_384:
        return Decision("blocked", reason="limit")
    deadline = monotonic() + timeout_ms / 1000
    for q in questions:
        if not all(type(s) is str and s.strip() for s in (q.key, q.text)) or type(q.cost) is not int or q.cost < 1:
            raise ValueError("each question needs a key, prompt and positive integer cost")
    if len({q.key for q in questions}) != len(questions):
        raise ValueError("question keys must be unique")
    ordered = sorted(questions, key=lambda q: q.key)
    outcomes, answers, seen = [], [], {}
    paths = []
    simulations = 0
    try:
        signatures = _signatures(actions)
        try:
            _check_source(source, signatures)
        except (SyntaxError, ValueError, RecursionError):
            return Decision("blocked", reason="unsupported_source")
        for i, case in enumerate(cases):
            remaining = int((deadline - monotonic()) * 1000)
            if remaining < 1:
                raise _Limit
            labels = {q.key: case.answers.get(q.key) for q in ordered}
            if not all(type(s) is str and s.strip() for s in labels.values()):
                return Decision("blocked", reason="missing_answer", witness=(i,))
            try:
                facts = json.loads(_json(case.facts))
                if type(facts) is not dict:
                    raise ValueError("case facts must be an object")
                # Canonical JSON preserves distinctions such as True vs 1.
                # Match all consulted values, including dynamic key selectors.
                fields = {k: _json(v) for k, v in facts.items()} if reuse else {}
                for required, result in paths:
                    if all(fields.get(k) == text for k, text in required):
                        break
                else:
                    result, observed = _simulate(source, facts, signatures, remaining)
                    simulations += 1
                    if reuse and None not in observed:
                        paths.append((tuple((k, fields[k]) for k in sorted(observed)), result))
            except _Limit:
                raise
            except Exception:
                return Decision("blocked", reason="simulation_failed", witness=(i,))
            if accept is not None:
                try:
                    accepted = accept(facts, result)
                except Exception:
                    accepted = False
                if accepted is not True:
                    return Decision("blocked", reason="policy_rejected", witness=(i,))
            key = tuple(labels.values())
            previous = seen.setdefault(key, i)
            if max_cost is None and previous != i and outcomes[previous] != result:
                return Decision("blocked", reason="indistinguishable", witness=(previous, i))
            outcomes.append(result)
            answers.append(labels)
        decision = _solve(outcomes, answers, ordered, max_states, deadline, max_cost)
        return replace(decision, simulations=simulations)
    except _Limit:
        return Decision("blocked", reason="limit")
