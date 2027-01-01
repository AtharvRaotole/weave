# Native + RECOVER_V3 ablation results

Native arm given the exact RECOVER_V3 text once, as a system message. Published 1.5.2 Weave and native rows reused.
Stats: task-resampled paired bootstrap 95% CI (10,000, seed 2026), exact two-sided McNemar over paired trials.
Full output: analysis.txt / analysis.json.

## Main rounds

| Round | Weave | Native | Native+prompt | Weave - native+prompt (95% CI), McNemar p | Native+prompt - native (95% CI), McNemar p | Tokens / cost Weave : native+prompt | Empty turns W / N / N+p | Provider errors W / N / N+p |
|---|---:|---:|---:|---|---|---|---:|---:|
| R15 GPT-5.4 mini (lc100r15, seeds 2026+2027) | 117/200 | 89/200 | 114/200 | +1.5 pp (-6.5 to +9.5), p=0.7754 | +12.5 pp (+4.5 to +21.0), p=0.0006 | 0.371x / 0.471x | 1 / 10 / 0 | 0 / 0 / 0 |
| R9 GPT-5.4 mini (mtb60r9, seed 2026) | 37/60 | 24/60 | 40/60 | -5.0 pp (-16.7 to +5.0), p=0.5488 | +26.7 pp (+15.0 to +38.3), p=<0.0001 | 0.883x / 1.125x | 0 / 2 / 0 | 0 / 0 / 0 |
| R9 GPT-4.1 (mtb60r9, seed 2026) | 47/60 | 33/60 | 42/60 | +8.3 pp (-3.3 to +20.0), p=0.2668 | +15.0 pp (+5.0 to +25.0), p=0.0117 | 0.896x / 0.986x | 1 / 1 / 1 | 0 / 0 / 0 |

## R16 pooled over seeds 2026 and 2027

| Round | Weave | Native | Native+prompt | Weave - native+prompt (95% CI), McNemar p | Native+prompt - native (95% CI), McNemar p | Tokens / cost Weave : native+prompt | Empty turns W / N / N+p | Provider errors W / N / N+p |
|---|---:|---:|---:|---|---|---|---:|---:|
| R16 overall (lc+mp+mf, pooled 2026+2027) | 118/326 | 91/326 | 136/326 | -5.5 pp (-11.3 to +0.3), p=0.0444 | +13.8 pp (+7.7 to +20.2), p=<0.0001 | 0.653x / 0.840x | 74 / 75 / 48 | 2 / 0 / 0 |
| R16 long_context lc39r16 (pooled 2026+2027) | 36/78 | 20/78 | 33/78 | +3.8 pp (-5.1 to +14.1), p=0.6072 | +16.7 pp (+5.1 to +29.5), p=0.0106 | 0.428x / 0.569x | 0 / 9 / 2 | 0 / 0 / 0 |
| R16 miss_param mp57r16 (pooled 2026+2027) | 47/114 | 42/114 | 53/114 | -5.3 pp (-13.2 to +2.6), p=0.2379 | +9.6 pp (-0.9 to +21.1), p=0.0801 | 0.821x / 1.013x | 21 / 18 / 18 | 0 / 0 / 0 |
| R16 miss_func mf67r16 (pooled 2026+2027) | 35/134 | 29/134 | 50/134 | -11.2 pp (-21.6 to -0.7), p=0.0237 | +15.7 pp (+6.0 to +25.4), p=0.0008 | 0.767x / 0.968x | 53 / 48 / 28 | 2 / 0 / 0 |

## R16 seed 2026

