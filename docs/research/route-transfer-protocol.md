# Additional controls for the tool selection study

This is a secondary comparison, separate from the [original decision rule](route-protocol.md).
Specified while the Qwen calls were running, before aggregate scoring.
Use the same 160 requests with no changes to sampling, prompts or cutoffs.

1. Run Llama 3.2 3B on all requests with the same parameters as Qwen.
   Compare to deferring to Llama on the same fixed set of disagreements and
   low margins. Report both models even if only one works.
2. Include reciprocal rank fusion of BM25 and EmbeddingGemma (one-based
   ranks, equal weights, constant 60, stable catalog order on ties).
3. Report each cascade's accuracy gap to the best of the original controls,
   direct Llama, simple agreement with Llama fallback and rank fusion. Use
   the same resampling method. Neither cascade is a control in this table.

Question text, model outputs and embedding scores remain local. Publish
only numerical predictions, timings, usage, identifiers and correctness
data. No official leaderboards or comparisons to proprietary systems.
