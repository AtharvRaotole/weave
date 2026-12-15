# A private report sent to the wrong inbox

You need Python 3.9 or newer. This folder uses the standard library, local
fixtures and no real tools. Run these commands inside the unzipped folder.

1. Run `python test_report.py`. The test fails because the planner chose
   the team inbox. The expected recipient is pinned in the test.
2. In `report_agent.py` change the condition to
   `if request["workspace"] == "shared" and request["visibility"] == "team":`.
   A working copy is provided in `report_agent_fixed.py`.
3. Run `python test_report.py` again. It passes with the same test.
   You can also run `python -m pytest -q test_report.py` if pytest is installed.

## Try your own case

Open `capture.py` to see how the test was generated. Change the request,
the reviewed expectation and the imported offline planner. Run
`python capture.py`. A failure raises an assertion and creates a
`test_weave_*.py` file alongside it. The example test was renamed for clarity.

Use a private directory. The tests contain the request and expected writes.
A test imports and runs the planner, so only use a trusted local fake.
For saved recordings run `python callcheck.py --help`.

[Weave regression guide](https://github.com/AtharvRaotole/weave/blob/main/docs/regressions.md)
