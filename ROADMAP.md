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
3. **Measure failures during fan-out.** Extend the [real service runs](docs/benchmarks.md)
   with [#52](https://github.com/AtharvRaotole/weave/issues/52). Check that one slow or failed branch
   leaves other results usable and record how many requests actually ran.

## Good first issues

Have a real example? [Share a workflow](https://github.com/AtharvRaotole/weave/issues/new?template=workflow.yml)
with synthetic data. For the Anthropic adapter, see [PR #69](https://github.com/AtharvRaotole/weave/pull/69)
before starting work on #46. Other open issues include

- [#40](https://github.com/AtharvRaotole/weave/issues/40) — make `weave-mcp`'s script tool echo a final bare expression as `WeaveTool` does (`python/weave/agent_tool.py::echo_last_expression`).
- [#41](https://github.com/AtharvRaotole/weave/issues/41) — `docs/language.html`: a table of every static error message with an example and its fix.
- [#42](https://github.com/AtharvRaotole/weave/issues/42) — `bench/v4/charts.py`: per-trial scatter of tokens against backend calls.
- [#43](https://github.com/AtharvRaotole/weave/issues/43) — `bench/v4`: add a `dedupe_writes` family where the same update appears twice in the input, so it tests idempotent writes.
- [#44](https://github.com/AtharvRaotole/weave/issues/44) — official CPython 3.14 wheels (`help wanted`).

Shipped since this list was first written, so they are no longer open tasks: `key=` on `sorted` / `min` / `max` (including `key=lambda p: p[1]`), and nested `for` / `if` in comprehensions.

## Not planned

- General Python (imports, classes, nested or recursive `def`). Top-level helpers already exist. The restricted language is what makes the static check, the effect
  rules and exact replay possible.
