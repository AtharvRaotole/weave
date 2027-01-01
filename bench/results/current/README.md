# Current live results

These folders are the current published benchmark runs, made on the current Weave code.
Releases since these runs changed documentation only.
`results.md` is the written summary. Pass counts were recounted from each
`rows.jsonl`.

`ablation-native-recover/` reruns the native arm with the same `recover_v3`
prompt the Weave arm uses. With that prompt, native function calling matches
Weave on BFCL accuracy in rounds 9 and 15 and is ahead on round 16. See
`docs/benchmarks.md`.
