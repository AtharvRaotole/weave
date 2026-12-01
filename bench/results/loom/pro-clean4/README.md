# CLEAN4 locked set — Loom3.1c (`loom4c`)

- Suite hash: `7ec26e1164794015` (seeds 931–933, doubled sizes; 21 tasks).
- Provider: local Ollama, temperature 0.
- Rows: `rows.jsonl` (189 trials = 3 models × 3 arms × 21).
- Arms: `loom4c`, `loom3`, `loom_bare`.

Pass / Wilson 95% CI (from `rows.jsonl`):

| model | loom4c | loom3 | loom_bare |
| --- | ---: | ---: | ---: |
| qwen2.5:7b | 21/21 (0.845–1.000) | 19/21 (0.711–0.973) | 16/21 (0.549–0.894) |
| llama3.1:8b | 21/21 (0.845–1.000) | 18/21 (0.654–0.950) | 18/21 (0.654–0.950) |
| gemma3:12b | 21/21 (0.845–1.000) | 19/21 (0.711–0.973) | 17/21 (0.600–0.923) |

Exact McNemar (wins/losses for first arm, two-sided):

| comparison | qwen2.5:7b | llama3.1:8b | gemma3:12b |
| --- | --- | --- | --- |
| loom4c − loom3 | 2/0, p=0.5000 | 3/0, p=0.2500 | 2/0, p=0.5000 |
| loom4c − loom_bare | 5/0, p=0.0625 | 3/0, p=0.2500 | 4/0, p=0.1250 |

First locked-set gain of Loom3.1c over the plain-text harness on these three
local models. No frontier runs in this file.
