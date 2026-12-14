# What should an agent ask before it writes?

**Finding.** In this small retail exercise, the bigger gain came from
stopping once the action was known. The exact optimizer matched the two
strongest greedy policies on every worst-case depth. Its advantage in
total questions was small. A second experiment reduced the work needed
to build the same decisions by sharing simulations.

## Method

The [comparison protocol](clarify-protocol.md) was committed as `aed023c`
before scoring. The historical catalogs had already been inspected. The
evaluation uses eight distinct keyed product catalogs with 98 variants from
recorded retail traces. Each variant was the hidden target once for each of
three new tasks, yielding 294 paths over 24 decision trees.

The first task records stock status. The second saves an item only when
available and within the catalog's median price. The third saves the exact
item. An independent Python calculation supplies the expected result. Every
answer is truthful and each permitted question reveals one option field.
This measures simulated decisions on recorded inputs. No model generated
the scripts or candidate set. No real user or live store participated.

## Results

[Run configuration](../../bench/results/clarify/run.json) ·
[All 24 rows](../../bench/results/clarify/rows.jsonl) ·
[Aggregate and per-task counts](../../bench/results/clarify/summary.json)

| Policy | Mean of tree maxima | Max | Total questions | Wrong | Blocked |
|---|---:|---:|---:|---:|---:|
| Exact, longest paths first | 2.708 | 3 | 605 | 0 | 0 |
| EC² | 2.708 | 3 | 613 | 0 | 0 |
| Greedy action entropy | 2.708 | 3 | 617 | 0 | 0 |
| Greedy variant entropy | 2.792 | 3 | 635 | 0 | 0 |
| Ask every field | 3.125 | 4 | 924 | 0 | 0 |
| Guess most frequent outcome | 0 | 0 | 0 | 153 | 0 |

The primary measure was the mean of the worst depths. The exact optimizer
tied EC² and action entropy on all 24 trees. Against variant entropy it
improved two worst depths and tied 22. A separate depth feasibility search
confirmed the minimum for every tree. The exact tree used 319 fewer
questions than asking every field and eight fewer than EC². On the
shortlist task alone it used 193 questions versus 200 for EC². These
aggregates count paths equally. A real user distribution could change the
ordering on average cost. These related paths are not independent trials of
an AI agent, and the all-field comparison is a deliberately simple baseline.

## Follow-up after inspecting the first results

[Paired simulation counts and scripts](../../bench/results/clarify/reuse.json)

Rewriting the same programs to use `fact(key)` allowed reuse on a path
when all the consulted facts matched. Reading whole records took 294
simulations. Grouping inputs by all literal keys mentioned anywhere in
each script would require 212. Recording the fields actually read took
191, with the same complete decision trees as both the original programs
and the field-based programs with reuse disabled. This comparison counts
executions. Grouping and comparing data also cost time.

One example explains the difference. An unavailable item cannot enter
the shortlist, regardless of the price or item ID. After the script sees
an unavailable item once, the same no-op covers the other unavailable
items. On the exact wish list task every ID matters and reuse saves nothing.

## Prior work and scope of the contribution

- [Golovin, Krause and Ray](https://proceedings.neurips.cc/paper/2010/hash/1e6e0a04d20f50967c64dac2d639a577-Abstract.html)
  studied identifying an equivalence class through tests. Their EC²
  algorithm motivates the uniform, noise-free cross-class edge baseline.
- [Acar, Blelloch and Harper](https://www.cs.cmu.edu/~rwh/papers/memoization/popl.pdf)
  studied selective memoization. Tracking which facts a run observes
  applies that idea to local write proposals.
- [Deng et al.](https://arxiv.org/abs/2606.03135) study learned clarification
  with information gain. [Ask Early, Ask Late, Ask Right](https://arxiv.org/abs/2605.07937)
  studies when to clarify on long tasks. Neither this test nor its metrics
  compare Weave to their models.
- [Programmatic tool calling](https://platform.claude.com/docs/en/agents-and-tools/tool-use/programmatic-tool-calling)
  gives an agent code for orchestrating tools. [LangGraph interrupts](https://docs.langchain.com/oss/python/langgraph/interrupts)
  provide a place to pause and obtain a human response. The Weave prototype
  can supply the question and the permitted options at that pause.

The candidate contribution is deriving action equivalence from ordered,
signature-bound write proposals of an existing restricted program, then
sharing executions and compiling the resulting choices into a bounded
question tree. The underlying decision theory and memoization have
substantial prior art. Priority and commercial demand remain open.

## What could invalidate the idea?

A host may have an incomplete search, ambiguous labels, shifting stock,
or an agent that proposes the same wrong action in every case. The
[contract](../clarify.md) requires explicit coverage and keeps approval
separate. An independent policy is important even when agreement is perfect.
If producing the candidates or writing that policy costs more than resolving
the ambiguity directly, this use case may be a poor fit.

## Reproduce locally

Use the branch wheel and run from the repository root.

```sh
python -m pytest -q tests/python/test_clarify.py
python -m bench.clarify --out /tmp/weave-clarify
python -m bench.clarify_reuse --out /tmp/weave-clarify/reuse.json
diff -ru bench/results/clarify /tmp/weave-clarify
```

No model account, retrieval service or BFCL installation is required.
