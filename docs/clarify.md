# Clarification before a write

**Experimental Python API.** A host can often list the records a user might
mean. It knows which details are legitimate to ask about. Weave can check
whether any of those details would change a script's proposed writes.

For example, all express orders use one support queue. Standard orders use
the regional queue. The customer can own several items of different colors.
Weave asks about delivery service first. The express path ends there. Only
the standard path asks about region.

## Try it locally

With Weave built from this branch, run
`python examples/clarify_order.py --interactive`. No model key is needed.
The [complete example](../examples/clarify_order.py) includes an independent
policy check. If you use LangGraph, [the interrupt example](../examples/clarify_langgraph.py)
demonstrates a one-question path, a two-question path and an unknown answer.
Here is a smaller example for exploring the API.

```python
import weave
from weave.clarify import Case, Question, clarify

@weave.declare(effect="irreversible")
def route(queue):
    raise AssertionError("this body must never be called")

source = """
if fact("express"):
    route("priority")
else:
    route(fact("region"))
"""
cases = [
    Case({"express": fast, "region": side},
         {"service": "Express" if fast else "Standard", "area": side})
    for fast in (True, False)
    for side in ("East", "West")
]
review = clarify(source, actions=[route], cases=cases, complete=True,
                 questions=[Question("service", "Which delivery service?"),
                            Question("area", "Which region?")])
assert review.status == "ask" and review.question.key == "service"
assert review.answer("Express").proposals[0].arguments == {"queue": "priority"}
assert review.answer("Standard").question.key == "area"
assert review.answer("Other").status == "blocked"
```

## Contract

1. Supply the complete, authorized candidates for one request. `Case.facts`
   is a JSON object. `Case.answers` maps each question key to a nonempty
   answer label. The host owns every prompt and label. An incomplete list,
   including a truncated search result, calls for `complete=False`.
2. The script may use Weave computations and either `fact("field")` or
   `candidate()` to read the current row. Write tools are registered by name
   and signature as ordered recorders. No live reads or writes are installed.
   A write must be a standalone call. Exception handlers, helper definitions
   and using the result of a write are outside this prototype.
3. Host actions must be declared reversible or irreversible, with named
   parameters and JSON defaults. Each proposal contains the tool name and
   canonical JSON arguments, including bound defaults. List order, numeric
   types, write order, repetition and absence of writes matter. Object key
   order and positional versus named spelling do not. This compares proposed
   requests, independent of stdout, tool responses and actual backend effects.
4. An optional trusted, side-effect-free `accept(facts, proposals)` callback
   must return exactly `True` on **every** candidate. Use it to enforce a
   separately written policy. Reused simulations still pass through this
   check. A hardcoded wrong destination can be unanimous.
5. For `ask`, show only `question.text` and `options`. Call `answer(label)`
   after the host has matched a response to one of those labels. Keep the
   decision tree private. It contains proposed arguments on other branches.
   The host is responsible for deciding which labels a person may see.
6. For `stable`, `proposals` is an immutable tuple. An empty tuple means
   no writes. Treat proposals as previews. Before a real action, revalidate
   the current record version, identity, policy and consent. Discard the tree
   if records have changed. Never treat unanimity as authorization.
7. For `blocked`, ask for better evidence or route to a person. Unknown
   answers, incomplete candidates, missing data, indistinguishable conflicting
   cases, policy failure and exhausted budgets all stop the decision.
   `witness` uses zero-based case indices. On an ask it gives two cases with
   different outcomes. On an indistinguishable pair it demonstrates why
   no allowed question can resolve the conflict.

## How the search works

The engine evaluates a restricted program against each supplied input.
An ordered sequence of proposals is the label of that input. If all labels
agree, stop. Otherwise, partition the candidates by each available question,
discard questions that make no split, and recurse on each answer. Cache by
the remaining set of indices. Two rows with identical answers to every
allowed question and different labels make the request unresolvable.

For each candidate tree, add up the positive integer costs of the questions
on each path. Sort those totals from largest to smallest. Choose the
lexicographically smallest vector, breaking exact ties by question key.
Thus the longest path is minimized first, followed by the next longest
and so on. Merging a fixed multiset of sibling path costs into two sorted
vectors preserves their lexicographic order. Adding the same question cost
to every element also preserves it. This is why solving each child
independently gives the optimum for the enumerated inputs and questions.
The objective does not minimize expected cost under a user distribution.

### A limited number of questions

If the user has time for just two questions, pass `max_cost=2` with the
default unit costs. For a weighted budget set, for example,
`Question("area", "Which region?", cost=2)`. The limit applies per path.
The solver maximizes the number of cases reaching a stable answer, counting
each supplied case once. It breaks ties by total cost across all cases
(including those ultimately blocked), descending path costs and field name.
The cache key includes the remaining budget. A zero budget still permits
an already unanimous answer.

Read `review.resolved_cases` and `review.total_cases` to inspect coverage for
the current subtree. In this mode an indistinguishable conflict may block
just one branch. If asking cannot increase coverage the solver stops with
`status="blocked"` and `reason="budget"`. Without a budget a conflicting
indistinguishable pair still blocks the whole request. These calculations
assume truthful answers and a correct script. A mistaken choice of workflow
can lead to confidently wrong proposals. The
[agent trials](research/field-results.md) show examples of that failure.

### Avoiding redundant executions

When the script uses `fact(key)`, the recorder tracks all requested keys,
including keys used in conditions or to select another key. Another case
that matches their canonical values can follow the same path. Starting from
the same program and fixed recording behavior, a first differing data read
would have to be one of the recorded reads. Matching all of them rules that
out for deterministic scripts. Additional speculative reads can reduce reuse.
Whole-row `candidate()` reads disable reuse on that path. No state is cached
between invocations. Use `reuse=False` as a differential check.

The code limits the number of cases to 64, questions to 12, actions to 32,
recorded writes to 64 per case and source length to 16,384 characters.
Each encoded case or call is limited to 65,536 characters. The exact search
can be exponential. It defaults to 4,096 visited subsets and a cooperative
two-second budget, with a separate per-run limit of at most 250 ms. This
does not interrupt trusted Python callbacks or guarantee a wall-clock
deadline. Use a separate process if the host needs a hard deadline.

## What was measured

The [protocol](research/clarify-protocol.md) was committed before scoring.
The [results and limitations](research/clarify-results.md) compare the
optimizer with three greedy strategies and two simple reference policies.
