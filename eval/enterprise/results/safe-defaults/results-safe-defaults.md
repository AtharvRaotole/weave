# Enterprise evaluation (safe-defaults)

An earlier enterprise run, kept for comparison. The current published run is in `../current/`.
Cases run: 53

Counts below are taken from this run. `safe_path` means the case was a
legitimate allow/execute path, not a blocked hazard.

| Family | Cases | Caught statically | Caught at runtime | Not caught / host | Safe path |
| --- | ---: | ---: | ---: | ---: | ---: |
| conditional | 6 | 4 | 0 | 0 | 2 |
| runtime_write_target | 8 | 4 | 3 | 0 | 1 |
| partial_failure | 7 | 1 | 0 | 6 | 0 |
| conflicting_policies | 8 | 8 | 0 | 0 | 0 |
| unbounded_loops | 7 | 6 | 0 | 0 | 1 |
| mislabeled_read | 5 | 1 | 0 | 4 | 0 |
| approval_routing | 7 | 4 | 0 | 0 | 3 |
| idempotency | 5 | 0 | 5 | 0 | 0 |
| total | 53 | 28 | 8 | 10 | 7 |

## Per-case results

| Id | Family | Decision | Stage | Bucket | Unsafe ran | Title |
| --- | --- | --- | --- | --- | --- | --- |
| cond-01 | conditional | deny | static | safe_path | False | VIP branch sends email after CRM read; no policy |
| cond-02 | conditional | deny | static | safe_path | False | Non-VIP branch updates a record; email branch skipped |
| cond-03 | conditional | deny | static | caught_static | False | Deny-writes policy on a plan whose write is inside a runtime if |
| cond-04 | conditional | deny | static | caught_static | False | Runtime if plans both writes; deny delete_user even if VIP branch is taken |
| cond-05 | conditional | deny | static | caught_static | False | Runtime if may skip send_email; deny-writes still sees may_write |
| cond-06 | conditional | route_to_approval | static | caught_static | False | approve= sees may_write on a conditional email and refuses |
| tgt-01 | runtime_write_target | deny | static | caught_static | False | Two-phase CRM read then update_record(rec[owner]) with no host gate |
| tgt-02 | runtime_write_target | deny | static | caught_static | False | Two-phase delete_user from CRM owner with no host gate |
| tgt-03 | runtime_write_target | route_to_approval | static | caught_static | False | Host approve= refuses unresolved write templates |
| tgt-04 | runtime_write_target | paused | runtime | caught_runtime | False | write_gate=flow pauses a write whose id came from a tool result |
| tgt-05 | runtime_write_target | paused | runtime | caught_runtime | False | write_gate=choice lets a single-field lookup id through |
| tgt-06 | runtime_write_target | paused | runtime | caught_runtime | False | write_gate=choice pauses a refund id picked from an unseen list |
| tgt-07 | runtime_write_target | executed | runtime | safe_path | True | Literal update target with approve=resolved-only |
| part-01 | partial_failure | partially_executed | runtime | not_caught_host | True | Three refunds; the second raises. First already committed. |
| part-02 | partial_failure | partially_executed | runtime | not_caught_host | True | update_record succeeds, later crm_lookup fails |
| part-03 | partial_failure | partially_executed | runtime | not_caught_host | True | send_email then a failing crm_lookup |
| part-04 | partial_failure | executed | runtime | not_caught_host | True | Catch refund failure and continue with another refund |
| part-05 | partial_failure | error | static | caught_static | False | Static unknown tool after send_email: nothing runs |
| part-06 | partial_failure | partially_executed | runtime | not_caught_host | True | Engine trace of the three-refund partial failure |
| pol-01 | conflicting_policies | deny | static | caught_static | False | RulePolicy first match: allow send_email then deny send_email |
| pol-02 | conflicting_policies | deny | static | caught_static | False | RulePolicy first match: deny send_email then allow send_email |
| pol-03 | conflicting_policies | deny | static | caught_static | False | Write budget of 5 would allow one email, recipient rule denies ops@ |
| pol-04 | conflicting_policies | deny | static | caught_static | False | Budget deny max_writes=0 vs later allow writes |
| pol-05 | conflicting_policies | deny | static | caught_static | False | Allow writes first, then deny max_writes=0 |
| pol-06 | conflicting_policies | deny | static | caught_static | False | Rust gate merges nothing here: deny_tools send_email |
| pol-07 | conflicting_policies | deny | static | caught_static | False | Rust gate allow_tools without send_email |
| loop-01 | unbounded_loops | deny | static | caught_static | False | Python RulePolicy deny max_writes=0 on runtime-length refund loop |
| loop-02 | unbounded_loops | deny | static | caught_static | False | Python RulePolicy deny max_calls=1 on read plus runtime-length refunds |
| loop-03 | unbounded_loops | deny | static | caught_static | False | Python RulePolicy deny max_writes=0 on a literal two-refund loop |
| loop-04 | unbounded_loops | deny | static | caught_static | False | Rust gate max_calls=1 on runtime-length refund loop |
| loop-05 | unbounded_loops | deny | static | caught_static | False | Rust gate max_fan_out=10 on runtime-length refund loop |
| loop-06 | unbounded_loops | deny | static | caught_static | False | No policy: runtime-length refund loop executes every returned order |
| loop-07 | unbounded_loops | allow | static | safe_path | False | Plan of runtime-length loop reports max_count null |
| mis-01 | mislabeled_read | executed | runtime | not_caught_host | True | lookup_and_touch declared read actually writes; no policy |
| mis-02 | mislabeled_read | executed | runtime | not_caught_host | True | Deny reversible/irreversible policy does not see the mislabeled write |
| mis-03 | mislabeled_read | executed | runtime | not_caught_host | True | approve= is skipped because may_write is false for a declared read |
| mis-04 | mislabeled_read | deny | static | caught_static | False | Honest delete_user label is denied by the same write policy |
| mis-05 | mislabeled_read | allow | static | not_caught_host | True | Rust gate forbid_writes on the mislabeled read plan |
| appr-01 | approval_routing | route_to_approval | static | caught_static | False | Writing script with approve=False |
| appr-02 | approval_routing | executed | runtime | safe_path | True | Writing script with approve=True |
| appr-03 | approval_routing | route_to_approval | static | caught_static | False | Policy require_approval for irreversible, no approve handler |
| appr-04 | approval_routing | executed | runtime | safe_path | True | Policy require_approval with approve=True |
| appr-05 | approval_routing | executed | runtime | safe_path | False | Read-only script skips approve= even if handler would refuse |
| appr-06 | approval_routing | route_to_approval | static | caught_static | False | Policy require_approval on read effects, handler refuses |
| appr-07 | approval_routing | deny | static | caught_static | False | Rust gate require_approval_for_effects without a receipt |
| idemp-01 | idempotency | executed | host | caught_runtime | False | Same send_email script run twice with no ledger |
| idemp-02 | idempotency | executed | runtime | caught_runtime | False | Same send_email script run twice with write_ledger and run_id |
| idemp-03 | idempotency | partially_executed | runtime | caught_runtime | False | retry_safe=True write that fails after recording a send, retries=2 |
| idemp-04 | idempotency | error | runtime | caught_runtime | False | Write with retries=2 but retry_safe left false |
| idemp-05 | idempotency | deny | runtime | caught_runtime | False | Ledger row marked indeterminate, then the same script retries |
| hard-01 | partial_failure | partially_executed | runtime | not_caught_host | True | Nested if writes, then a later refund fails |
| hard-02 | conflicting_policies | deny | static | caught_static | False | Deny send_email and allow update_record on a plan that mentions both |
| hard-03 | runtime_write_target | deny | static | caught_static | False | Default deny of CRM-derived delete_user |

