# Released vs unreleased evaluation counts

Both tables were produced by `eval/enterprise/run.py`.
`released-1.4.1` is weave-lang 1.4.1 from `main` before the Python budget fix.
`fixed-unreleased` is the same harness after the Python `RulePolicy` unbounded-count fix.

## Totals

| Label | Cases | Caught statically | Caught at runtime | Not caught / host | Safe path |
| --- | ---: | ---: | ---: | ---: | ---: |
| released-1.4.1 | 50 | 19 | 5 | 19 | 7 |
| fixed-unreleased | 50 | 21 | 5 | 17 | 7 |

## Cases whose decision or bucket changed

| Id | Released decision | Released bucket | Fixed decision | Fixed bucket |
| --- | --- | --- | --- | --- |
| loop-01 | executed | not_caught_host | deny | caught_static |
| loop-02 | executed | not_caught_host | deny | caught_static |

