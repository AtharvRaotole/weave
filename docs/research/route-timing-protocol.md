# Repeat the tool selection test with a running clock

The paired replay saved Qwen calls at the same aggregate accuracy. This
follow-up is an engineering check, using the same requests a second time.
It is neither a fresh holdout nor a latency guarantee.

On the same local machine and dedicated Ollama server, unload all test models
before each arm. Run the selective batch first, then the direct Qwen batch.
Use the same prompts, order and settings. Time from the first inference
request through completion using a monotonic clock including loads, HTTP,
embedding all tool descriptions and requests, lexical scoring and all
fallback calls. Exclude dataset loading, unloading between arms and grading.
Use no saved predictions or embedding cache. Send one request at a time.
Group all embedding calls before generation so that two models do not need
to fit simultaneously. This is batch completion time. Compare exact names,
token counts and per-record selection consistency with the first run. Keep
both runs even if the speed or accuracy result changes.
