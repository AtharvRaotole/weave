# Direct LangChain selector comparison

Secondary comparison on the [same 160 requests](route-protocol.md), specified
after observing 122 eligible shortcuts, before scoring them or running
LangChain. The original decision criteria and all predictions remain fixed.

Use the published LangChain 1.6.0 LLMToolSelectorMiddleware with max_tools=1,
its default prompt and retries, on the same Qwen3 1.7B as in the primary
experiment. Use ChatOllama with reasoning disabled, temperature zero, seed
7109 and context 4096. Permit 256 output tokens for LangChain's array of
full tool names. Give each inert tool the same name and short document.
Log the filtered tool list at the middleware boundary. Empty selections,
malformed outputs and incorrect names count as misses. No agent execution
or tool invocation follows selection.

Compare the original Qwen cascade to the standalone middleware. Also test the
same router with LangChain itself as the fallback, reusing its actual selection
for that request. Report all calls, model input and output tokens, embedding
work and the accuracy difference with the paired 10,000-draw bootstrap. For
context report the gap of the original Qwen cascade to the best control in
the expanded set, including direct LangChain. Preserve all earlier results
even if this comparison changes the recommendation. We are evaluating a
one-tool routing subproblem. A selector that returns an empty set on purpose
is counted as a miss because each request has one known answer.
