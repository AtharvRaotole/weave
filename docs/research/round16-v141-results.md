# Round 16 rerun on weave-lang 1.4.1

This note records a rerun of the round 9 GPT-5.4 mini BFCL base comparison and of the round 16 confirmation,
using `weave-lang` 1.4.1 (commit `4cc0137`) with the Weave config
`compact,learned,trace,typecheck,gatechoice,errkey,recover_v2`. The model was `gpt-5.4-mini-2026-03-17`
(reasoning effort none) through Azure AI Foundry, the same endpoint as rounds 15 and 16. Every planned trial ran:
zero trials were skipped, and no row carries a provider error.

The November results stay on the record unchanged: [round 16 results](round16-results.md) and the raw rows in
`bench/results/v16/`. The rerun rows, traces and run manifests are in `bench/results/v141-live/`, with the
analysis in `bench/results/v141-live/analysis/` (`summary.json` and `report_r16.json`, the output of the
pre-registered `bench/bfcl/report_r16.py`).

This rerun was not a new pre-registration. It repeats the round 9 and round 16 task sets with the 1.4.1 harness,
so the round 16 headline rule is applied here only as a reference.

## Round 9, GPT-5.4 mini (`mtb60r9`, 60 trials per arm)

| | Weave | Native | Difference | 95% CI |
|---|---|---|---|---|
| Pass rate | 25/60 (41.7%) | 25/60 (41.7%) | 0.0 pp | -13.3 to +13.3 |
| Empty-turn failures | 6 | 6 | | |
| Total tokens | 1,531,552 | 1,809,332 | -15.4% | |

Weave-only wins 9, native-only wins 9, McNemar p = 1.0. The earlier November run was 18/60 vs 27/60 (OpenAI API,
Weave config `compact,learned,trace,typecheck`).

## Round 16 confirmation (163 tasks, 2 repeats, 326 trials per arm)

| | Weave | Native | Difference | Task-resampled 95% CI |
|---|---|---|---|---|
| Pass rate | 113/326 (34.7%) | 89/326 (27.3%) | **+7.4 pp** | +1.5 to +13.2 pp |
| Empty-turn failures | 64 | 76 | | |
| Total tokens | 11,163,903 | 13,164,104 | -15.2% | |
| Model calls | 3,247 | 3,431 | | |
| List-price USD | 2.81 | 2.79 | | |

Weave-only wins 50, native-only wins 26, McNemar p = 0.008 over all 326 pairs. The task-resampled CI is the
pre-registered round 16 method (per-task mean over repeats, bootstrap over tasks, 10,000 resamples, seed 2026).

Repeat by repeat:

| Repeat | Weave | Native | Weave only | Native only | McNemar p |
|---|---|---|---|---|---|
| 0 | 60/163 | 47/163 | 26 | 13 | 0.053 |
| 1 | 53/163 | 42/163 | 24 | 13 | 0.099 |

By category (descriptive):

| Category | Pairs | Weave | Native | Difference | Task-resampled 95% CI |
|---|---|---|---|---|---|
| long_context | 78 | 31/78 | 17/78 | +17.9 pp | +7.7 to +29.5 pp |
| miss_func | 134 | 35/134 | 24/134 | +8.2 pp | -1.5 to +17.9 pp |
| miss_param | 114 | 47/114 | 48/114 | -0.9 pp | -9.6 to +7.9 pp |

The earlier November run was 104/326 vs 92/326 (+3.7 pp, 95% CI -2.5 to +9.8), with empty turns 98 vs 84.

## Reading the result

The rerun shows a statistically significant gain for Weave on the round 16 task set (+7.4 pp, CI excludes 0,
McNemar p = 0.008). It is still **below the preregistered +10.0 pp bar**, so by the round 16 headline rule it does
not meet the bar for confirmation. The round 9 GPT-5.4 mini comparison is now a tie instead of the earlier
November loss. Differences from the November runs include the harness version (`recover_v2` instead of
`recover`) and, for round 9, the provider, so the two sets of runs are not a controlled comparison of a single
change. Results are for one model and one provider.
