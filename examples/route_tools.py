"""Try tool selection with fixed cosine scores and no model or network."""

from weave.routing import recommend

TOOLS = {
    "receipt": "receipt(order_id) Fetch an invoice for an order",
    "tracking": "tracking(order_id) Look up package delivery progress",
}


def shortlist(query, scores, full_selector):
    """Accept a recommendation or give the original catalog to the normal selector."""
    review = recommend(query, TOOLS, scores)
    if review.suggestion is None:
        return full_selector(query, TOOLS)
    return [review.suggestion]


if __name__ == "__main__":
    calls = []

    def fallback(query, tools):
        calls.append(query)
        # A real host might use LangChain's LLMToolSelectorMiddleware here.
        # This offline example keeps both choices for review.
        return list(tools)

    strong = shortlist("Find my invoice", {"tracking": 0.13, "receipt": 0.56}, fallback)
    assert strong == ["receipt"] and not calls
    weak = shortlist("Check delivery", {"tracking": 0.52, "receipt": 0.51}, fallback)
    assert weak == list(TOOLS) and calls == ["Check delivery"]
    print("Invoice shortlist", strong)
    print("Delivery needs review", weak)
    print("No tools executed.")
