# Research Spend Log

Hard ceiling: **$36.00** total ($20.00 dev cap, $16.00 confirmation cap; remaining Azure credit is $48.00).

| # | Phase | Run Tag | Split / Trials | Arms | Budget Cap | Actual USD | Cumulative Dev | Cumulative Confirm | Cumulative Total |
|---|---|---|---|---|---:|---:|---:|---:|---:|
| 1 | Dev | `dev40-v0-base` | `@dev40lc` (40 pairs = 80 trials, seed 2026) | weave,native | $2.50 | $1.1747 | $1.1747 | $0.0000 | $1.1747 |
| 2 | Dev | `dev40-v1-stateful-compact` | `@dev40lc` (40 trials, seed 2026) | weave | $1.50 | $0.5103 | $1.6850 | $0.0000 | $1.6850 |
| 3 | Dev | `dev40-v2-compact-stdout-r3` | `@dev40lc` (40 trials, seed 2026) | weave | $1.50 | $0.4001 | $2.0851 | $0.0000 | $2.0851 |
| 4 | Dev | `dev40-v2-s2027` | `@dev40lc` (40 pairs = 80 trials, seed 2027) | weave,native | $2.00 | $0.9888 | $3.0739 | $0.0000 | $3.0739 |
| 5 | Dev | `devMP20-v2-s2026` | `@devMP20r10` (20 pairs = 40 trials, seed 2026) | weave,native | $1.00 | $0.3262 | $3.4001 | $0.0000 | $3.4001 |
| 6 | Confirm (aborted) | `confirm-r15-rep0` partial | `@lc100r15` seed 2026, 88/200 rows, killed by session cutoff | weave,native | $4.00 | $1.1424 | $3.4001 | $1.1424 | $4.5425 |

Infrastructure abort, 2026-12-31 19:24 ET: the first R15 rep0 confirmation run was killed when the agent session ended, at 88/200 rows. `bench/bfcl/run.py` has no resume (each invocation creates a new timestamped output directory; `--cache-key` only sets `prompt_cache_key`). The partial directory was moved, unexamined for pass/fail, to `/workspace/research/confirm_runs_aborted/`. Its cost, $1.1424 (sum of `usd` over the 88 rows), is counted against the confirmation budget. Rep0 is rerun from scratch with the preregistered flags and seed.
