# Exploratory replay of both changes together

The original field comparison exposed 53 workflow selection failures.
After completing the independent routing comparison, apply the same fixed
recommendation rule to the same 57 original task prompts. This is an
exploratory diagnosis on six known templates, with no new holdout and no
new test of statistical significance.

Use the exact three workflow descriptions from the LangGraph agent,
including the names and in the same order. Embed the full original user
message and these descriptions using the BFCL study format. Do not change
the catalogs, thresholds, labels or any model response. On deferral, retain
the selected workflow from each model. Compare to the original decisions,
always taking the lexical winner and always taking the embedding winner.
Keep the original catalog choice. Compute agreement with the correct policy,
then correct resolution on the same hidden targets under the two-question
bounded tree, with the same reference guard. Rebuild each tree after
changing policy. Do not replay the old agent's follow-up choices under a
different policy. Record improvements and regressions separately. Publish
the results even if the transfer makes decisions worse.
