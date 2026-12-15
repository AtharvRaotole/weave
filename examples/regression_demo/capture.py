"""Run in a private copy of this folder. See docs/regressions.md."""

from pathlib import Path

from report_agent import propose
from weave.callcheck import check_agent


if __name__ == "__main__":
    check_agent(
        propose,
        {"workspace": "shared", "visibility": "private"},
        [{"name": "send_report", "args": {"recipient": "requester"}}],
        save_to=Path(__file__).parent / "regressions",
    )
