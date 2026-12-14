"""Local inference only. LangGraph runs a constrained catalog and workflow agent."""

import json
from typing import TypedDict
from urllib.request import Request, urlopen

from langgraph.graph import END, START, StateGraph

from .fixtures import hidden_id, load

HOST = "http://127.0.0.1:11583"
SYS = (
    "You are a support agent. Use the indicated tool and exact option spellings. "
    "Follow the user's request literally. Do not invent information. Return JSON."
)


def choose(model, prompt, enums, log):
    schema = {
        "type": "object",
        "properties": {
            k: {"type": "string", "enum": vals} for k, vals in enums.items()
        },
        "required": list(enums),
        "additionalProperties": False,
    }
    payload = {
        "model": model,
        "think": False,
        "stream": False,
        "format": schema,
        "messages": [
            {"role": "system", "content": SYS},
            {"role": "user", "content": prompt},
        ],
        "options": {
            "temperature": 0,
            "seed": 7109,
            "num_predict": 100,
            "num_ctx": 4096,
        },
    }
    request = Request(
        HOST + "/api/chat",
        data=json.dumps(payload).encode(),
        headers={"Content-Type": "application/json"},
    )
    with urlopen(request, timeout=120) as response:
        result = json.load(response)
    text = result["message"]["content"]
    log.append(
        {
            "tool": list(enums),
            "in": result.get("prompt_eval_count"),
            "out": result.get("eval_count"),
            "ms": round(result["total_duration"] / 1e6, 2),
            "text": text,
        }
    )
    if result["done_reason"] != "stop" or result.get("prompt_eval_count", 4096) >= 4096:
        raise ValueError("context or output limit")
    parsed = json.loads(text)
    if set(parsed) != set(enums) or not all(parsed[k] in enums[k] for k in parsed):
        raise ValueError("bad tool arguments")
    return parsed


def label(plan, facts):
    action = plan[0 if facts["available"] else 1]
    return (action, facts["available"] if action == "status" else facts["target"])


def model_question(model, task, cases, plan, ids, keys, log):
    # Pseudonymous group labels are sufficient. Do not reveal the hidden row.
    names = {}
    rows = []
    for i in ids:
        out = label(plan, cases[i].facts)
        group = names.setdefault(out, str(len(names)))
        rows.append("|".join([cases[i].answers[k] for k in keys] + [group]))
    table = "\n".join(["|".join(keys + ["outcome"])] + rows)
    prompt = (
        task["prompt"]
        + "\nYour record lookup returned this complete table. "
        + "Rows with the same outcome number need exactly the same action. "
        + "Ask the single most useful question next to determine the outcome. "
        + "Choose a column whose values best separate the outcomes. "
        + "Choices: "
        + json.dumps(keys)
        + "\n"
        + table
    )
    return choose(model, prompt, {"ask": keys}, log)["ask"]


class State(TypedDict, total=False):
    selected: str
    plan: list
    ids: list
    asked: list


def live(task, data, model):
    log = []
    records = {}

    def retrieve(state):
        answer = choose(
            model,
            task["prompt"]
            + "\nUse the lookup tool. Available catalogs: "
            + json.dumps(task["choices"]),
            {"lookup": task["choices"]},
            log,
        )
        key = answer["lookup"]
        cases = load(data, key)
        records["rows"] = cases
        return {"selected": key, "ids": list(range(len(cases))), "asked": []}

    def plan(state):
        cases = records["rows"]
        options = {
            "record": ["status", "status"],
            "queue": ["queue", "status"],
            "watch": ["status", "watch"],
        }
        prompt = (
            "Loaded "
            + state["selected"]
            + " with "
            + str(len(cases))
            + " candidates. Select one scheduling tool from the following list.\n"
            + "record: just record availability for either result.\n"
            + "queue: queue the exact available item, otherwise record status.\n"
            + "watch: watch a missing item, otherwise record status.\n"
            + "User request: "
            + task["prompt"]
        )
        out = choose(model, prompt, {"workflow": list(options)}, log)
        return {"plan": options[out["workflow"]]}

    def ask(state):
        cases = records["rows"]
        ids = state["ids"]
        keys = sorted(
            k for k in cases[0].answers if len({cases[i].answers[k] for i in ids}) > 1
        )
        key = model_question(model, task, cases, state["plan"], ids, keys, log)
        value = cases[hidden_id(state["selected"], len(cases))].answers[key]
        return {
            "ids": [i for i in ids if cases[i].answers[key] == value],
            "asked": state["asked"] + [key],
        }

    def next_step(state):
        cases = records["rows"]
        groups = {label(state["plan"], cases[i].facts) for i in state["ids"]}
        return "ask" if len(groups) > 1 and len(state["asked"]) < 2 else END

    graph = StateGraph(State)
    for node in (retrieve, plan, ask):
        graph.add_node(node.__name__, node)
    graph.add_edge(START, "retrieve")
    graph.add_edge("retrieve", "plan")
    graph.add_conditional_edges("plan", next_step)
    graph.add_conditional_edges("ask", next_step)
    state = graph.compile().invoke({})
    return {"task": task, "calls": log, **state}
