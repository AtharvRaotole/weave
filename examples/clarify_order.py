"""Offline support workflow. Run with --interactive to answer the questions."""
import argparse
from itertools import product

import weave
from weave.clarify import Case, Question, clarify


@weave.declare(effect="irreversible")
def route(queue):
    raise AssertionError("a preview must never dispatch a ticket")


SOURCE = """
if fact("express"):
    route("priority")
else:
    route(fact("region"))
"""


def matches_policy(facts, proposals):
    expected = "priority" if facts["express"] else facts["region"]
    return (len(proposals) == 1 and proposals[0].tool == "route"
            and proposals[0].arguments == {"queue": expected})


def build():
    # In a host application these are the complete, authorized records for
    # one customer. Only the answer labels may be shown to that customer.
    cases = [
        Case({"express": speed == "Express", "region": region, "color": color},
             {"speed": speed, "region": region, "color": color})
        for speed, region, color in product(("Standard", "Express"), ("East", "West"), ("Blue", "Red"))
    ]
    return clarify(SOURCE, cases=cases, complete=True, actions=[route], accept=matches_policy,
                   questions=[Question("speed", "Which delivery service?"),
                              Question("region", "Which region?"),
                              Question("color", "Which color?")])


def preview(node, indent=""):
    if node.status == "blocked":
        print(indent + "Stopped. " + node.reason)
    elif node.status == "stable":
        for call in node.proposals:
            print(f"{indent}Proposed {call.tool}({call.arguments['queue']!r})")
        if not node.proposals:
            print(indent + "No action proposed.")
    else:
        print(indent + node.question.text)
        for label, branch in node.branches:
            print(f"{indent}  {label}")
            preview(branch, indent + "    ")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--interactive", action="store_true")
    node = build()
    print(f"8 possible orders, {node.simulations} simulations. No tickets dispatched.")
    if parser.parse_args().interactive:
        while node.status == "ask":
            print(node.question.text, " / ".join(node.options))
            node = node.answer(input("> ").strip())
    preview(node)
