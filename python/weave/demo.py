# /// script
# requires-python = ">=3.9,<3.14"
# dependencies = ["weave-lang>=1.3,<2"]
# ///
"""Run with Python after installing weave-lang, or with uv run. No key or network calls."""

import weave

# Two possible scripts from an agent asked to draft an issue report.
DRAFT = """\
repos = ["acme/api", "acme/web", "acme/cli"]
counts = [len(gh_issues(r)) for r in repos]
report = f"{sum(counts)} open issues across {len(repos)} repos"
print(report)
"""
PROPOSAL = DRAFT + 'post_slack("#general", report)\n'


def main():
    calls = []

    @weave.declare(effect="read", arity=1)
    def gh_issues(repo):
        """Return open issues for one repo. Replace this mock with your own read."""
        calls.append(("read", repo))
        return [41, 46, 52]

    @weave.declare(effect="irreversible", arity=2)
    def post_slack(channel, text):
        """Record a simulated post. Never sends a message."""
        calls.append(("post", channel))

    def review(plan):
        print(plan["text"].rstrip())
        return "Draft only. Remove the post and print the report"

    tool = weave.WeaveTool([gh_issues, post_slack], approve=review)
    print("Task: Draft an issue report. All tools are simulated.\n")
    print("1. The proposed script also posts to Slack.\n" + PROPOSAL)
    refusal = tool.run(PROPOSAL)
    print(refusal.strip())
    print(f"Tool calls made: {len(calls)}")
    if calls or not refusal.startswith("[not approved]"):
        raise RuntimeError("Expected the entire proposal to be refused")

    print("\n2. Retry with the last line removed.\n" + tool.plan(DRAFT)["text"].rstrip())
    result = tool.run(DRAFT)
    print(result.strip())
    print(f"Tool calls made: {len(calls)} ({sum(kind == 'post' for kind, _ in calls)} posts)")
    if result.startswith("error:") or len(calls) != 3 or any(kind != "read" for kind, _ in calls):
        raise RuntimeError("Expected three reads and a draft")


if __name__ == "__main__":
    main()
