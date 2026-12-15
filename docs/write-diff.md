# Which inputs change a write?

Two versions of a reporting agent print “Report queued”. Both call
`send_report` exactly once. A reviewer checking only the response and
tool name would miss a recipient change.

The [sample manifest](../examples/report-change.json) gives the old and
new versions the same inputs. The old policy shares a report with the team
only in a shared workspace **and** when the report is visible to the team.
The candidate drops the second check. No email service is connected.

## Try the example

From the repository root with the branch wheel installed, run

```sh
weave diff examples/report-change.json --show-values --html review.html
```

For this intentionally broken example expect **exit 3**. The designed
difference is `recipient` changing from `requester` to `team-inbox` when
`visibility = private` and `workspace = shared`. Neither format nor region
is needed to isolate that transition. In the HTML report, select a field
under the explanation and switch between the two cases. Compare their
inputs and the arguments side by side. This inspects recorded values only.

| Status | Meaning |
| --- | --- |
| 0 | Ordered write proposals match throughout the declared grid |
| 3 | At least one case changed. Review the difference before deciding if it was intended |
| 2 | No successful verdict. Check input validity, simulation limits and export paths |

By default the CLI prints counts only. `--json` without `--show-values`
is suitable for a small CI summary. With `--show-values`, output includes
private details. HTML and test exports require that flag. Use new file
paths for each export. The CLI refuses to overwrite files. Keep real
manifests, logs, reports and tests out of public channels.

## Compare recordings from an existing agent

For a single pair of records, use `"axes": {}` and one row with empty facts.
For a useful explanation, declare the inputs to vary and supply exactly one
paired row for **every** combination. Start with a small fixture. Compare
the same request, authorization context and data snapshot on both sides.
For nondeterministic agents, keep repetitions separate and repeat the
experiment. The tool explains the observations you provide.

The [recorded example](../examples/call-change.json) accepts serialized
[LangChain tool calls](https://reference.langchain.com/python/langchain-core/messages/tool/ToolCall),
[OpenAI Chat Completions function tools](https://github.com/openai/openai-python/blob/main/src/openai/types/chat/chat_completion_message_function_tool_call.py)
and [Responses function calls](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/response_function_tool_call.py).
Pass ordered arrays of complete call dictionaries, not a whole message or
response stream. Supply only the calls relevant to one decision. Include
all proposed writes, including repetitions. Resolve provider namespaces,
invalid calls and interrupted streams before comparison.

```sh
weave diff examples/call-change.json --show-values
```

With `effects`, every tool must have an explicit effect. The importer
discards `pure` and `read` calls and retains `reversible` and `irreversible`
calls. It ignores provider call IDs. The host owns effect classification.
An unknown tool, unsupported call kind, malformed arguments or missing
combination stops comparison. If tools have different names or different
defaults, normalize their meaning before comparing.

For incomplete recordings, `--show-values` reports the first missing input
and the number of missing and unexpected combinations. Record both versions
on that input in an isolated fixture. Never substitute an empty list for an
unobserved result.

For example, a [developer described a model swap](https://www.reddit.com/r/AI_Agents/comments/1vlflis/my_tools_started_failing_on_a_new_model_and_the/)
where a nested argument became a JSON string. The importer decodes the
outer function arguments once. A list and a string containing the same
list remain distinct. This is one report of a failure pattern, without
any estimate of how frequently it occurs.

For any other framework, omit `effects` and supply already normalized
write lists. A missing write is represented by an empty list.

```python
from weave.diff import compare

result = compare({
    "axes": {"approved": [False, True]},
    "rows": [
        {"facts": {"approved": False}, "before": [],
         "after": [{"tool": "publish_note", "args": {"id": "A"}}]},
        {"facts": {"approved": True},
         "before": [{"tool": "publish_note", "args": {"id": "A"}}],
         "after": [{"tool": "publish_note", "args": {"id": "A"}}]},
    ],
})
assert result["rules"][0]["when"] == {"approved": False}
```

## Freeze the old behavior

Use this only when the baseline represents an independently reviewed policy.
Work in a private temporary directory. Save a copy of the example and pin
the expected writes of every changed case.

```sh
mkdir review-demo
cp examples/report-change.json review-demo/report.json
weave diff review-demo/report.json --show-values --pytest review-demo/test_visibility.py
python -m pytest -q review-demo/test_visibility.py
```

The comparison should exit 3 and the test should fail initially. Restore
the visibility check in the candidate's `after` block and rerun pytest.
The test embeds the prior writes and fails if a pinned input disappears.
Rewriting the baseline alone cannot make it pass. It checks only those
pinned cases. Keep the full comparison in CI for newly introduced changes.
With imported recordings, refresh the candidate records from your agent
before running the test. No model provider is called by the generated test.

## How a condition is chosen

Each case compares the full ordered sequences of proposed writes. Tools,
repetitions, positions and typed JSON arguments matter. Object key order
is ignored. The first differing position defines the explanation.

* If the name stays the same, the signature includes that position, tool
  name and only the arguments whose presence or value changed, including
  the exact old and new values.
* If the names differ or one list ends first, the signature includes both
  complete entries at that position, with a missing entry represented by
  null. A shift is a positional difference. We do not infer an edit history.
* For each changed case, the solver tries subsets of its field assignments
  in increasing size. A subset is sufficient when every matching row has
  that signature. Among equal sizes it prefers greater coverage, then
  alphabetical field order. Rules may overlap. Never sum their coverage.
* Removing any selected field admits a different signature. Since the grid
  is complete, restoring just that field yields a paired case. The witness
  may have other free inputs fixed differently from the starting case.
  The two members of the pair differ in exactly one field. A contrast may
  reveal a different problem rather than a correct write.

Case numbers in the UI start at one. Indices into `cases`, `rules`,
`members`, `witnesses` and the first changed `slot` in JSON start at zero.
An empty condition means that transition occurs throughout this grid.
Each case retains its full proposals so later differences remain visible.

## Scope and limits

The recorders follow the [clarification contract](clarify.md). Supply a
mapping from each action to its ordered, required parameter names. Scripts
use `fact("key")` or `candidate()` to read the fixture. Writes must be
standalone statements. Only local recorders are installed. This mode has a
cooperative ten-second comparison budget and a 250 ms cap per simulation.
Source is limited to 16,384 characters per version. The CLI accepts up to
4 MiB of input and limits the serialized comparison report to 4 MiB.
The grid has at most eight fields and 256 combinations. Each write sequence
has at most 64 calls and 65,536 characters in canonical JSON.

The result applies to the declared combinations only. Exclude impossible
combinations by modeling dependent inputs as a single axis with valid
joint values. Avoid extrapolating sparse production logs into a full grid.
An identical proposal does not establish identical backend state, consent,
authorization or correctness. Printed output, tool results and side effects
inside an actual provider are outside the comparison.

## Related work

[AgentEvals](https://github.com/langchain-ai/agentevals) compares agent
trajectories, including tool arguments. [Agent-Diff](https://arxiv.org/abs/2602.11224)
evaluates changes in sandbox state. This experiment focuses on explaining
an ordered write proposal before any live action. It draws on
[NIST's work on failure-inducing combinations](https://www.nist.gov/publications/fault-localization-based-failure-inducing-combinations)
and [Darwiche and Ji on sufficient explanations](https://arxiv.org/abs/2203.10451).
The minimum condition is an exact statement about the fixture. It does
not establish why a model produced a decision.
