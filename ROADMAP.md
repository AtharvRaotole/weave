# Roadmap

Ordered by what the benchmark says matters. Items marked **good first issue** are self-contained, with a clear test;
they are also filed under the [`good first issue`](https://github.com/AtharvRaotole/weave/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22)
label.

## Measured weaknesses

1. **Measure the write-loop improvement.** The runtime now pipelines loops and checks overlapping
   [read and write footprints](crates/weave/tests/footprint_order.rs). Repeat the historical
   `triage` comparison ([paper §5.3](docs/paper/weave.md)) against the current runtime and native calls.
   Report elapsed time, wrong results and replay mismatches separately.
2. **More providers.** Run the pre-registered `confirm` recipe on Anthropic, Gemini (paid tier) and an open-weights
   model. The adapters exist in `bench/v4/providers.py`.
3. **Validate failures during real service calls.** The [offline comparison](docs/benchmarks.md#twelve-lookups-with-one-slow-result-and-one-failure)
   found that both parallel paths preserved all 11 successful results. Repeat
   with a controlled service and record which requests actually ran.

## Good first issues

Have a real example? [Share a workflow](https://github.com/AtharvRaotole/weave/issues/new?template=workflow.yml)
with synthetic data.

Shipped on `main` (no longer open tasks):

- `key=` on `sorted` / `min` / `max` (including `key=lambda p: p[1]`), and nested `for` / `if` in comprehensions
- Anthropic Messages adapter (`anthropic_tool()` / `handle_anthropic`), including structured tool results and content-block validation

## Not planned

- General Python (imports, classes, nested or recursive `def`). Top-level helpers already exist. The restricted language is what makes the static check, the effect
  rules and exact replay possible.
