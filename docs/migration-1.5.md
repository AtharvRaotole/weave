# WeaveTool safe defaults

Weave changes `WeaveTool` defaults so unsafe actions are refused unless the host
opts in.

## What changed

- A write whose target is only known at run time is denied unless you pass
  `approve=`, `write_gate=`, or `allow_runtime_write_targets=True`. Declare
  `writes=` so a computed payload on a literal target stays allowed. If
  `writes=` is omitted, any non-literal argument is treated as a possible target.
- `RulePolicy` uses deny-overrides. A matching deny wins even if an allow rule
  is listed first.
- A write ledger is created by default.
- `write_gate="choice"` now also pauses a write whose argument came from a
  single looked-up field.
- Irreversible tools do not retry, even with `retry_safe=True`.

## Turn off the safe defaults

```python
tool = weave.WeaveTool(functions, legacy_defaults=True)
policy = RulePolicy(rules, combining="first_match", default="allow")
```

`legacy_defaults=True` turns off the default ledger, the runtime write-target
deny, and the effect-capability wrap.
