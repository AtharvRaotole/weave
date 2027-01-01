# Native function calling with the recover_v3 prompt (BFCL fairness ablation)

The published 1.5.2 BFCL Weave arm carries the `recover_v3` recovery prompt in
its `run_weave` tool description. The published native arm used BFCL's default
prompt. This ablation reruns only the native arm, with the exact `recover_v3`
text inserted once as a system message at the start of the conversation. The
published Weave and native rows in `bench/results/v152/` are reused for the
comparison.

- `prereg.md`: the plan, written before the runs, with two amendments that add round 16.
- `results_ablation.md`: the result tables.
- `analysis.txt`, `analysis.json`: full analysis output.
- `analyze_ablation.py`: reproduces `analysis.txt` from the committed rows.
  Run `python analyze_ablation.py` in this folder.
- `validation.json`: checks that each run used the published tasks and seeds,
  and that the captured requests carried the prompt.
- `spend.md`: list-price spend per run, $8.95 in total.
- `run_ablation.sh`, `run_r16_2027.py`: the commands that were run, with the
  local paths of the original machine.
- `r15/`, `r9-gpt41/`, `r9-gpt54mini/`, `r16/`: `run.json`, `rows.jsonl` and
  `traces.jsonl` for each run.

The runs used `--capture-requests`, which stores every request's messages and
tools in `traces.jsonl`. Those captured requests are left out of the committed
traces, because they repeat the full conversation on every call and make the
files about 30 times larger. The committed traces keep the same fields as the
earlier 1.5.2 traces. `run.json` still records `capture_requests: true`.

Harness: branch `ablation-native-recover-v3`, commit `5ab417e`, which adds
`--native-recover-v3` and `--capture-requests` to `bench/bfcl/run.py` on top of
`59526c0`.

Result: with the same prompt, native function calling matches Weave on BFCL
accuracy in rounds 9 and 15, and it is ahead on round 16 pooled over both
seeds (136/326 vs 118/326). On long conversations Weave uses far fewer tokens:
0.37x on round 15 and 0.43x on the round 16 long-context tasks.
