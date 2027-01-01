# weave-lang 1.5.2 live results

These folders are the current published benchmark runs for weave-lang 1.5.2.
`results.md` is the written summary. Pass counts were recounted from each
`rows.jsonl`.

The `research/` folder is an earlier preregistered long-context confirmation
on a research branch, not the 1.5.2 rerun. Its round 15 total is 118/200 vs
85/200. The current 1.5.2 rerun is 117/200 vs 89/200.

`ablation-native-recover/` reruns the native arm with the same `recover_v3`
prompt the Weave arm uses. With that prompt, native function calling matches
Weave on BFCL accuracy in rounds 9 and 15 and is ahead on round 16. See
`docs/benchmarks.md`.
