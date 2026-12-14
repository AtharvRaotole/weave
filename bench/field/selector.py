"""Run LangChain's real selector on inert tools. Only numerical predictions are saved."""

from __future__ import annotations

import json
import sys
from pathlib import Path

from langchain.agents.middleware import LLMToolSelectorMiddleware, ModelRequest
from langchain_core.callbacks import BaseCallbackHandler
from langchain_core.messages import HumanMessage
from langchain_core.tools import Tool
from langchain_ollama import ChatOllama

from .agent import HOST
from .route_infer import records
from .route_score import keyed, verify_inputs


def inert(*args, **kwargs):
    raise AssertionError("a dataset tool must never run")


class Meter(BaseCallbackHandler):
    raise_error = True

    def __init__(self):
        self.calls = []

    def on_llm_end(self, response, **kwargs):
        msg = response.generations[0][0].message
        usage = msg.usage_metadata
        self.calls.append(
            {
                "in": usage["input_tokens"],
                "out": usage["output_tokens"],
                "ms": msg.response_metadata["total_duration"] / 1e6,
            }
        )


def select(query, docs):
    meter = Meter()
    model = ChatOllama(
        model="qwen3:1.7b",
        base_url=HOST,
        temperature=0,
        seed=7109,
        num_ctx=4096,
        num_predict=256,
        reasoning=False,
        callbacks=[meter],
    )
    request = ModelRequest(
        model=model,
        messages=[HumanMessage(content=query)],
        tools=[
            Tool(name=name, description=desc, func=inert) for name, desc in docs.items()
        ],
    )
    selector = LLMToolSelectorMiddleware(max_tools=1)
    selected = []

    def capture(req):
        selected.extend(list(docs).index(t.name) for t in req.tools)

    try:
        selector.wrap_model_call(request, capture)
        status = "selected" if len(selected) == 1 else "empty"
    except ValueError:
        if not meter.calls:
            raise
        status = "invalid"
    if not meter.calls:
        raise RuntimeError("expected a measured model call")
    return {
        "index": selected[0] if status == "selected" else -1,
        "status": status,
        "usage": meter.calls,
    }


def main(root):
    verify_inputs(root)
    path = root / "selector.jsonl"
    done = keyed(path) if path.exists() else {}
    for i, (key, query, docs) in enumerate(records(root), 1):
        if key in done:
            continue
        result = select(query, docs)
        with path.open("a") as stream:
            stream.write(json.dumps({"id": key, **result}) + "\n")
        if i % 10 == 0:
            print("selector", i, flush=True)


if __name__ == "__main__":
    main(Path(sys.argv[1]))
