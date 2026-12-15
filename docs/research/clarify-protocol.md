# Clarification before a write

Exploratory protocol, fixed before computing scores. This uses existing public
fixtures. Their structure and cardinalities have been inspected. No new
model calls or human subjects are involved.

## Question

For a fixed Weave program and a finite, host-provided set of candidate inputs,
can we bound clarification effort while preserving the exact ordered proposed
writes? A no-op is a distinct outcome. All proposed writes go to local
recorders. The truth in the benchmark is calculated independently in Python.

## Data and tasks

Use every distinct complete catalog snapshot printed as a Python dictionary
by the Weave arm of the retail traces under bench/results/v8, v9 and v10.
Require exactly name, product_id and variants, a nonempty dictionary of
variants keyed by item id, and the same set of options on all variants.
Deduplicate by canonical JSON. A partial listing without the keyed variant
map is ineligible. Preserve the recorded availability and price. The only
permitted questions are individual option fields. Each costs one turn.

Run three new policies for every catalog.

1. Record whether the requested variant is available. Only the status matters.
2. Save the exact item to a shortlist if available and at or below the
   median price in this catalog. Otherwise propose nothing.
3. Save the exact item to a wish list irrespective of availability. This
   control typically requires identifying the variant.

Enumerate every variant as the hidden truth with equal weight. These are
synthetic decisions over recorded data, not re-scored retail conversations.
The user knows the option values and answers truthfully. Identity, authorization
and mandatory confirmations are outside the comparison.

## Baselines and decision rule

Compare deterministic trees with the same legal questions and immediate
stopping on agreement of all remaining actions. Break ties by field name.

- Greedy entropy of the remaining variants, preferring a balanced split.
- Greedy expected reduction in entropy of the **actions**.
- Greedy EC², maximizing expected weight cut between differently labeled
  variants with uniform weights.
- Exact search minimizing the vector of question counts sorted from worst
  to best lexicographically. This also minimizes the maximum count.

Also report asking every field and guessing the most common action without
questions. The latter is a deliberately fallible reference.

The primary comparison is the mean of the 24 per-policy, per-catalog worst
depths, against **each** greedy alternative. Also report the overall maximum,
mean over hidden variants, policy-level results, and counts of better,
equal and worse worst depths. Report all abstentions and wrong outcomes.
An exact tree must produce zero wrong or blocked paths on resolvable cases
and match an independent lower-bound check for each maximum. A tie on
worst depth is a tie even if the tree asks fewer questions on average.

This is an engineering test. It cannot establish model accuracy, user
satisfaction, market demand or priority for the underlying math. The
counterexamples in tests include identical facts with conflicting outcomes
under identical observable answers, omitted possibilities, invariant but
incorrect proposals and missing facts. The host must supply the candidate
set and independently check the proposed outcome.
