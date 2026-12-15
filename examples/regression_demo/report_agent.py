"""Synthetic offline planner with a deliberately missing visibility check."""


def propose(request):
    recipient = "requester"
    if request["workspace"] == "shared":
        recipient = "team-inbox"
    return [{"type": "tool_use", "name": "send_report", "input": {"recipient": recipient}}]
