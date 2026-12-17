# Security policy

Weave runs code written by a language model, so the sandbox boundary matters.

## Supported versions

| Version | Supported |
| --- | --- |
| 1.3.x | Yes: security fixes and correctness fixes for documented guarantees |
| 1.4.x (upcoming) | Yes once released: same guarantees as 1.3.x, plus fixes that land on `main` |
| 1.2.x | Security fixes only for issues that also affect 1.3.x, while 1.3.x remains current |
| 1.1.x / 1.0.x | No. Upgrade to the latest 1.3.x |
| 0.1.0 | No. Historic experimental release with the defects listed in [docs/audit-status.md](docs/audit-status.md) |

The supported production posture, guarantees and threat model are in
[docs/production.md](docs/production.md).

## Reporting a vulnerability

Please do not open a public issue. Report it privately through
[GitHub private vulnerability reporting](https://github.com/AtharvRaotole/weave/security/advisories/new),
with a script and tool setup that reproduces it. The aim is to reply within 7 days and to credit the report once a fix ships,
unless you ask otherwise.

Include: Weave version (or commit), the host API you used (`Engine`, `WeaveTool`,
`weave-mcp`), a minimal script, and whether you opted into `debug`,
`inherit_env`, or other privacy-relaxing settings.

## What counts

In scope:

- A script that reaches the host without going through a registered tool:
  imports, file or network access, process control, or Python objects.
- A script that gets around the step, value-size, nesting, source, stdout or
  trace budgets and so exhausts the host's memory or CPU.
- An isolated tool that outlives its timeout, run deadline or cancellation, or
  a `WorkerLimits` value that is accepted but not enforced.
- Host exception text, tracebacks, upstream stderr, upstream error payloads or
  host environment variables reaching a script or MCP client without the host
  opting in (`weave.ToolError`, `debug`, `inherit_env`, `stderr`).
- An `approve=` callback exception, or other host-side failure text, reaching
  the model without the same redaction rules as host tools.
- An `irreversible` call that starts before the script is complete, or a write
  that runs out of the order the effect rules promise.
- Replay that calls a real tool, or a trace that makes the host do something
  other than return recorded values.
- `weave-mcp` forwarding to an upstream tool that the config did not expose,
  accepting unbounded request-time delays, or allocating unbounded framing
  buffers on malformed input.
- A `WriteGate` or approval control that can be bypassed by overlapping runs on
  the same `WeaveTool` instance (overlapping gated / notebook / reply runs must
  be rejected or serialized safely).

Out of scope: what your own host tools do with their arguments. A tool that
deletes files is as dangerous inside Weave as outside it. Declare its effect
honestly and validate its inputs.

Also out of scope, because they are documented non-guarantees: rollback of
effects already started, soft deadlines of in-process tools, Windows
grandchild processes, and values a tool itself returns or prints.

The script sandbox review is in
[docs/runtime.html](docs/runtime.html#sandbox-and-limits).
