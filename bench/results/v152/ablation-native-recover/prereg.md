# Preregistration: native arm with the RECOVER_V3 recovery prompt (fairness ablation)

Written 2027-01-01 before any ablation trial was run.

## Question
On BFCL multi-turn, the published weave-lang 1.5.2 Weave arm appends the RECOVER_V3 text to its `run_weave` tool
description (`--weave-config compact,learned,trace,typecheck,gatechoice,errkey,recover_v3`). The native
function-calling arm used BFCL's default prompt. How much of the published Weave advantage remains when the native
arm is given the same RECOVER_V3 text?

## Intervention
Native arm only: the exact RECOVER_V3 string from `bench/bfcl/weave_arm.py` is inserted once as a system message at
the start of the conversation (BFCL's native FC handler sends no system message by default). It stays in the history
for every later request of the trial. Native has several function tools, so appending the text to tool descriptions
would repeat it once per tool; a single system message matches the Weave arm, which sees the text once.
Everything else is unchanged from the published 1.5.2 commands: same endpoint (Azure AI Foundry), deployments,
models, request settings, frozen task subsets, seeds, workers, reserve and cache key. Only `--arms native` is run;
the published Weave rows are reused. Harness change: local branch `ablation-native-recover-v3` on top of 59526c0
(bench code identical to 0b9abe3), flags `--native-recover-v3` and `--capture-requests`. Not pushed.

## Rounds (in this order)
1. R15: `@lc100r15`, multi_turn_long_context, GPT-5.4 mini, seeds 2026 and 2027 (200 native trials).
2. R9 GPT-5.4 mini: `@mtb60r9`, multi_turn_base, seed 2026 (60 native trials).
3. R9 GPT-4.1: `@mtb60r9`, multi_turn_base, seed 2026, temperature 0.001 (60 native trials).

## Metric
BFCL multi-turn pass (`_evaluate_single_multi_turn_entry` valid), as in the published runs.

## Comparisons
- Primary: Weave (published 1.5.2) vs native+RECOVER_V3, paired on the same (task, repeat). Difference in pass rate
  (Weave minus native+prompt) with a paired bootstrap 95% CI (resample tasks, 10,000 resamples, seed 2026, per-task
  mean over repeats), and exact two-sided McNemar over all paired trials. Same procedure as `analyze_152.py`.
- Secondary: native+RECOVER_V3 vs published native (default prompt), same pairing and tests: the prompt's own effect.
- Descriptive: tokens and list-price cost ratios (Weave / native+prompt), empty-turn failures
  (`empty_turn` in error_type), model calls.

## Hypothesis and reading
Two-sided; no pass/fail bar. If Weave still leads native+prompt significantly, the gain is not explained by the
prompt alone. If native+prompt matches or beats Weave, the published BFCL gap is largely attributable to the
recovery prompt. The share of the gap closed by the prompt = (native+prompt minus native) / (Weave minus native),
reported with the caveat that it is a ratio of noisy differences.

## Budget
Hard cap $8.00 list price for everything here, including smoke tests. Published native-arm spend: R15 $3.1095
(rep0 $1.7060 + rep1 $1.4035), R9 GPT-5.4 mini $0.4308, R9 GPT-4.1 $1.3474; total $4.89. Expected with the added
prompt: about $5 to $6. A round starts only if spend so far plus 1.3x its published native cost fits under $8.
Each run gets a `--usd-budget` large enough to finish; a round is never left half done.

## Amendment 1: add R16 (written 2027-01-01 before any R16 ablation trial)

Added after the R15 and R9 ablation results were seen and read. Those results: R15 native+prompt 114/200 vs Weave
117/200 vs native 89/200; R9 GPT-5.4 mini native+prompt 40/60 vs Weave 37/60 vs native 24/60; R9 GPT-4.1
native+prompt 42/60 vs Weave 47/60 vs native 33/60. This amendment does not change the intervention, metric or tests.

Scope: published R16, GPT-5.4 mini, seed 2026 only, three categories run separately as in run_all.sh:
`@lc39r16` (multi_turn_long_context, 39 tasks), `@mp57r16` (multi_turn_miss_param, 57), `@mf67r16`
(multi_turn_miss_func, 67); 163 native trials. Seed 2027 is not run. The published R16 headline (Weave 118/326 vs
native 91/326) pools seeds 2026 and 2027, so the ablation is compared with the published seed 2026 rows:
long_context 18/39 vs 10/39, miss_param 22/57 vs 21/57, miss_func 18/67 vs 15/67 (Weave 58/163 vs native 46/163).
Same harness commit 5ab417e, native arm only, `--native-recover-v3 --capture-requests`, same endpoint, deployment,
effort none, workers 4, reserve 0.05, cache key.

Analysis: overall (163 trials) and per category. Same statistics as before: Weave minus native+prompt and
native+prompt minus native, paired by task, task-resampled bootstrap 95% CI, exact two-sided McNemar; tokens, cost,
empty turns, provider errors including Azure content-filter HTTP 400s (counted as failures, as published).

Budget: hard cap $3.50 for R16. Published seed 2026 native spend: lc $0.5239, mp $0.4108, mf $0.5984, total $1.5331.
Order: long_context, miss_param, miss_func. A category starts only if R16 spend so far plus 1.5x its published native
cost is within $3.50.

**Amendment 2 (2027-01-01 02:50 ET, after seeing R16 seed 2026 results):** run the same native+RECOVER_V3 ablation on R16 seed 2027 (lc39r16, mp57r16, mf67r16; hard cap $2.60) and pool R16 over both seeds (326 pairs), overall and per category, with the same statistics.