| Round | Weave | Native | Native+prompt | Weave - native+prompt (95% CI), McNemar p | Native+prompt - native (95% CI), McNemar p | Tokens / cost Weave : native+prompt | Empty turns W / N / N+p | Provider errors W / N / N+p |
|---|---:|---:|---:|---|---|---|---:|---:|
| R16 long_context lc39r16 (seed 2026) | 18/39 | 10/39 | 16/39 | +5.1 pp (-7.7 to +17.9), p=0.7266 | +15.4 pp (+0.0 to +33.3), p=0.1460 | 0.454x / 0.558x | 0 / 3 / 1 | 0 / 0 / 0 |
| R16 miss_param mp57r16 (seed 2026) | 22/57 | 21/57 | 25/57 | -5.3 pp (-14.0 to +1.8), p=0.3750 | +7.0 pp (-7.0 to +21.1), p=0.4807 | 0.806x / 0.979x | 12 / 9 / 11 | 0 / 0 / 0 |
| R16 miss_func mf67r16 (seed 2026) | 18/67 | 15/67 | 26/67 | -11.9 pp (-25.4 to +0.0), p=0.1153 | +16.4 pp (+4.5 to +28.4), p=0.0192 | 0.753x / 0.950x | 29 / 22 / 13 | 1 / 0 / 0 |
| R16 overall (lc+mp+mf, seed 2026) | 58/163 | 46/163 | 67/163 | -5.5 pp (-12.3 to +1.2), p=0.1628 | +12.9 pp (+4.9 to +21.5), p=0.0038 | 0.656x / 0.820x | 41 / 34 / 25 | 1 / 0 / 0 |

## R16 seed 2027

| Round | Weave | Native | Native+prompt | Weave - native+prompt (95% CI), McNemar p | Native+prompt - native (95% CI), McNemar p | Tokens / cost Weave : native+prompt | Empty turns W / N / N+p | Provider errors W / N / N+p |
|---|---:|---:|---:|---|---|---|---:|---:|
| R16 long_context lc39r16 (seed 2027) | 18/39 | 10/39 | 17/39 | +2.6 pp (-10.3 to +15.4), p=1.0000 | +17.9 pp (+2.6 to +33.3), p=0.0654 | 0.402x / 0.582x | 0 / 6 / 1 | 0 / 0 / 0 |
| R16 miss_param mp57r16 (seed 2027) | 25/57 | 21/57 | 28/57 | -5.3 pp (-17.5 to +7.0), p=0.5811 | +12.3 pp (+0.0 to +24.6), p=0.1185 | 0.837x / 1.050x | 9 / 9 / 7 | 0 / 0 / 0 |
| R16 miss_func mf67r16 (seed 2027) | 17/67 | 14/67 | 24/67 | -10.4 pp (-23.9 to +1.5), p=0.1671 | +14.9 pp (+3.0 to +26.9), p=0.0309 | 0.781x / 0.990x | 24 / 26 / 15 | 1 / 0 / 0 |
| R16 overall (lc+mp+mf, seed 2027) | 60/163 | 45/163 | 69/163 | -5.5 pp (-12.9 to +1.8), p=0.1996 | +14.7 pp (+7.4 to +22.7), p=0.0004 | 0.650x / 0.864x | 33 / 41 / 23 | 1 / 0 / 0 |

## Provider error details (R16 pooled)

- weave: multi_turn_miss_func_13: BadRequestError: Error code: 400 - Invalid prompt: your prompt was flagged as potentially violating our usage policy. Please try again with a different prompt: https://platform.openai.com/docs/guides/reasoning#advice-on-prompting
- weave: multi_turn_miss_func_13: BadRequestError: Error code: 400 - Invalid prompt: your prompt was flagged as potentially violating our usage policy. Please try again with a different prompt: https://platform.openai.com/docs/guides/reasoning#advice-on-prompting
- native: none
- native_prompt: none

Provider errors count as failures.
## Note on pooled R16 statistics

Overall, Weave minus native+prompt is -5.5 pp. McNemar p = 0.0444, while the task-resampled 95% CI is -11.3 to +0.3 pp. McNemar treats all 326 paired trials as independent; the bootstrap resamples the 163 tasks with both seeds together.
