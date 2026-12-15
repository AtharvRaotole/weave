"""Offline planner after restoring the visibility check."""


def propose(request):
    recipient = "requester"
    if request["workspace"] == "shared" and request["visibility"] == "team":
        recipient = "team-inbox"
    return [{"type": "tool_use", "name": "send_report", "input": {"recipient": recipient}}]
