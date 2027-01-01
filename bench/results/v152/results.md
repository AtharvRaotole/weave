# weave-lang 1.5.2 Benchmark Results (vs 1.5.0)

> **Fairness ablation:** the native rows below used BFCL's default prompt, while the
> Weave arm carried the `recover_v3` recovery prompt. With the same prompt given to
> native function calling, native matches Weave on BFCL accuracy in rounds 9 and 15
> and is ahead on round 16 (136/326 vs 118/326). See `ablation-native-recover/`.

All 12 model benchmark runs executed on Azure AI Foundry (`https://atharvraotole-4504-resource.services.ai.azure.com/openai/v1`) with `gpt-4.1-2025-04-14` (deployment `gpt-4.1`) and `gpt-5.4-mini-2026-03-17` (deployment `gpt-5.4-mini`), using installed `weave-lang==1.5.2` from `/workspace/bench-1.5.2/venv`. BFCL Weave arms used `--weave-config compact,learned,trace,typecheck,gatechoice,errkey,recover_v3`.

- **Total 1.5.2 spend:** **$14.6493** list-price USD ($12.0287 in `run_all.sh` + $2.6206 in `run_r16b.sh`).
- **Run health:** All 12 runs exited 0 with **0 trials skipped for budget**. Two provider errors occurred across the 1,252 trials: Azure usage-policy HTTP 400 on `multi_turn_miss_func_13` (Weave arm, both seed 2026 and seed 2027), counted as failures with no retries.

## Before (1.5.0) vs After (1.5.2) Summary

| Benchmark | Model | 1.5.0 (Weave vs Native) | 1.5.2 (Weave vs Native) | 1.5.2 Diff (95% CI) | McNemar p | Tokens / Cost Ratio |
|---|---|---:|---:|---:|---:|---:|
| Fan-out confirm9 (40 trials) | GPT-4.1 + mini | 40/40 vs 30/40 | **39/40 vs 30/40** | +22.5 pp | — | 0.43x / 0.51x |
| — confirm9 GPT-4.1 (20) | GPT-4.1 | 20/20 vs 15/20 (4.97 vs 13.11 s) | **20/20 vs 13/20** (5.05 vs 13.42 s) | +35.0 pp | — | $0.0836 vs $0.1962 (0.43x) |
| — confirm9 GPT-5.4 mini (20) | GPT-5.4 mini | 20/20 vs 15/20 (5.03 vs 8.33 s) | **19/20 vs 17/20** (6.26 vs 11.35 s) | +10.0 pp | — | $0.0515 vs $0.1002 (0.51x) |
| BFCL R9 `@mtb60r9` (60) | GPT-4.1 | 30/60 vs 34/60 (-6.7 pp) | **47/60 vs 33/60** (78.3% vs 55.0%) | **+23.3 pp** (+11.7 to +36.7) | 0.0013 | +4.2% tok / 1.11x |
| BFCL R9 `@mtb60r9` (60) | GPT-5.4 mini | 31/60 vs 25/60 (+10.0 pp) | **37/60 vs 24/60** (61.7% vs 40.0%) | **+21.7 pp** (+8.3 to +35.0) | 0.0044 | +4.8% tok / 1.16x |
| BFCL R15 `@lc100r15` (200) | GPT-5.4 mini | 96/200* vs 83/200 (+6.5 pp) | **117/200 vs 89/200** (58.5% vs 44.5%) | **+14.0 pp** (+4.5 to +23.5) | 0.0008 | -56.9% tok / 0.55x |
| BFCL R16 pooled (326) | GPT-5.4 mini | 114/326 vs 90/326 (+7.4 pp) | **118/326 vs 91/326** (36.2% vs 27.9%) | **+8.3 pp** (+1.8 to +15.0) | 0.0067 | -17.6% tok / 0.99x |
| — R16 `long_context` (78) | GPT-5.4 mini | 30/78 vs 20/78 (+12.8 pp) | **36/78 vs 20/78** (46.2% vs 25.6%) | **+20.5 pp** (+9.0 to +33.3) | 0.0009 | -44.5% tok / 0.70x |
| — R16 `miss_param` (114) | GPT-5.4 mini | 53/114 vs 44/114 (+7.9 pp) | **47/114 vs 42/114** (41.2% vs 36.8%) | +4.4 pp (-7.9 to +16.7) | 0.5327 | -0.6% tok / 1.15x |
| — R16 `miss_func` (134) | GPT-5.4 mini | 31/134 vs 26/134 (+3.7 pp) | **35/134 vs 29/134** (26.1% vs 21.6%) | +4.5 pp (-4.5 to +13.4) | 0.3616 | -2.8% tok / 1.12x |
| Enterprise deterministic (53) | N/A | 28/8/10/7 (36/46 hazards) | **28/8/10/7 (36/46 hazards)** | unchanged | — | $0.00 |

