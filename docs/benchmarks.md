# Benchmarks

## Current results: weave-lang 1.5.2

These are the current published results. They are live Azure AI Foundry runs of
installed `weave-lang` 1.5.2, commit `0b9abe3`. Models are
`gpt-4.1-2025-04-14` (deployment `gpt-4.1`) and `gpt-5.4-mini-2026-03-17`
(deployment `gpt-5.4-mini`). BFCL Weave arms used
`compact,learned,trace,typecheck,gatechoice,errkey,recover_v3`. Pass counts
below were recounted from the committed `rows.jsonl` files. Confidence
intervals are task-clustered bootstrap intervals with 10,000 resamples and
seed 2026. McNemar p-values are exact and two-sided.

| Workload | Weave | Native | Difference |
| --- | ---: | ---: | --- |
| Fan-out confirm9, GPT-4.1 and GPT-5.4 mini (40 trials) | 39/40 | 30/40 | GPT-4.1 20/20 vs 13/20; GPT-5.4 mini 19/20 vs 17/20 |
| Round 9 BFCL base, GPT-4.1, `@mtb60r9` (60 trials) | 47/60 | 33/60 | +23.3 pp, 95% CI +11.7 to +36.7, McNemar p = 0.0013 |
| Round 9 BFCL base, GPT-5.4 mini, `@mtb60r9` (60 trials) | 37/60 | 24/60 | +21.7 pp, 95% CI +8.3 to +35.0, McNemar p = 0.0044 |
| Round 15 long context, `@lc100r15` (200 trials, seeds 2026 and 2027) | 117/200 | 89/200 | +14.0 pp, 95% CI +4.5 to +23.5, McNemar p = 0.0008 |
| Round 16 confirmation (326 trials, seeds 2026 and 2027) | 118/326 | 91/326 | +8.3 pp, 95% CI +1.8 to +15.0, McNemar p = 0.0067 |
| Enterprise harness (53 cases, no model) | 28 / 8 / 10 / 7 | | caught statically / caught at runtime / not caught or host / safe path |

The BFCL rows above compare the Weave arm, which carries the `recover_v3`
recovery prompt in its `run_weave` tool description, with native function
calling on BFCL's default prompt. That comparison favors Weave, so it does not
show that Weave itself passes more BFCL tasks. The ablation below gives native
function calling the same prompt.

By category, round 16 against native with the default prompt is `long_context`
36/78 vs 20/78, `miss_param` 47/114 vs 42/114, and `miss_func` 35/134 vs 29/134.
Two provider errors occurred, both on `multi_turn_miss_func_13` in the Weave
arm, and both are counted as failures. Raw rows, traces, and the analysis
script are in `bench/results/v152/`. The enterprise run used the installed
1.5.2 wheel and is recorded in `eval/enterprise/results/released-1.5.2/`.

### BFCL with the same recovery prompt on native function calling

The native arm was rerun with the exact `recover_v3` text inserted once as a
system message at the start of the conversation. Everything else matched the
published runs: the same endpoint, models, settings, frozen task subsets and
seeds. Only the native arm was rerun; the published Weave rows are reused. The
harness flags are `--native-recover-v3` and `--capture-requests`. The captured
requests were used to check that every native request carried the prompt, and
they are not committed because they repeat the full conversation on every
call. The plan was written before the runs and is in
`bench/results/v152/ablation-native-recover/prereg.md`. Round 16 was added
after the round 15 and round 9 results were read.

| Round | Weave | Native | Native with the prompt | Weave minus native with the prompt |
| --- | ---: | ---: | ---: | --- |
| Round 9 BFCL base, GPT-4.1 (60 trials) | 47/60 | 33/60 | 42/60 | +8.3 pp, 95% CI -3.3 to +20.0, McNemar p = 0.2668 |
| Round 9 BFCL base, GPT-5.4 mini (60 trials) | 37/60 | 24/60 | 40/60 | -5.0 pp, 95% CI -16.7 to +5.0, McNemar p = 0.5488 |
| Round 15 long context (200 trials) | 117/200 | 89/200 | 114/200 | +1.5 pp, 95% CI -6.5 to +9.5, McNemar p = 0.7754 |
| Round 16 confirmation (326 trials) | 118/326 | 91/326 | 136/326 | -5.5 pp, 95% CI -11.3 to +0.3, McNemar p = 0.0444 |
| Round 16 `long_context` (78 trials) | 36/78 | 20/78 | 33/78 | +3.8 pp, 95% CI -5.1 to +14.1, McNemar p = 0.6072 |
| Round 16 `miss_param` (114 trials) | 47/114 | 42/114 | 53/114 | -5.3 pp, 95% CI -13.2 to +2.6, McNemar p = 0.2379 |
| Round 16 `miss_func` (134 trials) | 35/134 | 29/134 | 50/134 | -11.2 pp, 95% CI -21.6 to -0.7, McNemar p = 0.0237 |

With the same prompt, native function calling matches Weave on BFCL accuracy
in rounds 9 and 15, and it is ahead on round 16. The round 16 difference is
borderline: McNemar gives p = 0.0444, while the task-clustered 95% CI still
crosses zero. Most of it comes from the missing-function tasks. The prompt
alone raises native by 12.5 pp on round 15, 15.0 pp on round 9 GPT-4.1,
26.7 pp on round 9 GPT-5.4 mini and 13.8 pp on round 16.

| Round | Tokens, Weave / native with the prompt | Cost, Weave / native with the prompt |
| --- | ---: | ---: |
| Round 9 BFCL base, GPT-4.1 | 0.896x | 0.986x |
| Round 9 BFCL base, GPT-5.4 mini | 0.883x | 1.125x |
| Round 15 long context | 0.371x | 0.471x |
| Round 16 confirmation | 0.653x | 0.840x |
| Round 16 `long_context` | 0.428x | 0.569x |

On BFCL, Weave's benefit is efficiency on long conversations. On round 15 it
matches native with the prompt on accuracy while using 0.37x the tokens and
0.47x the cost. On the round 16 long-context tasks it uses 0.43x the tokens.
On the shorter round 9 tasks, token and cost use is close to native.

The fan-out confirm9 result and the 53-case enterprise evaluation did not use
this prompt, and they are unchanged. Full tables, rows and the analysis script
are in `bench/results/v152/ablation-native-recover/`. The ablation cost
$8.95 at list price, and no trial was skipped for budget.

## History

### Later rerun on weave-lang 1.4.1 (Azure GPT-5.4 mini)

The round 9 GPT-5.4 mini set and the round 16 confirmation set were rerun live with
`weave-lang` 1.4.1 (commit `4cc0137`, Weave config `recover_v2`), with zero skipped
trials. Details and raw rows: [`research/round16-v141-results.md`](research/round16-v141-results.md),
`bench/results/v141-live/`.

| Workload | Weave | Native | Difference |
| --- | ---: | ---: | --- |
| Round 9 BFCL base, GPT-5.4 mini (60 trials) | 25/60 | 25/60 | 0.0 pp, 95% CI -13.3 to +13.3; 15.4% fewer tokens |
| Round 16 confirmation (326 trials per arm) | 113/326 | 89/326 | +7.4 pp, task-resampled 95% CI +1.5 to +13.2 pp, McNemar p = 0.008; 15.2% fewer tokens |

The round 16 gain is significant but still below the preregistered +10.0 pp bar. The
earlier November runs below are unchanged: round 9 GPT-5.4 mini 18/60 vs 27/60, and
round 16 104/326 vs 92/326.

## Run the local benchmarks

From a checkout with Weave installed, run the held-out scripted tasks and
then the local subset of the real-services suite.

```sh
python -m bench.v4.run --mock --suite held_out --repeats 1 --latency-ms 0
python -m bench.v4.run --mock --local-only --suite real --repeats 1 --latency-ms 0
```

The second command uses temporary SQLite databases, Git repositories, files
and a loopback HTTP server. It lists the PyPI tasks it excludes and records
`task_subset`, `excluded_tasks` and `pypi_enabled` in the result files.
Report it as a subset. Scripted trials check execution and grading. They
cannot measure model accuracy, inference latency or token savings.

For a full suite that queries public PyPI, remove `--local-only` and set
`WEAVE_BENCH_NET=1` for that command only. Without this opt-in, selecting a
PyPI task stops the run before any trials start. Using a live model separately
requires both `WEAVE_BENCH_LIVE=1` and `--allow-live` and can incur charges.

## Twelve lookups with one slow result and one failure

The first stock lookup takes three seconds. A different lookup raises a
tool error. Should a script still count the other stock? In all 15 local
trials the answer was `3065,1`, including the slow result and skipping
exactly one failure. [View all 15 trials](research/slow-failure.csv).

| Scripted path | Correct | Median wall time | Peak simultaneous lookups | Finished before slow result |
| --- | ---: | ---: | ---: | ---: |
| Weave | 5/5 | 3.006 s | 12 | 11 |
| Native parallel calls | 5/5 | 3.005 s | 12 | 11 |
| Weave with loop pipelining off | 5/5 | 3.523 s | 1 | 0 |

