# Independent follow-up on live tool selection

The first model's field run suggests an upstream failure mode. An optimal
question tree cannot fix a misinterpreted action. This is a separate test
of tool selection with an external answer key. It cannot replace the
original field endpoint. Freeze before model inference or scoring.

Use Berkeley Function Calling Leaderboard v4 live multiple. The pinned
question and label Git blobs in ShishirPatil/gorilla are
b7c108f2edc86563fd3e1363e5f6fd961452d142 and
b2f4c71547d3a534e2e40231db14943bfa81cc74. The first record was inspected
for format and is excluded together with its tool set. Use a single user
message, 2 to 10 distinct tools, at most 1,200 user characters. Select
one request per distinct sorted set of tool names by ascending SHA256 of
"route72:" plus record id. Use the first 160 such distinct sets. Preserve
tool order. Score the exact ground-truth function name only, with misses
for invalid output. No tool is invoked. Do not distribute user messages.
This is not the official argument or full-call grade.

Use the same user text and tool name, first 240 description characters and
parameter names for every method. Compare a constrained Qwen3 1.7B selection
over the whole candidate set, BM25, EmbeddingGemma nearest neighbor,
and a selective route. Use Qwen3 with thinking disabled, temperature zero,
seed 7109. Reuse the matching full decision when the cascade defers. This
is a paired replay cost estimate. Count embedding time and tokens
separately, without treating them as free. Also report the simple policy
that shortcuts on top-choice agreement alone.

Primary selective rule: when BM25 and cosine independently pick the same
unique winner and its cosine advantage is at least 0.02, use that winner.
Otherwise use Qwen3. This is a suggestion only, never authority to execute
a tool. The main test is at least 30% fewer generative tokens than Qwen3
on every request, with the paired bootstrap 95% lower accuracy difference
above -5 percentage points. Compare with the most accurate control too.
For an accuracy superiority claim use +5 points and a positive lower
bound against the strongest control including the simple policy. Bootstrap
10,000 paired resamples of whole tool sets with seed 7209 and reselect
the strongest comparator on each resample. Report null or negative results.
