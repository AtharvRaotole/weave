# Loom overnight results (local Ollama)

Raw trial rows from Atharv's MacBook Pro overnight runs. Pass rates below
were recomputed from the committed `rows.jsonl` files (Wilson 95% CI;
exact two-sided McNemar on paired tasks). No frontier models.

## CLEAN4 (locked, hash `7ec26e1164794015`, seeds 931–933, n=21)

Source: `pro-clean4/rows.jsonl`. Arms: `loom4c` (Loom3.1c), `loom3`, `loom_bare`.

| model | loom4c | loom3 | loom_bare |
| --- | ---: | ---: | ---: |
| qwen2.5:7b | **21/21** (0.85–1.00) | 19/21 (0.71–0.97) | 16/21 (0.55–0.89) |
| llama3.1:8b | **21/21** (0.85–1.00) | 18/21 (0.65–0.95) | 18/21 (0.65–0.95) |
| gemma3:12b | **21/21** (0.85–1.00) | 19/21 (0.71–0.97) | 17/21 (0.60–0.92) |

McNemar (`loom4c` − baseline), discordant pairs only:

| model | vs loom3 | vs loom_bare |
| --- | --- | --- |
| qwen2.5:7b | +2/−0, p=0.50 | +5/−0, p=0.0625 |
| llama3.1:8b | +3/−0, p=0.25 | +3/−0, p=0.25 |
| gemma3:12b | +2/−0, p=0.50 | +4/−0, p=0.125 |

Point estimates favour `loom4c` on all three models; with n=21 the
discordant counts are too small for conventional significance.

## CLEAN3 (hash `58db57313f76f04a`, seeds 921–923, n=21 × 11 models)

Source: `pro-clean3/rows.jsonl`. On most models `loom_bare` ties `loom`
exactly (McNemar p=1.0). Native tool calling is near 0. Gemma3
`native`/`weave` returned HTTP 400 for all 21 trials each ("does not
support tools") and are **not scored as 0** — see `pro-clean3/README.md`.

## Other

- `pro-clean/`: earlier CLEAN suite (seeds 901–903), 11 models.
- `dev4/`: DEV seeds only (tuning; not a locked claim).
- `20261201T041143Z-clean-ollama-qwen2.5_1.5b/`: earlier 1.5B CPU run on CLEAN.
