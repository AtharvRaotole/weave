# CLEAN3 — 11 open models (n=21)

- Suite hash: `58db57313f76f04a` (seeds 921–923, doubled sizes).
- Provider: local Ollama.
- Rows: `rows.jsonl` (1386 trials).

Pass / Wilson 95% CI. Gemma3 `native` and `weave` are HTTP 400 on every trial
(Ollama: model does not support tools) and are marked **N/A**, not 0.

| model | loom_bare | loom | loom3 | native | weave |
| --- | ---: | ---: | ---: | ---: | ---: |
| qwen2.5:7b | 15/21 | 15/21 | 16/21 | 0/21 | 0/21 |
| qwen2.5:14b | 21/21 | 21/21 | 21/21 | 0/21 | 1/21 |
| llama3.1:8b | 18/21 | 18/21 | 18/21 | 0/21 | 9/21 |
| gemma3:12b | 16/21 | 16/21 | 18/21 | N/A | N/A |
| mistral:7b | 10/21 | 9/21 | 9/21 | 0/21 | 0/21 |
| mistral-small:24b | 21/21 | 21/21 | 21/21 | 0/21 | 13/21 |
| qwen3:1.7b | 12/21 | 12/21 | 14/21 | 0/21 | 0/21 |
| qwen3:4b-instruct-2507-q4_K_M | 15/21 | 15/21 | 15/21 | 0/21 | 12/21 |
| qwen3:8b | 21/21 | 21/21 | 21/21 | 0/21 | 0/21 |
| qwen3:14b | 21/21 | 21/21 | 21/21 | 1/21 | 0/21 |
| qwen3:30b-a3b-instruct-2507-q4_K_M | 21/21 | 21/21 | 21/21 | 0/21 | 18/21 |

On 10 of 11 models, `loom_bare` and `loom` match exactly (McNemar discordant=0,
p=1.0). On mistral:7b, bare wins one discordant trial (p=1.0). Native tool
calling stays near zero; the plain-text channel is the main win on CLEAN3.
