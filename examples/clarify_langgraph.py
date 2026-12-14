"""Turn a clarification tree into LangGraph interrupts. No model calls or live actions.

Install langgraph and run python examples/clarify_langgraph.py from a checkout.
"""
from typing import TypedDict

from langgraph.checkpoint.memory import InMemorySaver
from langgraph.graph import END, START, StateGraph
from langgraph.types import Command, interrupt

from clarify_order import build


class Review(TypedDict, total=False):
    status: str
    proposals: list


def make_graph(tree):
    # This example pins one immutable snapshot to one review. A production
    # host must invalidate it if the candidates or the policy change.
    def review(state):
        node = tree
        while node.status == "ask":
            # On resume LangGraph replays this node from the start. Only
            # the current question and allowed labels leave the host.
            answer = interrupt({"question": node.question.text, "options": list(node.options)})
            node = node.answer(answer)
        return {"status": node.status, "proposals": [
            {"tool": p.tool, "arguments": p.arguments} for p in node.proposals or ()
        ]}

    graph = StateGraph(Review)
    graph.add_node("review", review)
    graph.add_edge(START, "review")
    graph.add_edge("review", END)
    return graph.compile(checkpointer=InMemorySaver())


def scenario(answers, expected):
    graph = make_graph(build())
    config = {"configurable": {"thread_id": "one-review"}}
    result = graph.invoke({"status": "start"}, config)
    for answer in answers:
        prompt = result["__interrupt__"][0].value
        assert set(prompt) == {"question", "options"}
        print(prompt["question"], answer)
        result = graph.invoke(Command(resume=answer), config)
    assert "__interrupt__" not in result
    if expected is None:
        assert result["status"] == "blocked" and not result["proposals"]
    else:
        assert result["status"] == "stable"
        assert result["proposals"] == [{"tool": "route", "arguments": {"queue": expected}}]
    print(result)


if __name__ == "__main__":
    scenario(["Express"], "priority")
    scenario(["Standard", "East"], "East")
    scenario(["Other"], None)