The two parallel paths were effectively tied. The slow success determined
when either could return the final sum. A finished lookup here includes
the branch that reported a failure. Each trial made 13 calls, one category
listing and 12 stock lookups. The grader requires each requested SKU once,
the correct failure, and the right answer. A guessed total fails.

Run the same comparison with a wheel built from the checkout.

```sh
python -m bench.v4.run --mock --suite fanout_dev --latency-ms 0 \
  --workers 1 --repeats 5 --modes weave,native,weave_nopipe
```

The fixture schedules 3000 ms for the first SKU and 40 ms for each other
lookup, including the discontinued SKU. Zero disables extra random delay.
Each path gets a cap of 12 concurrent calls. Only one trial runs at a time.
Weave uses `try/except ToolError` inside the loop. The native agent collects
parallel results and skips the error. Inspect `fanout` in `rows.jsonl` for
per-trial counts.

These are repeated runs of one synthetic input on Apple Silicon with
CPython 3.12.14 at [ca426e8](https://github.com/AtharvRaotole/weave/commit/ca426e8bee185073b0d9f94b01d44a6bdd2be7ed),
manifest `761582bd0265ff86`. They measure scheduling and error handling.
They give no estimate of model reliability or external service latency.

## Duplicate notifications

Suppose a queue contains four requests. Two ask to send the same message
to the same customer. The agent should send three messages. A fourth send
fails the task even if the final answer says “3”.

With a wheel built from this checkout, run the development suite offline.

```sh
python -m bench.v4.run --mock --suite write_dev --repeats 1 --latency-ms 0
python bench/v4/tests/test_v4.py Suites.test_duplicate_send_fails_even_with_the_right_answer
```

`write_dev` has batches of 4, 8 and 16 requests. Both scripted agents see
the same input and use the existing simulated `send_message` tool. The
task defines a distinct request by **customer and text together**. A second
text for one recipient and the same text for another recipient both count.
Real applications need their own definition of intent.

The first command exercises the correct solutions. The test adds an extra
send in each mode and checks `answer_ok=true`, `state_ok=false` and
`duplicate_writes=1`. This tests the grader. It measures neither model
quality nor provider delivery. This suite is separate from the frozen
evaluation sets below.

## Round 16: fresh confirmation of round 15 (Azure, 2026-11-28)

Pre-registered in [`research/round16-preregistration.md`](research/round16-preregistration.md).
Same model, endpoint, and Weave config as round 15
(`compact,learned,trace,typecheck,gatechoice,errkey,recover`), on **163 fresh
(category, id) pairs** never run live before (39 long-context, 57 miss_param,
67 miss_func) × 2 repeats. Details: [`research/round16-results.md`](research/round16-results.md).

| group | pairs | pass W / N | Δ pass rate [95% CI] | tokens W / N (ratio) |
| --- | ---: | ---: | --- | --- |
| Primary (all 163 fresh) | 326 | 104 / 92 | **+0.037 [−0.025, +0.098]** | ~22% fewer for Weave (CI excludes 0) |
| Fresh long-context only | 78 | 26 / 21 | +0.064 [−0.038, +0.167] | — |
| Fresh miss_func (descriptive) | 134 | 41 / 28 | +0.097 [+0.022, +0.179] | — |
| Fresh miss_param (descriptive) | 114 | 37 / 43 | −0.053 [−0.184, +0.070] | — |

**Result:** The pre-registered headline rule required a primary difference of at
least +0.10 whose CI excludes 0. **Not met.** By that rule, **round 15 is not
confirmed**. Weave still used about **22% fewer tokens**. Wall times are
unreliable (stalls). **The round 9 GPT-5.4 mini loss stands** (18/60 vs 27/60).
Spend for rounds 15+16: $14.81 of the $25 cap.

### Harness and prompt notes from the committed Round 15 and Round 16 traces

These notes come from the saved traces. Their effect on the reported scores has
**not** been measured with a new live run. Historical result files are unchanged.

- Empty turns (the model answered with text and no tool call, which BFCL grades
  as a failure): Round 15 Weave **21** vs native **11** of 200; Round 16 Weave
  **98** vs native **84** of 326. In Round 16 the excess was concentrated in
  miss_param (**29 vs 15**).
- The Round 15 `recover` sentences, including “Never make up credentials or
  placeholders.”, were added only to Weave’s `run_weave` description
  (`bench/bfcl/weave_arm.py`). In five Weave-empty / native-pass traces the
  model refused a user-provided BFCL token: `multi_turn_long_context_192`
  (Round 16 long-context repeat 0), `multi_turn_miss_param_192` (Round 16
  miss_param repeats 0 and 1), `multi_turn_miss_func_192` (Round 16 miss_func
  repeat 0), and `multi_turn_long_context_186` (Round 15 long-context
  repeat 1). The preregistered `recover` option remains unchanged for
  reproducibility; a separately named `recover_v2` option is now available for
  a future preregistered round (avoiding the false-positive credential refusal
  trigger, instructing the model to ask rather than guess missing required
  parameters, and instructing it to call tools on new turns rather than
  answering only from an earlier turn’s summary). Its effect has not been
  measured in a live run.
- In several Weave-empty / native-pass traces the model answered a later turn
  from earlier tool results without calling a tool. Examples:
  `multi_turn_miss_param_21`, `_24`, `_105`, `_116`, `_119` and Round 15
  `multi_turn_long_context_108`, `_135`.
- Until this checkout, the Weave arm ended a text-reply turn without appending
  that assistant message to the chat history, and on `miss_func` holdout turns
  (whose dataset turn is empty) it did not inject BFCL’s
  `DEFAULT_USER_PROMPT_FOR_ADDITIONAL_FUNCTION_FC` user prompt (and dropped
  native tools in `hybrid` mode). BFCL’s native handler keeps text replies and
  injects that prompt on holdout turns. The harness now matches the native loop
  on both, without mutating the caller’s `entry["function"]` list. Those fixes
  apply to future runs only.

## Round 15: BFCL held-out long context (Azure, 2026-11-27–28)

Pre-registered in [`research/round15-preregistration.md`](research/round15-preregistration.md).
Model `gpt-5.4-mini-2026-03-17` (effort none) on Azure. Weave = round 11 config
plus `error_key="error"` and two `run_weave` recovery sentences. Primary set:
100 `multi_turn_long_context` ids × 2 repeats. Details:
[`research/round15-results.md`](research/round15-results.md).

| group | pairs | pass W / N | Δ pass rate [95% CI] | notes |
| --- | ---: | ---: | --- | --- |
| Primary `lc100r15` | 200 | **103 / 83** | **+0.100 [+0.005, +0.200]** | Headline rule met on the letter, barely |
| Contaminated secondary `mtb60r9` | 120 | 54 / 49 | +0.042 [−0.058, +0.142] | Same 60 base ids as round 9; **not** evidence the round 9 loss is gone |
| Live A/B (`live-v2`) | 72 | 69 / 69 | 0.000 | Too easy to separate the arms |

**Result:** Point estimate exactly +10.0 pp; CI lower bound +0.5 pp. McNemar on
repeat 0 is p = 0.058 (not significant alone). Failure mix: Weave gained from
fewer state mismatches (49 vs 80) but had **more empty-turn failures** (21 vs
11). **Round 9's GPT-5.4 mini loss (18/60 vs 27/60) still stands** — the
contaminated secondary tied at 26/60 vs 26/60 on repeat 0 and was used to design
fixes. Treat wall times as unreliable (many HTTP 429s). Spend: $8.76.
**Round 16 did not confirm this headline.**

## Round 11: fresh confirmation of the write gate on BFCL (Azure, 2026-11-17)

Pre-registered in Addendum 11. Weave = W3 + `write_gate="choice"` against BFCL's native handler, on 63 scenario ids
never run live in any round, in the base, miss_param and miss_func categories. It ran on Azure deployments of
`gpt-4.1-2025-04-14` and `gpt-5.4-mini-2026-03-17` (same endpoint and settings for both arms). Details:
[paper §5.19](paper/weave.md).

| group | pairs | pass W / N | Δ pass rate [95% CI] | W-only / N-only (p) | Δ calls | token ratio [CI] | $ ratio [CI] | $ W / N | gate pauses |
|---|---|---|---|---|---|---|---|---|---|
| fresh GPT-5.4 mini, base | 63 | 31 / 26 | +0.079 [-0.063, +0.222] | 14 / 9 (0.40) | -1.27 | 0.76 [0.70, 0.82] | 0.94 [0.89, 0.99] | 0.425 / 0.451 | 6 |
| fresh GPT-5.4 mini, pooled | 189 | 67 / 59 | +0.042 [-0.037, +0.122] | 35 / 27 (0.37) | -1.21 | 0.78 [0.74, 0.81] | 0.94 [0.91, 0.98] | 1.480 / 1.560 | 18 |
| fresh both models, pooled | 378 | 159 / 140 | +0.050 [+0.000, +0.103] | 59 / 40 (0.07) | -1.36 | 0.77 [0.75, 0.80] | 0.91 [0.89, 0.94] | 6.296 / 6.729 | 35 |
| fresh GPT-5.4 mini, miss_func | 63 | 15 / 15 | +0.000 [-0.111, +0.111] | 7 / 7 (1.00) | -1.16 | 0.79 [0.73, 0.85] | 0.95 [0.89, 1.00] | 0.563 / 0.592 | 7 |
| fresh GPT-5.4 mini, miss_param | 63 | 21 / 18 | +0.048 [-0.111, +0.206] | 14 / 11 (0.69) | -1.21 | 0.78 [0.73, 0.84] | 0.94 [0.88, 1.01] | 0.492 / 0.518 | 5 |
| fresh GPT-4.1, base | 63 | 39 / 34 | +0.079 [+0.000, +0.159] | 6 / 1 (0.12) | -1.49 | 0.77 [0.71, 0.83] | 0.89 [0.82, 1.00] | 1.571 / 1.491 | 5 |
| fresh GPT-4.1, pooled | 189 | 92 / 81 | +0.058 [-0.005, +0.122] | 24 / 13 (0.10) | -1.51 | 0.77 [0.73, 0.80] | 0.89 [0.85, 0.93] | 4.816 / 5.168 | 17 |
| fresh GPT-4.1, miss_param | 63 | 25 / 22 | +0.048 [-0.063, +0.159] | 8 / 5 (0.58) | -1.48 | 0.77 [0.71, 0.82] | 0.88 [0.83, 0.95] | 1.494 / 1.693 | 6 |
| fresh GPT-4.1, miss_func | 63 | 28 / 25 | +0.048 [-0.079, +0.175] | 10 / 7 (0.63) | -1.56 | 0.76 [0.70, 0.83] | 0.88 [0.82, 0.94] | 1.751 / 1.984 | 6 |

**Result:** Weave passed more tasks for both models in every category (one tie) at 0.89–0.94× the cost. Pooled
159/378 vs 140/378, p = 0.07, which is not significant. **Losses that still stand:** round 9 GPT-5.4 mini on BFCL
base (18/60 vs 27/60, no gate), and round 10 GPT-4.1 on miss_param (5/20 vs 7/20 including the completion pairs).
Spend $13.54.

## Round 10: the write gate on BFCL miss_param / miss_func (2026-11-16)

Pre-registered in Addendum 10. Weave = round 9's W3 + `write_gate="choice"`. These categories had not been run in any
earlier round; the scenario ids were never used for training or tuning. A provider credit outage cut the mini runs
short (105 of 120 pairs complete); GPT-4.1 has 16 of 20 pairs (budget). Details: [paper §5.18](paper/weave.md).

| model, category | pairs | pass W / N | Δ pass rate [95% CI] | W-only / N-only (p) | Δ model calls [CI] | Δ wall s [CI] | token ratio [CI] | $ ratio [CI] | $ W / N | gate pauses |
|---|---|---|---|---|---|---|---|---|---|---|
| GPT-5.4 mini, miss_func | 50 | 15 / 12 | +0.060 [-0.060, +0.180] | 6 / 3 (0.51) | -1.12 [-1.980, -0.300] | -0.23 [-0.975, +0.519] | 0.80 [0.73, 0.88] | 0.98 [0.93, 1.03] | 0.437 / 0.444 | 5 |
| GPT-5.4 mini, pooled | 105 | 30 / 24 | +0.057 [-0.029, +0.133] | 13 / 7 (0.26) | -1.21 [-1.781, -0.676] | -0.63 [-1.182, -0.088] | 0.80 [0.75, 0.84] | 1.02 [0.98, 1.06] | 0.829 / 0.825 | 11 |
| GPT-4.1, miss_param | 16 | 3 / 5 | -0.125 [-0.312, +0.000] | 0 / 2 (0.50) | -2.00 [-3.688, -0.812] | -2.02 [-4.015, -0.470] | 0.78 [0.70, 0.87] | 1.00 [0.88, 1.14] | 0.456 / 0.476 | 3 |
| GPT-5.4 mini, miss_param | 55 | 15 / 12 | +0.055 [-0.073, +0.182] | 7 / 4 (0.55) | -1.29 [-2.145, -0.636] | -0.99 [-1.830, -0.291] | 0.80 [0.74, 0.85] | 1.05 [0.99, 1.12] | 0.392 / 0.381 | 6 |

**Result:** GPT-5.4 mini +6 tasks pooled (not significant, no-harm met), at equal cost (1.02×: 20 % fewer tokens,
offset by a lower cache share and more output). **GPT-4.1: 3/16 vs 5/16** (not significant). Spend $3.85.

## Round 9: cheaper on BFCL, a success loss with GPT-5.4 mini, fan-out reconfirmed (2026-11-16)

Pre-registered in Addendum 9 (`mtb60r9`, hash `dd3384a5132d2183`: 60 fresh seeded tasks disjoint from the 140 train
tasks used for tuning and from round 8; `confirm9`, hash `a7ef5eb5aac5cd26`). Weave config: compact description,
result types learned from train executions, call trace, checked arguments; `prompt_cache_key` in both arms. Details,
dev ablations and failure analysis: [paper §5.17](paper/weave.md), [round 9 notes](research/round9-notes.md).

| model | pass W / N | Δ pass rate [95 % CI] | W-only / N-only (McNemar p) | Δ model calls [95 % CI] | token ratio [95 % CI] | $ ratio [95 % CI] | $ W / N |
|---|---|---|---|---|---|---|---|
| GPT-4.1 | 38/60 / 35/60 | +0.050 [−0.067, +0.150] | 7 / 4 (0.55) | −1.30 [−1.97, −0.67] | 0.76 [0.70, 0.82] | **0.85 [0.79, 0.91]** | 1.434 / 1.673 |
| GPT-5.4 mini (effort none) | 18/60 / 27/60 | **−0.150 [−0.283, −0.017]** | 4 / 13 (0.05) | −1.43 | 0.74 | **0.88 [0.82, 0.95]** | 0.365 / 0.407 |
| pooled | 56/120 / 62/120 | −0.050 [−0.142, +0.033] | 11 / 17 (0.34) | −1.37 [−1.82, −0.92] | 0.75 [0.71, 0.79] | **0.86 [0.82, 0.91]** | 1.798 / 2.081 |

**Loss:** GPT-5.4 mini (effort none) passed 18/60 with Weave against 27/60 native (Δ −0.150 [−0.283, −0.017]); pooled
no-harm fails. Traces show batched writes made on a wrong assumption and steps skipped after errors. **Wins:** cheaper
for both models (0.85× and 0.88×), ~25 % fewer tokens, 1.3–1.4 fewer model calls per task.

![BFCL multi_turn_base, round 9](../assets/benchmark-v12-bfcl.png)

Fan-out reconfirm on real SQLite, git, files, HTTP and PyPI (10 tasks × 2 repeats):

| model | mode | pass | mean wall s | mean tokens | Δ wall s vs native [95 % CI] | token ratio vs native [CI] | $ ratio vs native [CI] | $ total |
|---|---|---|---|---|---|---|---|---|
| GPT-4.1 | weave_compact | 20/20 | 2.06 | 1,596 | −2.25 [−3.09, −1.43] | 0.38 [0.29, 0.49] | 0.45 [0.34, 0.59] | 0.079 |
| GPT-4.1 | weave | 20/20 | 2.06 | 2,242 | −2.25 [−3.06, −1.46] | 0.53 [0.41, 0.69] | 0.59 [0.44, 0.78] | 0.103 |
| GPT-4.1 | native | 14/20 | 4.32 | 4,575 | | | | 0.190 |
| GPT-5.4 mini (low) | weave_compact | 20/20 | 2.68 | 2,589 | −1.57 [−2.69, −0.52] | 0.52 [0.35, 0.75] | 0.50 [0.36, 0.67] | 0.049 |
| GPT-5.4 mini (low) | weave | 20/20 | 2.32 | 2,576 | −1.93 [−2.91, −1.00] | 0.55 [0.42, 0.73] | 0.53 [0.42, 0.67] | 0.050 |
| GPT-5.4 mini (low) | native | 13/20 | 4.25 | 5,028 | | | | 0.100 |

Spend: $10.52 and 15.44M tokens for the round (dev $6.07). Reproduce: `python bench/bfcl/report.py --round9`,
`python bench/v4/report_r9.py`.

## Round 8: BFCL v4 multi-turn (2026-11-15)

Pre-registered in Addendum 8 (`mtb40`, hash `3ab8f2865c012424`; 40 seeded `multi_turn_base` tasks disjoint from 6 dev
tasks, 1 repeat). BFCL's tasks, backends and grader are unchanged; the native arm is BFCL's `OpenAICompletionsHandler`.
Harness: [`bench/bfcl/`](../bench/bfcl/). Three GPT-4.1 trials were skipped by the $ guard; 38 GPT-4.1 pairs remain.

| model | pairs | pass W / N (McNemar p) | Δ pass rate [95 % CI] | model calls W / N | Δ model calls [95 % CI] | Δ wall s [95 % CI] | token ratio [95 % CI] | $ ratio [95 % CI] | $ W / N |
|---|---|---|---|---|---|---|---|---|---|
| GPT-4.1 (t = 0.001) | 38 | 19/38 / 18/38 (1.00) | +0.026 [−0.105, +0.158] | 8.68 / 9.26 | −0.58 [−1.18, +0.00] | +0.49 [−0.07, +1.09] | **1.24 [1.15, 1.33]** | **1.53 [1.36, 1.71]** | 1.60 / 1.06 |
| GPT-5.4 mini (effort none) | 40 | 20/40 / 17/40 (0.45) | +0.075 [−0.050, +0.200] | 8.43 / 9.03 | −0.60 [−1.20, +0.07] | −0.02 [−0.56, +0.54] | **1.20 [1.10, 1.31]** | **1.21 [1.11, 1.33]** | 0.44 / 0.35 |
| pooled | 78 | 39/78 / 35/78 (0.42) | +0.051 [−0.038, +0.154] | 8.55 / 9.14 | **−0.59 [−1.03, −0.15]** | +0.23 [−0.17, +0.63] | **1.22 [1.15, 1.29]** | **1.36 [1.26, 1.47]** | 2.03 / 1.40 |

**Losses:** Weave used 1.22× the tokens and cost 1.36× pooled (1.53× with GPT-4.1, where prompt caching hit less
often). GPT-4.1's no-harm CI lower bound (−0.105) misses the pre-registered −0.10. **Wins:** −0.59 model calls per task
pooled. Success: equal within noise (every point estimate favours Weave). Spend: $4.15 and 5.69M tokens for the round.

![BFCL multi_turn_base](../assets/benchmark-v11-bfcl.png)

## Round 7: a larger tau-bench retail rerun (2026-11-12)

Pre-registered in Addendum 7 (`retail_test12r7`, hash `7aba309eb345598b`; 12 test tasks disjoint from rounds 5 and 6,
1 repeat, both arms `parallel_tool_calls: true`). The Weave arm is round 6's with return shapes cached. No dev runs.

| model | pass W / N | Δ agent calls [95% CI] | Δ wall s [95% CI] | token ratio [95% CI] | $ ratio [95% CI] | $ W / N |
|---|---|---|---|---|---|---|
| GPT-4.1 (temp 0) | 9/12 / 7/12 | −1.58 [−3.83, +0.58] | +2.13 [−1.25, +5.40] | 1.06 [0.87, 1.29] | 1.05 [0.89, 1.24] | 0.85 / 0.80 |
| GPT-5.4 mini (low) | 8/12 / 7/12 | −0.42 [−2.17, +1.58] | +2.32 [−2.56, +8.11] | 1.15 [0.98, 1.36] | 1.11 [0.92, 1.34] | 0.37 / 0.33 |
| pooled | 17/24 / 14/24 | −1.00 [−2.42, +0.46] | +2.22 [−0.75, +5.55] | 1.10 [0.97, 1.26] | 1.08 [0.95, 1.23] | 1.22 / 1.13 |

No difference is significant. Host time (wall minus metered model time): Weave minus native is −0.02 s pooled, so the
round-6 overhead is gone. Spend: 3.44M tokens, $2.35 at list prices; about 17.7M tokens over all rounds.

## Round 6: tau-bench retail on fresh tasks (2026-11-10)

Pre-registered in Addendum 6 (`retail_test10r6`, hash `5d4fdabdbbd74701`; 10 test tasks, 1 repeat, both arms
`parallel_tool_calls: true`; Weave arm `conversational=True`, `persist_variables=True`, sampled return shapes).
Everything was tuned on the train split only (dev runs A–C, 1.01M tokens).

| model | pass W / N | agent calls W / N | Δ agent calls [95% CI] | Δ wall s [95% CI] | token ratio [95% CI] |
|---|---|---|---|---|---|
| GPT-4.1 (temp 0) | 6/10 / 7/10 | 10.6 / 15.0 | −4.40 [−7.50, −1.50] | −0.60 [−6.33, +5.13] | 0.78 [0.60, 1.02] |
| GPT-5.4 mini (low) | 8/10 / 6/10 | 12.8 / 13.3 | −0.50 [−2.20, +1.30] | **+4.76 [+0.47, +9.52]** | 1.11 [0.95, 1.32] |
| pooled | 14/20 / 13/20 | 11.7 / 14.2 | −2.45 [−4.45, −0.50] | +2.08 [−1.73, +6.05] | 0.93 [0.78, 1.11] |

Weave script errors per trial: GPT-4.1 0.20 (3.43 in round 5), GPT-5.4 mini 0.30 (0.29). The mini wall-time loss
includes about 2.2 s per trial of return-shape sampling in our adapter, since cached. Airline was not run.
Spend: 3.90M tokens, under the 5.0M cap; about 14.3M over all rounds.

## Round 5: tau-bench retail and equal settings (2026-11-10)

Pre-registered in Addendum 5. tau-bench retail (`retail_test7`, hash `eaf9d60846f82626`; 7 test tasks, 1 repeat):

| model | pass W / N | agent calls W / N | Δ wall s [95% CI] | token ratio [95% CI] |
|---|---|---|---|---|
| GPT-4.1 (temp 0) | 4/7 / 3/7 | 17.1 / 17.1 | +2.97 [+0.26, +5.77] | 1.19 [0.90, 1.55] |
| GPT-5.4 mini (low) | 2/7 / 4/7 | 12.9 / 15.1 | −3.35 [−11.40, +4.52] | 0.98 [0.63, 1.45] |

`confirm5` ablation (hash `28f7774434ab8d21`). With `parallel_tool_calls` on in both arms, Weave against native:
GPT-4.1 10/10 vs 6/10, Δ wall −1.76 [−2.96, −0.46], tokens 0.59 [0.42, 0.83]; GPT-5.4 mini 10/10 vs 8/10, −4.63
[−7.96, −2.30], 0.45 [0.36, 0.58]. Native with parallel calls off: 2/10 and 3/10, at the 16-turn cap. All four
combinations are in `docs/paper/results-tables.md`.

Spend: 3.78M tokens, over the 2.5M round budget; about 10.4M over all rounds.

## Round 4: one script per turn (2026-11-10)

Pre-registered in Addendum 4 (`confirm4`, hash `c3ae4a6c9fe95a31`: the `real` recipe with seeds + 200 plus two
`git_review` tasks). The Weave arm sends `parallel_tool_calls: false` (`WeaveTool.request_options`); native unchanged.

| model | pass W / N | turns W / N | Δ wall s [95% CI] | token ratio [95% CI] | git_review pass W / N |
|---|---|---|---|---|---|
| GPT-5.4 mini (low) | 30/30 / 25/30 | 2.10 / 3.40 | −3.83 [−5.98, −1.74] | 0.54 [0.41, 0.72] | 12/12 / 8/12 |
| GPT-4.1 (temp 0) | 30/30 / 18/30 | 2.00 / 3.40 | −2.50 [−3.36, −1.64] | 0.51 [0.40, 0.66] | 12/12 / 9/12 |

No trial ended `incomplete`. GPT-5.4 mini's `pypi_major` was slower with Weave (4.98 vs 4.07 s). Gemini (HTTP 429)
and GLM (timeout) failed their smoke requests and were not run. Diagnosis: `bench/results/v7/diag-turn1/NOTES.md`;
full tables: `docs/paper/results-tables.md`.

## Round 3: the Python models write (2026-11-10)

Pre-registered in Addendum 3 of [the pre-registration](paper/preregistration.md) (commit `915488e`), before any run
on `confirm3` or `real2`. Discussion in Section 5.11 of the [paper](paper/weave.md); tables in
[results-tables.md](paper/results-tables.md), including every static-check failure by message (S1). Rows are in
`bench/results/v6/`.

![Real services before and after Python sugar](../assets/benchmark-v6-real.png)

- `confirm3` and `real2` (in `bench/v4/tasks.py` and `bench/v4/real.py`) are the round-2 recipes with fresh seeds.
- Provider errors count as failures. Two GPT-4.1 Weave trials on `real2` stopped at `max_output_tokens` on the
  first turn; the harness records 0 tokens for such a trial although the provider bills its output.

## Round 2: footprints, echo, real services (2026-11-10)

Pre-registered in Addendum 2 of [the pre-registration](paper/preregistration.md) (commit `a887e3a`), before any run
on `confirm2` or `real`. The full tables are in [results-tables.md](paper/results-tables.md), and the discussion is
in Section 5.10 of the [paper](paper/weave.md). Rows are in `bench/results/v5/`.

![Footprints](../assets/benchmark-v5-footprints.png)

![Real services](../assets/benchmark-v5-real.png)

- `bench/v4/real.py` is the real-services backend. Each trial gets a fresh SQLite database, a git repository with real
  commits, JSON files on disk, an `http.server` on 127.0.0.1, and live calls to `pypi.org`. There is no injected
  latency, and grading reads the real end state.
- The `weave_nofp` arm runs the same engine without footprint declarations.
- `--min-interval-s` paces requests for free tiers. Pacing time is recorded in `retry_wait_s`.

## Benchmark v4: pre-registered, held-out (2026-11-10)

The paper is [docs/paper/weave.md](paper/weave.md) ([PDF](paper/weave.pdf)). The pre-registration is
[docs/paper/preregistration.md](paper/preregistration.md), committed at `8dae373` before any held-out trial. Every
table is generated in [docs/paper/results-tables.md](paper/results-tables.md) by `bench/v4/charts.py` from the rows
in `bench/results/v4/`.

New v4 rows can include `finish_reason` and `final_output_empty` for diagnosis only.
`token_limit` requires explicit provider metadata, not a matching token count.
`unknown` means the reason is unavailable or unrecognized; older rows can omit both fields.
`final_output_empty` is true for an empty or whitespace-only final answer and null
when the trial did not reach a final answer. A transport error has no final output.
These fields do not change scoring or replay.

![Held-out ratios](../assets/benchmark-v4.png)

### Does Weave use fewer tokens when it makes the same number of calls?

![Total tokens by backend call count for 360 held-out trials. Crosses mark 18 failed trials.](../assets/benchmark-v4-tokens-vs-calls.png)

[Open the vector chart](../assets/benchmark-v4-tokens-vs-calls.svg).
Each point represents one recorded trial at either 0 or 200 ms of simulated
backend latency. The vertical axis is logarithmic. Marks can overlap.

Of 180 pairs matched by model, task, repetition and latency, both paths
passed in 164. In 135 of those pairs they also made the same number of
backend calls. Weave used fewer total tokens in 132 of those 135 pairs.
The median Weave-to-native token ratio in that subset was 0.41.
This is an exploratory comparison of the original held-out runs.
Equal call counts alone cannot tell us which messages saved tokens or
whether the pattern will generalize to another model.

Rebuild just this figure with Matplotlib installed and
`python bench/v4/charts.py --tokens-vs-calls`.
The chart names the run directories from [the run index](../bench/results/v4/runs.json)
and marks any run skipped for missing counts. No new inference is needed.

![By family](../assets/benchmark-v4-families.png)

![Scaling](../assets/benchmark-v4-scaling.png)

**Harness.** `bench/v4/`:

- `world.py` supplies a simulated backend with 9 reads and 2 writes. The
  original suites cap concurrency at 8 with seeded latency.
- `tasks.py` defines the original 7 task families and the frozen dev, held_out, scaling, confirm and confirm2 suites with
  manifest hashes. `real.py` adds 4 real-services families (`real_dev`, `real`).
- `agent.py` holds both arms, with the same system prompt, contracts and settings. Native reads in one turn run
  concurrently.
- `providers.py` covers OpenAI through the Responses API and Gemini, NVIDIA and Z.ai through Chat Completions. It
  records every HTTP attempt.
- `stats.py` provides Wilson intervals, cluster bootstrap and exact McNemar.
- `run.py` requires both `--allow-live` and `WEAVE_BENCH_LIVE=1`, a token budget, a clean tree, and the pre-registered
  hash for any suite other than dev.
- `mock.py` has oracle agents for the offline mode that runs in CI.

**Protocol v3 rerun after the fixes (strict mode, 2026-11-10, harness at `29f7057`).** This is the same frozen
10-task set on the real `weave-mcp` binary, at 30 trials per mode per model. It was the diagnosis set for the fixes,
so it is a before/after comparison, not held-out.

| model | Weave first try (before → after) | Weave pass | native pass | Weave turns | native turns | Weave / native tokens |
|---|---|---|---|---|---|---|
| `gpt-5.5-2026-04-23` (low) | 11/30 → 30/30 | 28 → 30 | 29 → 28 | 2.97 → 2.00 | 3.27 → 3.27 | 3,034 / 4,072 |
| `gpt-5.4-mini-2026-03-17` (low) | 26/30 → 30/30 | 28 → 30 | 28 → 28 | 2.80 → 2.03 | 3.27 → 3.30 | 3,160 / 4,375 |
| `gpt-4.1-2025-04-14` (temp 0) | 20/30 → 26/30 | 25 → 28 | 26 → 24 | 3.23 → 2.37 | 3.30 → 3.30 | 3,592 / 3,799 |

The rows are in `bench/results/protocol-v3-live/20261111T020113Z-*`. Native token counts also moved between the two
runs (for example, GPT-5.5 went from 3,474 to 4,072) with no change to the native arm, which shows the run-to-run
variance.


## Live results: protocol v3 (2026-11-09, before the v4 fixes)

![Weave vs native tool calling, live protocol v3](../assets/benchmark-v3.png)

![Per-task model turns](../assets/benchmark-v3-tasks.png)

**Setup.** [Protocol v3](benchmark-protocol-v3.md), live, OpenAI Responses API,
three pinned model snapshots: `gpt-5.5-2026-04-23` and `gpt-5.4-mini-2026-03-17`
at reasoning effort `low` (temperature not sent), and `gpt-4.1-2025-04-14` at
temperature 0. `max_output_tokens` 4096, at most 10 model turns, 3 final answers
and 2 transport retries per trial, 240 s trial deadline. Ten frozen tasks
([`bench/protocol_v3/live_tasks.py`](../bench/protocol_v3/live_tasks.py), manifest
hash recorded in every `run.json`) × 2 modes × 3 repeats = 60 trials per model,
in a seeded interleaved order with the mode order randomised per task and
repeat. Every trial gets a fresh disposable directory, git repository and memory
store behind the real `weave-mcp` binary, used by **both** modes; native calls
in one turn run in parallel (cap 4). A trial passes only if the final answer,
the files, the git head and tracked files, the memory contents, and the ordered
successful **and attempted** write logs all match. Timing includes model calls,
tool execution, retries and fixture startup.

**Weave mode** gives the model one `run_weave` tool (the shipped
`WeaveTool` definition); **native mode** gives it the six fixture tools
directly. Both see the same tool contracts in the first message.

### Run B (headline, harness at `2ae6959`)

| Model (run) | Mode | Passed | 95% CI | First try | Mean turns | p50 / p95 wall | Mean tokens / trial | Failures |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `gpt-5.5-2026-04-23` (low) | weave | 28/30 | 79%–98% | 11/30 | 2.97 | 5.5s / 23.8s | 3,882 | wrong_answer_or_state 2 |
| `gpt-5.5-2026-04-23` (low) | native | 29/30 | 83%–99% | 29/30 | 3.27 | 3.9s / 6.9s | 3,474 | turn_limit 1 |
| `gpt-5.4-mini-2026-03-17` (low) | weave | 28/30 | 79%–98% | 26/30 | 2.80 | 3.0s / 16.4s | 3,766 | wrong_answer_or_state 2 |
| `gpt-5.4-mini-2026-03-17` (low) | native | 28/30 | 79%–98% | 27/30 | 3.27 | 3.3s / 15.3s | 3,556 | wrong_answer_or_state 2 |
| `gpt-4.1-2025-04-14` (temp 0) | weave | 25/30 | 66%–93% | 20/30 | 3.23 | 2.5s / 7.2s | 4,023 | wrong_answer_or_state 5 |
| `gpt-4.1-2025-04-14` (temp 0) | native | 26/30 | 70%–95% | 26/30 | 3.30 | 2.9s / 6.1s | 3,282 | wrong_answer_or_state 4 |

| Model | Run id | Started (UTC) | Source commit | HTTP requests | Input / output / cached tokens (both modes) |
| --- | --- | --- | --- | ---: | --- |
| `gpt-5.5-2026-04-23` | [`20261109T210204Z-gpt-5.5-2026-04-23`](../bench/results/protocol-v3-live/20261109T210204Z-gpt-5.5-2026-04-23/summary.json) | 2026-11-09T21:02:04Z | `2ae6959` | 187 | 210,049 / 10,644 / 1,536 |
| `gpt-5.4-mini-2026-03-17` | [`20261109T210204Z-gpt-5.4-mini-2026-03-17`](../bench/results/protocol-v3-live/20261109T210204Z-gpt-5.4-mini-2026-03-17/summary.json) | 2026-11-09T21:02:04Z | `2ae6959` | 182 | 204,962 / 14,700 / 36,864 |
| `gpt-4.1-2025-04-14` | [`20261109T210204Z-gpt-4.1-2025-04-14`](../bench/results/protocol-v3-live/20261109T210204Z-gpt-4.1-2025-04-14/summary.json) | 2026-11-09T21:02:04Z | `2ae6959` | 196 | 213,531 / 5,596 / 58,880 |

### Run A (harness defect, kept for the record)

Run A used the same tasks, models, seed and schedule at harness commit
`e09b33a`. Models often answered with two or more `run_weave` calls in one turn
(parallel tool calls). That harness treated such a turn as an invalid shape and
sent the generic repair message, so Weave lost turns and trials to the harness,
not to the runtime; any ordinary agent loop runs each call. Commit `e4b274d`
runs those scripts in call order and gives each call its own observations (up
to 8 per turn). Run B was started at `2ae6959`, which adds only examples on
top of that change; tasks, models, seed and schedule are identical. Run A's ledgers are unchanged.

| Model (run) | Mode | Passed | 95% CI | First try | Mean turns | p50 / p95 wall | Mean tokens / trial | Failures |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `gpt-5.5-2026-04-23` (low) | weave | 28/30 | 79%–98% | 10/30 | 3.13 | 5.8s / 24.8s | 4,223 | wrong_answer_or_state 2 |
| `gpt-5.5-2026-04-23` (low) | native | 29/30 | 83%–99% | 29/30 | 3.23 | 3.8s / 6.7s | 3,424 | wrong_answer_or_state 1 |
| `gpt-5.4-mini-2026-03-17` (low) | weave | 28/30 | 79%–98% | 20/30 | 3.33 | 3.5s / 9.4s | 4,604 | wrong_answer_or_state 2 |
| `gpt-5.4-mini-2026-03-17` (low) | native | 29/30 | 83%–99% | 28/30 | 3.13 | 3.5s / 6.6s | 3,358 | wrong_answer_or_state 1 |
| `gpt-4.1-2025-04-14` (temp 0) | weave | 20/30 | 49%–81% | 14/30 | 4.63 | 2.6s / 14.2s | 7,007 | turn_limit 2, wrong_answer_or_state 8 |
| `gpt-4.1-2025-04-14` (temp 0) | native | 26/30 | 70%–95% | 26/30 | 3.30 | 3.0s / 6.2s | 3,283 | wrong_answer_or_state 4 |

| Model | Run id | Started (UTC) | Source commit | HTTP requests | Input / output / cached tokens (both modes) |
| --- | --- | --- | --- | ---: | --- |
| `gpt-5.5-2026-04-23` | [`20261109T205255Z-gpt-5.5-2026-04-23`](../bench/results/protocol-v3-live/20261109T205255Z-gpt-5.5-2026-04-23/summary.json) | 2026-11-09T20:52:55Z | `e09b33a` | 191 | 217,309 / 12,093 / 4,608 |
| `gpt-5.4-mini-2026-03-17` | [`20261109T205255Z-gpt-5.4-mini-2026-03-17`](../bench/results/protocol-v3-live/20261109T205255Z-gpt-5.4-mini-2026-03-17/summary.json) | 2026-11-09T20:52:55Z | `e09b33a` | 194 | 225,155 / 13,702 / 51,712 |
| `gpt-4.1-2025-04-14` | [`20261109T205255Z-gpt-4.1-2025-04-14`](../bench/results/protocol-v3-live/20261109T205255Z-gpt-4.1-2025-04-14/summary.json) | 2026-11-09T20:52:55Z | `e09b33a` | 238 | 298,396 / 10,307 / 112,256 |

### Reading these numbers

- **Success:** no detectable difference between modes for any model.
- **Turns:** Weave averaged slightly fewer turns in run B (2.80–3.23 vs
  3.27–3.30), mostly on multi-step write tasks; intervals overlap and some
  tasks went the other way (see the per-task chart).
- **Latency and tokens:** Weave was not faster. Mean wall-clock was similar for
  GPT-5.4 mini and GPT-4.1 and higher for GPT-5.5; Weave used 6–23% more tokens
  per trial. **No speedup is claimed.**
- **First try:** GPT-5.5 passed on the first try in only 11/30 Weave trials,
  versus 29/30 native, because its first scripts often failed (for example by
  treating a `{"value": ...}` result as a string). Protocol v3 replaces
  Weave's error message and hint with one generic line, so the model repairs
  blind; the shipped `WeaveTool` returns the error text and a hint.

### What this does not prove

- Not a speedup claim, and not evidence about Weave's shipped compact-output
  mode: to equalise observations, both modes receive the full tool results and
  Weave's own error text is withheld.
- One provider (OpenAI). Gemini was not run: protocol v3 has only an OpenAI
  Responses adapter (a Gemini adapter with the same offline test coverage was
  out of scope here), and the available Gemini key may be on a free-tier quota
  of about 20 requests per day, far below the ~190 requests one model needs. No Anthropic key was available.
- Ten small, public, maintainer-authored tasks, related to one another; not
  held out, not secret, not statistically independent. Repeats are not new
  workloads. One task wording (the memory step of `integration`) was clarified
  after a 4-trial smoke run and before either recorded run.
- The local MCP fixture is a pinned subset over real files, git and JSON
  memory, not the reference servers or a network service.
- Token counts are as reported by the API; USD cost is not computed. No
  billing attestation, provider-side determinism or remote model-weight pin is
  implied by the declared snapshot names.

### Reproduce

```bash
cargo build -p weave-mcp
maturin develop --release        # or install the matching wheel
export OPENAI_API_KEY=...        # read only by the runner; never written to results
python -m bench.protocol_v3.live --allow-live --model gpt-5.4-mini-2026-03-17:low --repeats 3
python -m bench.protocol_v3.report bench/results/protocol-v3-live/<run>
python bench/make_v3_charts.py   # reads bench/results/protocol-v3-live/chart-runs.json
```

The runner refuses to start from a dirty checkout (results pin a clean source
commit) and caps HTTP requests (`--max-requests`, default 400). Each run
directory holds `run.json` (config and pins), `trials.jsonl` (append-only,
hash-chained ledger with every request body and response; no headers or keys),
`rows.jsonl` (one graded row per trial) and `summary.json`.

# History: earlier benchmarks with unequal endpoints

**Do not interpret the historical Weave/native timings below as apples-to-apples
speedups.** Weave stopped at script stdout; native included a final model answer
and ran calls serially within a turn. They are kept unchanged as a record. The
live protocol-v3 results above supersede them.

Every number in this history section comes from a JSON file in [`bench/results/`](../bench/results/). The README chart is drawn from two of them by [`bench/make_charts.py`](../bench/make_charts.py). Times in tables are UTC, as recorded in the files.

## Mock tools (no model)

Mock tools sleep for a configurable base latency (40 ms in this run, three
repeats, median wall clock). Raw samples, machine info, and the round-trip
definition are in [`bench/results/mock-20261108T021733Z.json`](../bench/results/mock-20261108T021733Z.json)
([`mock-latest.json`](../bench/results/mock-latest.json) is the same file).
Rounds are waves observed from start/end timestamps, not a planned schedule.
Every runner below was correct on every repeat.

| Task | Runner | Median wall (s) | Rounds | Tool calls |
| --- | --- | ---: | ---: | ---: |
| research_brief | sequential | 0.180959 | 5 | 5 |
| research_brief | asyncio.gather | 0.063764 | 2 | 5 |
| research_brief | DAG | 0.063927 | 2 | 5 |
| research_brief | Weave | 0.062249 | 2 | 5 |
| research_brief | Monty | 0.185408 | 5 | 5 |
| trip_plan | sequential | 0.220662 | 6 | 6 |
| trip_plan | asyncio.gather | 0.143810 | 4 | 6 |
| trip_plan | DAG | 0.103826 | 3 | 6 |
| trip_plan | Weave | 0.102194 | 3 | 6 |
| trip_plan | Monty | 0.225473 | 6 | 6 |
| support_ticket | sequential | 0.180494 | 5 | 5 |
| support_ticket | asyncio.gather | 0.143868 | 4 | 5 |
| support_ticket | DAG | 0.143551 | 4 | 5 |
| support_ticket | Weave | 0.142729 | 4 | 5 |
| support_ticket | Monty | 0.185144 | 5 | 5 |

Machine: Linux 6.12.113+ x86_64, 4 CPUs, Python 3.12.3, hostname `cursor`.
Pydantic Monty 1.5.0 executed the same Python calls one at a time inside a warm worker.
The hand-written `asyncio.gather` for `trip_plan` waits for weather before flights and hotels; the DAG runner and Weave overlap those three calls.

## Real-model eval (OpenAI `gpt-5.4-mini` and `gpt-6.1-sol`)

Measured 2026-11-08 with `OPENAI_MODELS=gpt-5.4-mini,gpt-6.1-sol python bench/llm_eval.py`: 16 tasks × 3 modes × 3 repeats × 2 models = 288 graded runs, every tool call sleeping 40 ms in every mode. Raw rows: [`bench/results/llm-20261108T151237Z.json`](../bench/results/llm-20261108T151237Z.json).

The tasks ([`bench/dataset.py`](../bench/dataset.py)) cover parallel reads (2), chained dependencies (2), branching on a result (3), loops over a list result (3), tool failures that must be caught (2), and write ordering (4). Each run gets fresh tool state. Write tasks pass only if the printed answer matches and the log of write calls matches exactly, in order, with nothing extra. For example, `reserve_if_in_stock` fails if `reserve` is called at all.

- `weave`: the model writes one Weave script using the prompt pack and few-shot examples, and Weave runs it.
- `native_tools`: standard OpenAI function calling through the Responses API. Each turn is one model round trip, and the requested tools run one after another. A failing tool returns `ERROR: ...` to the model.
- `json_tool_calls`: the model writes one ordered JSON list of literal calls, using its own prompt. It has no variables, so it cannot pass a result into a later call or branch on one. It is a lower bound, not a fair competitor.

Weave and JSON get up to 3 attempts. A retry after a wrong answer shows the model what its own run printed, never the expected answer or the expected writes. (The earlier version leaked the expected answer.) `gpt-6.1-sol` ran at `reasoning_effort=low` in every mode. Chat Completions rejects function tools while that model reasons, which is why native mode uses the Responses API for both models.

| Model | Mode | Passed | First try | Median latency (s) | Median model turns | Input tokens | Output tokens |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| gpt-5.4-mini | json_tool_calls | 11/48 | 3/48 | 2.120 | 3 | 40,397 | 5,546 |
| gpt-5.4-mini | native_tools | 48/48 | 48/48 | 3.176 | 3 | 29,643 | 3,870 |
| gpt-5.4-mini | weave | 48/48 | 48/48 | 0.719 | 1 | 29,940 | 1,985 |
| gpt-6.1-sol | json_tool_calls | 22/48 | 0/48 | 6.626 | 3 | 36,988 | 10,263 |
| gpt-6.1-sol | native_tools | 48/48 | 48/48 | 4.332 | 3 | 29,643 | 3,870 |
| gpt-6.1-sol | weave | 48/48 | 48/48 | 1.563 | 1 | 29,940 | 2,125 |

Pass counts and median latency by category:

| Model | Mode | parallel | chain | branch | loop | tool_error | write_order |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| gpt-5.4-mini | weave | 6/6, 0.71s | 6/6, 0.63s | 9/9, 0.71s | 9/9, 1.00s | 6/6, 0.75s | 12/12, 0.73s |
| gpt-5.4-mini | native_tools | 6/6, 3.17s | 6/6, 3.67s | 9/9, 2.94s | 9/9, 3.23s | 6/6, 2.15s | 12/12, 3.34s |
| gpt-5.4-mini | json_tool_calls | 0/6, 2.62s | 1/6, 2.11s | 3/9, 2.00s | 0/9, 2.12s | 3/6, 1.65s | 4/12, 2.16s |
| gpt-6.1-sol | weave | 6/6, 1.53s | 6/6, 1.42s | 9/9, 1.49s | 9/9, 1.83s | 6/6, 1.64s | 12/12, 1.53s |
| gpt-6.1-sol | native_tools | 6/6, 4.17s | 6/6, 4.34s | 9/9, 4.08s | 9/9, 5.00s | 6/6, 3.37s | 12/12, 4.81s |
| gpt-6.1-sol | json_tool_calls | 5/6, 7.71s | 6/6, 5.51s | 3/9, 6.55s | 0/9, 9.53s | 3/6, 4.78s | 5/12, 7.22s |

What this shows:

- **Accuracy:** Weave and native function calling both passed 96/96, all on the first attempt.
- **Latency:** Weave's median latency was 4.4× lower than native on `gpt-5.4-mini` (0.719 s vs 3.176 s) and 2.8× lower on `gpt-6.1-sol` (1.563 s vs 4.332 s). The input-token cost was about the same: native's per-turn prompts are short here, and there are only 4–6 tools.
- **JSON baseline:** it passed 33/96. Most failures were placeholders such as `$1`, `{"ref": 0}`, or `<result of geo>` where a dependent value belonged, plus calls to a nonexistent `print` tool. Some passes came only on a retry: after seeing its own printed output, the model guessed the literal value (for example `geo:Paris`). That is why it has 3/48 and 0/48 first-try passes.
- **Scope:** these are mock tools with deterministic results, two models, and one machine (Linux x86_64, 8 CPUs, Python 3.13.5). They measure round trips and control flow, not open-ended task accuracy.

Weaknesses the eval exposed and fixed:

- **Missing list methods:** the model used `xs.append(v)`, which Weave rejected (`list has no method append`). Weave now rewrites `xs.append(v)` and `xs.extend(ys)` on a name to `xs += ...`, with tests.
- **Gaps in the prompt:** the prompt did not mention `try/except ToolError` or list results, so `price_fallback` failed on its first attempt. The prompt now covers both, plus the builtins, with a loop-plus-try few-shot example.
- **Before and after:** before these fixes, a one-repeat `gpt-5.4-mini` Weave run passed 16/16, but only 13/16 on the first attempt ([`llm-20261108T144107Z.json`](../bench/results/llm-20261108T144107Z.json)). After them, Weave passed 48/48 on the first attempt.
- **Harness bugs:** the JSON baseline had been sent Weave few-shot examples, and native mode for `gpt-6.1-sol` returned HTTP 400 on every call. A run made with those bugs is kept in [`bench/results/discarded/`](../bench/results/discarded/) and is not reported above.

Spend: the recorded run cost about $0.48 at list prices ($0.75 / $0.075 cached / $4.50 per 1M tokens for `gpt-5.4-mini`, and $2.00 / $0.10 / $10.00 for `gpt-6.1-sol`, checked 2026-11-08). Including the probes and discarded runs, the milestone cost about $1.20.

Historical invocation (not the corrected v3 protocol; do not use for new comparative claims):

```bash
export OPENAI_API_KEY=...   # or ANTHROPIC_API_KEY, or GEMINI_API_KEY
# optional: OPENAI_MODELS (comma-separated), WEAVE_EVAL_BUDGET (USD, default 2), WEAVE_EVAL_TASKS, WEAVE_EVAL_MODES, ANTHROPIC_MODEL, GEMINI_MODEL, WEAVE_EVAL_REPEATS, WEAVE_EVAL_TOOL_DELAY
python bench/llm_eval.py
```

Re-run the mock suite with `python bench/run_mock.py`. `BENCH_LATENCY_MS` and `BENCH_REPEATS` change the sleep and the number of repeats. `pydantic-monty` is optional; without it the Monty column is recorded as skipped.

## Real MCP servers (`bench/real_tools_eval.py`)

Six tasks against two real MCP servers, `@modelcontextprotocol/server-filesystem`
and `mcp-server-fetch`, proxied through `weave-mcp` `upstreams`. Model
`gpt-5.4-mini`, 3 repeats, up to 3 attempts per run. Native mode gives the model
the same tools as function tools. All rows are measured on one Linux box on
2026-11-08; raw JSON is in `bench/results/real-*.json`.

| run (UTC) | change | Weave passed (first try) | Weave median | native passed | native median | cost |
|---|---|---|---|---|---|---|
| 15:33:44 | M8 baseline | 17/18 (14) | 0.877 s | 18/18 | 2.912 s | $0.0430 |
| 16:26:57 | + `break`/`continue`, `split(sep, maxsplit)` | 16/18 (16) | 0.980 s | 18/18 | 3.751 s | $0.0599 |
| 16:29:45 | + prompt: `for x in text` loops over characters | 16/18 (14) | 1.206 s | 18/18 | 3.575 s | $0.0653 |
| 16:32:39 | + `split(sep=, maxsplit=)` keywords | 15/18 (14) | 1.120 s | 18/18 | 3.500 s | $0.0637 |
| 16:36:28 | + hint when a tool fails on a 1-character argument | 15/18 (14) | 0.935 s | 18/18 | 3.624 s | $0.0635 |

The M9 runs spent $0.2524 in total. Weave did not get better on this suite:
the 15 to 17 out of 18 spread is within run-to-run noise for 18 runs. The
failures are not missing language features any more:

- `count_urgent` (1/3 Weave in the last run, 3/3 native): the model joins a
  bare file name from `fs_list_directory` onto the wrong directory, or loops
  over the newline-separated text that `fs_search_files` returns as if it
  were a list. After the first error it wraps the read in `try/except
  ToolError: pass` and prints 0.
- `example_heading` (2/3 in the last run): one run took the first line of the
  fetched page (`Contents of https://example.com/:`) as the heading.

Native function calling stays correct at 18/18. Weave takes 1 model turn on
the median against 2 to 5 for native. Its per-task median wall time in the last
run ranged from 0.95x of native (`example_heading`, slightly slower) to 6.9x
faster (`write_version`); overall median 0.935 s against 3.624 s.

## Closing the gap with native (M10)

A Weave script has to parse tool outputs that the model has never seen, while
native function calling sees each output before it acts. M10 tried four fixes,
each one measured alone with `WEAVE_EVAL_MODES=weave`. Model `gpt-5.4-mini`,
18 runs per row; first try means passed in one model turn. Every row is a
measured run with its JSON in `bench/results/`.

| run (UTC) | variant | Weave passed (first try) | median wall | mean turns | cost |
|---|---|---|---|---|---|
| 17:11:27 | none (baseline) | 14/18 (13) | 1.318 s | 1.50 | $0.0391 |
| 17:12:30 | (a) examples, first version | 18/18 (8) | 1.604 s | 1.56 | $0.0434 |
| 17:13:13 | (b) structured listings | 17/18 (16) | 1.060 s | 1.17 | $0.0172 |
| 17:13:56 | (c) hybrid `# continue` | 16/18 (16) | 0.871 s | 1.22 | $0.0359 |
| 17:14:44 | (d) caught-error lint | 15/18 (13) | 1.094 s | 1.44 | $0.0382 |
| 17:16:07 | (a) examples, fixed | 17/18 (16) | 1.003 s | 1.17 | $0.0366 |
| 17:17:02 | (a) + (b) | 18/18 (16) | 0.922 s | 1.17 | $0.0384 |
| 17:19:54 | (a) + (b), with native | **18/18 (17)** | 1.020 s | 1.06 | $0.0656 |

The native mode in the last run also passed 18/18, with a median of 3.700 s
and 2.89 mean turns (Weave: 1 median turn, 1.06 mean). The M10 runs cost
$0.3144 in total.

- **(a) Example outputs (kept).** MCP `outputSchema` does not help here.
  `server-filesystem` declares `{content: string}` for every tool, and
  `structuredContent` only wraps the same text. `mcp-server-fetch` declares
  nothing. Instead, `weave-mcp` takes per-upstream `examples`
  (`{"tool": {args}}`), calls each listed read-only tool once at startup, and
  adds the truncated output to the script tool listing. The first version
  printed the sample call with a JSON dict argument, and the model copied that
  form (`fs_read_text_file({"path": ...})`), which failed validation. That is
  why only 8 runs passed on the first try. Writing the sample as a Weave call
  with keyword arguments fixed it. The samples use paths and a page
  (`example.org`) that no task asks about.
- **(b) Structured results (kept).** A per-upstream `results` map
  (`lines` or `json`) turns `list_directory`, `search_files` and
  `list_allowed_directories` into lists of lines, and the listing says
  `returns: list of str`. This removes the "loop over a text listing
  character by character" failure.
- **(c) Hybrid (dropped).** The model could end a script with `# continue`
  to see its output and then write another one. In 18 runs it never did, so the
  result is just the baseline plus noise.
- **(d) Lint for swallowed errors (dropped).** On a wrong answer, the feedback
  listed the tool errors that the script had caught. It did not raise the pass
  rate (15/18), so it was removed.

With 18 runs per row, a difference of one or two passes is within noise. The
combined variant passed 18/18 in both of its runs (36 of 36), against 14 to 16
of 18 without it. Config example:

```json
{"name": "fs", "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "/data"],
 "prefix": "fs_", "results": {"list_directory": "lines"},
 "examples": {"list_directory": {"path": "/data"}}}
```

## Does it generalize? (M11: 16 tasks, 4 servers, 2 models)

The real-tools eval now has 16 tasks across four reference MCP servers:
`server-filesystem`, `mcp-server-fetch`, `mcp-server-git`, and
`server-memory`. Five of them write, and the harness checks the real result
after each run: file contents, the git commit (`git log`), and the memory
graph's JSONL file. The task categories are parallel reads, loops, write
ordering, tool errors, fetch, git reads, a git commit, memory reads, memory
writes, and one cross-server task (config file to memory entity). Each run uses
the M10 defaults (`examples,structured`) and 3 repeats, which gives 48 runs per
model and mode. Example outputs come from a scratch git repo and queries that no
task asks about.

| run (UTC) | model | code | Weave passed (first try) | Weave median | Weave mean turns | native passed | native median | native mean turns | cost |
|---|---|---|---|---|---|---|---|---|---|
| 17:37:35 | gpt-5.4-mini | M10 | 45/48 (33) | 1.159 s | 1.46 | 48/48 | 3.556 s | 2.69 | $0.2383 |
| 17:52:51 | gpt-5.4-mini | + fixes 1-2 | **48/48 (44)** | 0.849 s | 1.10 | 48/48 | 3.108 s | 2.65 | $0.2215 |
| 17:55:00 | gpt-6.1-sol | + fixes 1-2 | **48/48 (42)** | 1.833 s | 1.15 | 48/48 | 4.923 s | 2.75 | $0.4944 |
| 18:00:40 | both, Weave only | + fix 3 | mini 37/37 (36), sol 32/32 (32) | 0.786 s / 1.877 s | 1.03 / 1.00 | — | — | — | $0.3504 |

The last run hit its $0.35 cap after 69 of 96 planned runs (`stopped_early`
in the JSON), so it covers repeats 0 and 1 of both models and part of repeat 2.
M11 spent $1.3046 in total.

What failed in the first run, and the fixes:

1. **Runtime bug.** A parallel `for` loop dropped a conditional assignment
   when a later iteration skipped the `if`. For example, in
   `for obs in obs_list: if "lives in" in obs: city = ...`, `city` came out as
   its pre-loop value. That caused all three `mem_lookup` failures. Now the
   value comes from the last iteration that assigned it, as in Python. The
   differential fuzzer generates this pattern, and it fails on the old code.
2. **Structured parameters.** The listing showed only parameter names, so
   scripts guessed `type` for `entityType` and `observations` for `contents`.
   Native function calling sees the JSON schema. The listing now spells out
   object parameters, e.g.
   `entities: list[{name: str, entityType: str, observations: list[str]}]`.
3. **Missing string methods** that gpt-6.1-sol used: `strip`/`rstrip` with a
   character set, and `isalnum`.

After fixes 1 and 2, both models passed 48/48 in Weave and in native mode.
Per task, Weave's median wall time was 1.6x to 6.7x lower than native on
gpt-5.4-mini. On gpt-6.1-sol it was 0.9x to 4.0x lower: `count_urgent` and
`mem_lookup` took a retry on gpt-6.1-sol because of the missing methods in fix 3,
which made them about as slow as native. In the partial run after fix 3,
gpt-6.1-sol passed every task on the first try.

## Streaming into a live session

`bench/streaming.py` turns OpenAI chat chunks (`choices[0].delta.content`) and Anthropic events (`content_block_delta` / `delta.text`) into text and pushes each piece into `Session.push`. Safe calls start once their statement is complete, before the rest of the script arrives.

A deterministic demo sleeps 12 ms between 4-character chunks and 80 ms inside each `slow` tool. Three repeats, medians, from [`bench/results/stream-20261108T022244Z.json`](../bench/results/stream-20261108T022244Z.json):

| Mode | Median time to first tool (s) | Median total (s) |
| --- | ---: | ---: |
| streaming `Session.push` | 0.049319 | 0.166217 |
| `Engine.run` after the same gaps | 0.146334 | 0.227328 |

`bench/prompts.py` is the system prompt and few-shot examples. `bench/llm_eval.py` uses them, plus `repair_message`, on the tasks in `bench/dataset.py`. Weave, an ordered JSON tool-call baseline, and (for OpenAI) native function calling are graded on the same tasks. Without an API key the eval writes a skip record and no pass rate.

## Speculative pre-execution

An optional predictor pre-runs pure and read calls and stores each result under the tool name plus canonical arguments, the tool cache from Nichols et al., [arXiv 2512.15834](https://arxiv.org/abs/2512.15834). Reversible and irreversible calls are rejected. Before a write runs, cached reads whose `reads` footprint overlaps the write's `writes` footprint are dropped and re-run live; footprints default to every resource and can name call arguments, e.g. `reads=["user:{user_id}"]`, so a write to one key drops only that key's cached reads. Scripts also have a wall-clock limit (default 30 s, `set_limits(max_wall_time_ms=...)`). Data-dependent calls are not guessed. One unused prediction per task is included so wasted work is measured. Generation is an 80 ms sleep; the predictor returns after 10 ms; tool sleep is 40 ms. Three repeats, medians, from [`bench/results/spec-20261108T023548Z.json`](../bench/results/spec-20261108T023548Z.json):

| Task | After generate (s) | Speculative (s) | Hits | Misses | Wasted | Hit rate |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| research_brief | 0.142365 | 0.101583 | 4 | 1 | 1 | 0.800 |
| trip_plan | 0.182730 | 0.142256 | 2 | 4 | 1 | 0.333 |
| support_ticket | 0.223358 | 0.182742 | 2 | 3 | 1 | 0.400 |

Hit rate is `hits / (hits + misses)` over the pure and read calls the program made. Every repeat was correct. Machine: Linux 6.12.113+ x86_64, 4 CPUs, Python 3.12.3, hostname `cursor`.


## Gemini (attempted, not completed)

`bench/real_tools_eval.py` can now run Gemini models (`OPENAI_MODELS=gemini-2.5-flash`
with `GEMINI_API_KEY`). Weave mode uses `generateContent`; native mode uses Gemini
function calling with each tool's JSON schema. Output tokens include thinking
tokens, priced at $0.30 / $2.50 per 1M input / output (paid tier). HTTP 429 waits
are subtracted from wall time and recorded per row as `rate_limit_wait_s`.

A 3-repeat run on 2026-11-08 could not finish: the API key is on the free
tier, which allows 20 `gemini-2.5-flash` requests per day, and the full eval
needs a few hundred. The only completed record is a 4-run smoke test,
[`real-20261108T182543Z.json`](../bench/results/real-20261108T182543Z.json):
`sum_notes` and `mem_relate`, one repeat each. All four runs passed. Weave took
1 model turn per task; native took 2 and 3. That is too few runs to compare
the two, so no Gemini numbers appear in the README. A second attempt ran 10 runs: 8 passed, and the
last 2 (both native) failed only because the daily limit was hit. It was
stopped before it wrote a results file, so it is not counted here.
