#!/usr/bin/env python3
"""Run bench.v4.run against Azure AI Foundry /openai/v1/responses without modifying the repo."""
import sys
from bench.v4 import providers, run as v4_run

DEPLOYMENTS = {
    "gpt-4.1-2025-04-14": "gpt-4.1",
    "gpt-5.4-mini-2026-03-17": "gpt-5.4-mini",
}

providers.PROVIDERS["openai"] = {
    "base": "https://atharvraotole-4504-resource.services.ai.azure.com/openai/v1",
    "env": "AZURE_OPENAI_API_KEY",
}

_orig_responses_payload = providers.ChatClient.responses_payload

def _azure_responses_payload(self, messages, tools):
    body = _orig_responses_payload(self, messages, tools)
    body["model"] = DEPLOYMENTS.get(body["model"], body["model"])
    return body

providers.ChatClient.responses_payload = _azure_responses_payload

if __name__ == "__main__":
    v4_run.main()
