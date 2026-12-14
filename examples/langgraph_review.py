# /// script
# requires-python = ">=3.10,<3.14"
# dependencies = ["weave-lang>=1.3,<2", "langgraph==1.2.22", "langchain-core==1.8.1"]
# ///
"""Review a whole Weave script in LangGraph. Run with uv run examples/langgraph_review.py.

Offline after installation. No model, credentials or external writes. A fixed proposal
stands in for the source argument of a model's run_weave tool call.
"""

from typing import TypedDict
from uuid import uuid4

import weave
from weave.agent_tool import echo_last_expression
from langgraph.checkpoint.memory import InMemorySaver
from langgraph.graph import END, START, StateGraph
from langgraph.types import Command, interrupt


class State(TypedDict, total=False):
    source: str
    request: dict
    output: str


def review_graph(functions):
    """Build a review graph around a fixed set of trusted, stateless tools."""
    def preview(state):
        # Match run()'s REPL echo even on PyPI 1.3.0, where plan() skipped it.
        source = echo_last_expression(state["source"])
        plan = weave.WeaveTool(functions).plan(source)
        return {"request": {"source": source, "plan": plan}}

    def review(state):
        # Resume uses the same source and plan from the checkpoint. LangGraph
        # restarts this node, so never run tools above the interrupt.
        request = state["request"]
        plan = request["plan"]
        if plan["may_write"] and interrupt(request) != "approve":
            return {"output": "Rejected. No tools ran."}

        # Keep interrupt outside approve=, where exceptions become refusals.
        def approved(actual):
            return plan["may_write"] and actual == plan

        runner = weave.WeaveTool(functions, approve=approved)
        if runner.plan(request["source"]) != plan:
            return {"output": "Plan changed. Request a fresh review."}
        return {"output": runner.run(request["source"])}

    graph = StateGraph(State)
    graph.add_node("preview", preview)
    graph.add_node("review", review)
    graph.add_edge(START, "preview")
    graph.add_edge("preview", "review")
    graph.add_edge("review", END)
    return graph.compile(checkpointer=InMemorySaver())


def main():
    calls = []

    @weave.declare(effect="read", arity=1)
    def gh_issues(repo):
        """Return mock issues."""
        calls.append(("read", repo))
        return [41, 46, 52]

    @weave.declare(effect="irreversible", arity=2)
    def post_slack(channel, text):
        """Simulate a Slack post in memory."""
        calls.append(("post", channel))

    draft = """\
repos = ["acme/api", "acme/web", "acme/cli"]
counts = [len(gh_issues(r)) for r in repos]
report = f"{sum(counts)} open issues across {len(repos)} repos"
print(report)
"""
    proposal = draft + 'posted = post_slack("#general", report)\n'
    graph = review_graph([gh_issues, post_slack])
    for decision in ("reject", "approve"):
        calls.clear()
        config = {"configurable": {"thread_id": str(uuid4())}}
        paused = graph.invoke({"source": proposal}, config)
        request = paused["__interrupt__"][0].value
        assert request["source"] == proposal and calls == []
        print(request["plan"]["text"].rstrip())
        print("Before review:", len(calls), "calls")
        # In an app this decision must come from a trusted reviewer, never the agent.
        result = graph.invoke(Command(resume=decision), config)
        print(decision, "->", result["output"].strip(), f"({len(calls)} calls)")
        if decision == "reject":
            assert calls == [] and result["output"].startswith("Rejected")
        else:
            assert len(calls) == 4 and calls[-1] == ("post", "#general")

    calls.clear()
    config = {"configurable": {"thread_id": str(uuid4())}}
    result = graph.invoke({"source": draft}, config)
    assert "__interrupt__" not in result and len(calls) == 3
    assert result["output"].strip() == "9 open issues across 3 repos"
    print("Read-only ->", result["output"].strip(), "(3 reads, no review)")


if __name__ == "__main__":
    main()
