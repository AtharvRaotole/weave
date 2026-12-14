# Tool suggestions before a model call

A host with a small catalog may already have a similarity score for every
tool. The experimental Python function `weave.routing.recommend` checks
those scores against the terms in a user's request. It needs no model
package, stores nothing and never calls a tool. Try
[`python examples/route_tools.py`](../examples/route_tools.py) after building
the branch wheel.

```python
from weave.routing import recommend

catalog = {
    "receipt": "receipt(order_id) Fetch an invoice for an order",
    "tracking": "tracking(order_id) Look up package delivery progress",
}
# In production use cosine scores from the same query and catalog.
review = recommend("Find my invoice", catalog, {"tracking": 0.13, "receipt": 0.56})
assert review.suggestion == "receipt"
review = recommend("Check delivery", catalog, {"tracking": 0.52, "receipt": 0.51})
assert review.suggestion is None
```

1. Include only tools the user can access. Supply meaningful names, argument
   names and descriptions in the text. Use the same version of the catalog
   when computing scores and when presenting a suggestion.
2. Pass a mapping of tool names to finite cosine scores. An ordered sequence
   matching the catalog's insertion order is supported too. Prefer names
   if the service might reorder results. The function expects at least two
   candidates, each with a score.
3. A suggestion requires a unique top BM25 score, a unique top cosine score,
   the same winner and a cosine gap of at least `min_margin` (default 0.02).
   The gap measures separation from the runner-up. It is not a probability.
   `lexical` and `semantic` are diagnostic rankings, including ties.
4. If `suggestion is None`, send the **original full catalog** to the
   usual selector. Prefer that path from the start if multiple tools may
   be needed or no tool might apply. The experiment included exactly one
   applicable tool in every catalog.
5. Always check arguments, user intent, current state and authorization
   independently. A matching name is insufficient for a write. Keep the
   existing approval path in place. An embedding service may receive private
   text, so use a permitted provider and scope caches per tenant.

Start in shadow mode. Measure how often the shortcut changes a correct
choice into an incorrect one, which writes it would have affected, and how
much embedding and generation work the host actually does. The
[paired trials](research/field-results.md) used small catalogs and local
models. Their margin is a starting point for independent evaluation.