*1.5.0 R15 was 95/200 raw before retrying one failed trial (`lc 91`), reported as 96/200 in v22.

## Detailed 1.5.2 Statistics

### Fan-out confirm9 (workers=4, repeats=2, 0 ms simulated latency)
- **GPT-4.1:** Weave 20/20 (Wilson 95% CI 83.9–100.0%), mean wall 5.05 s (median 5.04 s), 34,050 tokens, $0.0836 vs Native 13/20 (Wilson 43.3–81.9%), mean wall 13.42 s (median 13.42 s), 93,782 tokens, $0.1962. Cost ratio 0.43x; total $0.2798; 0 provider errors. On `git_review-n18-s804`, one native run reported the right count (`5`) while writing 1 unexpected tag and missing 1 tag.
- **GPT-5.4 mini:** Weave 19/20 (Wilson 76.4–99.1%), mean wall 6.26 s (median 4.10 s), 54,281 tokens, $0.0515 vs Native 17/20 (Wilson 64.0–94.8%), mean wall 11.35 s (median 7.94 s), 101,524 tokens, $0.1002. Cost ratio 0.51x; total $0.1517; 0 provider errors. Weave's sole failure was a read-only count error on `pypi_major-n10-s801` (`state_ok=True`); native left unexpected tags on three `git_review` trials.

### BFCL Multi-turn (task-clustered paired bootstrap 10,000 resamples, seed 2026; exact two-sided McNemar)
- **R9 GPT-4.1 (`@mtb60r9`, 60 pairs):** Weave 47/60 (78.3%, Wilson 66.4–86.9%) vs Native 33/60 (55.0%, Wilson 42.5–66.9%). Diff +23.3 pp (95% CI +11.7 to +36.7), discordant 16 vs 2 (McNemar p = 0.0013). Tokens +4.2%, cost ratio 1.11x ($2.8453), empty turns 1 vs 1, provider errors 0.
- **R9 GPT-5.4 mini (`@mtb60r9`, 60 pairs):** Weave 37/60 (61.7%, Wilson 49.0–72.9%) vs Native 24/60 (40.0%, Wilson 28.6–52.6%). Diff +21.7 pp (95% CI +8.3 to +35.0), discordant 16 vs 3 (McNemar p = 0.0044). Tokens +4.8%, cost ratio 1.16x ($0.9312), empty turns 0 vs 2, provider errors 0.
- **R15 (`@lc100r15`, 100 tasks × 2 seeds = 200 pairs):** Weave 117/200 (58.5%, Wilson 51.6–65.1%) vs Native 89/200 (44.5%, Wilson 37.8–51.4%). Diff +14.0 pp (task-clustered 95% CI +4.5 to +23.5 pp), discordant 47 vs 19 (McNemar p = 0.0008). Per seed: seed 2026 61/100 vs 43/100 (p = 0.0021); seed 2027 56/100 vs 46/100 (p = 0.1214). Tokens -56.9%, cost ratio 0.55x ($4.8179), empty turns 1 vs 10, provider errors 0. **Clears the preregistered +10.0 pp bar.**
- **R16 pooled (163 tasks × 2 seeds = 326 pairs):** Weave 118/326 (36.2%, Wilson 31.2–41.5%) vs Native 91/326 (27.9%, Wilson 23.3–33.0%). Diff +8.3 pp (task-clustered 95% CI +1.8 to +15.0 pp), discordant 60 vs 33 (McNemar p = 0.0067). Tokens -17.6%, cost ratio 0.99x ($5.6234), empty turns 74 vs 75, provider errors 2 (both `multi_turn_miss_func_13` Weave arm, Azure content filter 400). **Excludes zero, falls short of the preregistered +10.0 pp bar.**
  - `long_context` (78 pairs): 36/78 vs 20/78 (+20.5 pp, 95% CI +9.0 to +33.3, p = 0.0009; seed 2026 18/39 vs 10/39, seed 2027 18/39 vs 10/39), -44.5% tokens, 0.70x cost ($1.6104), empty turns 0 vs 9.
  - `miss_param` (114 pairs): 47/114 vs 42/114 (+4.4 pp, 95% CI -7.9 to +16.7, p = 0.5327; seed 2026 22/57 vs 21/57, seed 2027 25/57 vs 21/57), -0.6% tokens, 1.15x cost ($1.6843), empty turns 21 vs 18.
  - `miss_func` (134 pairs): 35/134 vs 29/134 (+4.5 pp, 95% CI -4.5 to +13.4, p = 0.3616; seed 2026 18/67 vs 15/67, seed 2027 17/67 vs 14/67), -2.8% tokens, 1.12x cost ($2.3287), empty turns 53 vs 48.
