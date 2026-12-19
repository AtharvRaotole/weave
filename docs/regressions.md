# Turn a failed agent decision into a pytest

A private report belongs to the requester. The agent proposes the team inbox
instead. Both versions call the same tool. A test that checks only the tool
name would pass.

[Try the regression lab](https://atharvraotole.github.io/weave/regressions/)
to see the failing case and download the Python example. Unzip it, enter the
folder and run `python test_report.py`. The ZIP includes the checker, original
planner, corrected version and the generated test.

From a checkout run `python python/weave/callcheck.py --demo`.
This uses only the standard library. For the example below use a wheel built
from this checkout and pytest. The published 1.3.0 wheel predates these APIs.
See [build instructions](../CONTRIBUTING.md#building-and-testing). Copy the [synthetic example](../examples/regression_demo)
to a temporary folder so the failing test stays outside your checkout.

```sh
demo=$(mktemp -d)
cp examples/regression_demo/*.py "$demo/"
cd "$demo"
python capture.py
python -m pytest -q regressions
```

The first command that runs Python raises `proposal 1 differs (arguments changed)`
and saves one test. Pytest calls the planner again on the same input. In
`report_agent.py`, replace the condition with the following line.

```python
    if request["workspace"] == "shared" and request["visibility"] == "team":
```

Rerun `python -m pytest -q regressions`. The test should pass without touching
its expectation. Remove the condition again to check that the test still catches
the bug.

## Capture during evaluation

In your evaluation loop, pass a trusted offline function and independently
reviewed calls for each request. A reviewed empty array means the correct
decision makes no writes. A missing recording cannot establish that.

```python
from report_agent import propose
from weave.callcheck import check_agent

check_agent(
    propose,
    {"workspace": "shared", "visibility": "private"},
    [{"name": "send_report", "args": {"recipient": "requester"}}],
    save_to="regressions",
)
```

* Use a module-level function importable from the test environment.
  For an async planner, use `await acheck_agent(propose, request, expected,
  save_to="regressions")` from `weave.callcheck`. A generated async case uses
  `asyncio.run` and needs no pytest plugin. Cancellation propagates without
  saving a failure.
  It receives a detached JSON request and returns the complete ordered list
  of [supported calls](#supported-calls).
  Bind any dependencies to **local fakes**. The adapter runs once per check
  and once per replay. Weave does not sandbox it, intercept live traffic or
  dispatch the proposals. Avoid network access and side effects at import time.
* A match creates nothing. A changed, repeated, missing or unexpected write,
  invalid return or exception raises an assertion and saves a private test.
  Invalid expectations and invalid requests fail before the planner runs.
  Use `reads={"lookup"}` only for explicitly trusted reads. The order of
  remaining calls and JSON types matter.
* The test pins the JSON input, retained expected writes, read exclusions and
  adapter import. The failed output and exception text are omitted. Repeated
  failures with the same inputs and policy share a test. Edited files stay
  untouched. Changes to an approved policy require reviewing old tests.
* Use a private directory on a local filesystem supporting hard links. Treat
  the tests as private source code. Avoid committing sensitive requests or
  running with local-variable dumps. Only run tests from trusted sources.
  Choose redacted inputs up front. A hash in a filename does not anonymize
  the contents.

## Check a batch of recordings

Save each side of your evaluation as UTF-8 JSON Lines. Put one case per
line. Use a stable nonempty string `id` and the complete ordered array
of proposed `calls`. For instance, here are two approved cases.

```jsonl
{"id":"private","calls":[{"name":"send_report","args":{"to":"requester"}}]}
{"id":"draft","calls":[]}
```

Use the same IDs across runs. The candidate can be in another order or use
another [supported call format](#supported-calls). A missing row differs
from an explicit empty list. Include the complete decision even when a
case should make no writes.

```sh
python callcheck.py --batch approved.jsonl candidate.jsonl
```

| Exit | What the CI job should do |
| --- | --- |
| 0 | Continue. Every case matched. |
| 3 | Review a change, a missing case or an unexpected case. |
| 2 | Fix the inputs or export. There is no complete verdict. |

The JSON summary counts `matched`, `changed`, `missing` and `unexpected`
cases. `first_difference` identifies a line and reason without printing
case IDs or values. An invalid row anywhere in the file prevents a verdict.
Keep each file within 4 MiB and each case within 256 calls. Empty files,
blank lines, duplicate IDs, extra fields and incomplete calls are invalid.
Use `--read NAME` only for an explicitly trusted read. An excluded call
still has to pass validation.

Add `--show-values --pytest test_calls.py` to save a private test beside the
candidate on a difference. It pins the **entire** approved case set, IDs,
read exclusions and retained write arguments. It stores the candidate
filename and reads that file on replay. Keep the standalone checker beside
the test or use the source-built package with `weave callcheck`. Regenerate
the candidate from your agent before each replay. No agent runs when a
recording is compared. [Try the three-case fixture](../examples/recordings)
with the [README command](../README.md#check-a-batch-of-recordings).
To try export without touching the tracked fixtures, copy the recordings
and standalone checker to a scratch directory before adding the export flags.

## Start with two recordings instead

```sh
weave callcheck approved.json candidate.json --show-values --pytest test_report.py
python test_report.py  # or python -m pytest -q test_report.py
```

Use a fresh `test_*.py` beside the candidate. A difference saves a test and
exits 3. Matching calls exit 0 and create nothing. Bad input or a failed export
exits 2. The flag permits private expected values in the test. The terminal
still omits payloads. Refresh **candidate.json** after the fix. Changing
`approved.json` alone cannot change the saved expectation. For standalone
use, keep `callcheck.py` importable alongside the test.

These checks measure proposals. They cannot discover an incorrect approved
policy, an unobserved change in permissions or a delivery failure. Use
[write diff](write-diff.md) to locate a change across a grid of decisions.

## Supported calls

Give the checker two ordered JSON arrays containing a complete decision each.
The [standalone module](../python/weave/callcheck.py) uses the same formats
and can travel with the [license](../LICENSE). With a copy in your directory,
try `python callcheck.py approved.json candidate.json`.

For example, a JavaScript fixture using a single Vercel AI SDK decision
can serialize `JSON.stringify(result.toolCalls)`. For a multi-step run,
use the complete ordered sequence from every relevant step. Do not
compare just the last step of one run against the whole other run.

| Format | One element of the array |
| --- | --- |
| [OpenAI Chat Completions](https://github.com/openai/openai-python/blob/main/src/openai/types/chat/chat_completion_message_function_tool_call.py) | Function entry from `message.tool_calls` with JSON-encoded `function.arguments` |
| [OpenAI Responses](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/response_function_tool_call.py) | Completed `function_call` item with JSON-encoded `arguments` |
| [LangChain and LangGraph](https://reference.langchain.com/python/langchain-core/messages/tool/ToolCall) | One valid `AIMessage.tool_calls` dictionary with `name` and `args` |
| [Claude](https://platform.claude.com/docs/en/agents-and-tools/tool-use/handle-tool-calls) | Direct `tool_use` block with `name` and object `input`. Omit `caller` or use `{"type":"direct"}` |
| [Vercel AI SDK](https://ai-sdk.dev/docs/reference/ai-sdk-core/generate-text) | Local `tool-call` with `toolName` and object `input` |
| [MCP](https://modelcontextprotocol.io/specification/2025-11-25/server/tools) | JSON-RPC 2.0 `tools/call` request with `params.name` and optional `params.arguments`, without metadata |

A Claude [programmatic caller](https://platform.claude.com/docs/en/agents-and-tools/tool-use/programmatic-tool-calling)
can have the same tool name and arguments as a direct call. Weave rejects
that recording, even if the tool is listed in `reads`. The CLI returns 2
and the grid comparison also refuses the input.

Python also accepts objects exposing the Chat, Responses and Claude
fields as attributes. Use trusted SDK objects. Do not pass whole messages,
streams, text blocks or tool results. Check the provider's completion
reason and invalid-call collection first. Never discard unknown tool kinds
to make a fixture pass. Resolve namespaces, different MCP servers, aliases,
host-injected defaults and tenant context yourself. A name alone cannot
establish that two tools refer to the same backend.

* Exit 0 means the retained lists match. Check the printed count, especially
  when it is zero. The separate demo always exits normally after illustration.
* Exit 3 indicates a difference, including an added or removed proposal.
* Exit 2 means no verdict. Inspect the inputs privately. Each CLI file is
  limited to 4 MiB. Each list allows 256 proposals and 4 MiB of normalized data.

The command prints no payloads. The raw fixtures, Python stack frames and
test runner logs can still contain private data. Avoid verbose local-variable
reporting in CI. A proposed call is not evidence of execution or delivery.
