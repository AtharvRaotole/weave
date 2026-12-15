# Field trial of a two-question limit

Locked before running or grading the test agents. This is a local, paired
engineering comparison on public data, with scripted user answers and
isolated writes. It does not evaluate actual human users, commercial
assistants, natural-language understanding in general or package compatibility.

## Hypothesis

If a person will answer at most two factual questions about a target,
the best unrestricted worst-depth tree can spend the entire budget on
questions that resolve few requests. Optimize the count of safely resolvable
cases first. Break ties by total question cost (including stopped paths),
then by the descending vector of costs and field name. Never guess on a
remaining disagreement. All allowed questions cost one in this trial.

## Inputs

Use the catalog split in bench/field/fixtures.py, including its exact
seed, prompts, policy assignment and hidden case selection. Development
uses three PyPI releases and three retail products. The original eight
catalogs in the first clarification study are excluded. Confirmation
uses 18 pinned public PyPI releases and 39 other product catalogs from
Sierra's tau-bench retail product file (Git blob
dcde9b1beeea329cee6ce28d6b1e414a5284db3a). Every product variant and
all 64 platform/ABI/architecture targets per package count. Corpus sizes
and metadata were inspected before scoring. No selection by results.
Use only exact specified CPython ABI builds, never infer installation
compatibility. This is a new workload over these fixtures, not a score
on the official tau-bench tasks.

## Trial

Qwen3 1.7B and Llama 3.2 3B via local Ollama, seed 7109, temperature zero,
structured output, single run per workflow and model. LangGraph runs the
model's catalog selection, policy selection, and adaptive follow-up choices.
The supported workflows are record availability, queue an available
artifact / SKU and otherwise record status, or watch an unavailable
target and otherwise record status. Correctness requires the right catalog,
the requested policy and exact staged action. Wrong interpretation fails
all its paths, even when an individual action might coincide. No prompt
updates after this commit. Retain malformed outputs as failures. A transport
failure can be resumed from the last completed workflow.

Compare on the same selected policy and candidate data. The live agent
chooses questions for one preselected target per workflow. Also evaluate
that target under each deterministic solver. The primary comparison
exhaustively branches the shared agent plan over all truthful targets using
the following deterministic solvers, with no more model requests.

1. Weave with max_cost=2.
2. The original unrestricted exact tree cut off after two questions.
3. Greedy EC² with uniform weights.
4. Greedy action information gain.
5. Greedy one-step resolved count, then action information gain.

Every solver sees all permitted fields. All stop immediately on agreement.
Greedy ties use alphabetical key order. Unresolved requests count as misses.
Count incorrect proposals and local database writes separately. Validate
planned actions against the requested workflow before even local staging.
Do not execute external changes. Check the optimum independently by
enumerating all first questions and the best remaining question per branch.

## Decision rule

Primary endpoint is the unweighted mean of per-workflow correct resolution
fractions within two questions. Average model results within each workflow
first. Report the gap to the strongest of the four deterministic controls.
Use 10,000 paired bootstrap resamples of whole workflows within each domain,
seed 7209, reselecting the best control every resample. Report percentile
95% intervals. Call an advantage substantial only at +5 percentage points
or more with a positive lower bound and zero incorrect staged writes.
Report both domains, models, errors, total interactions and the single-target
agent comparison separately. Never substitute the latter for the primary.
The public prompts share templates, the catalogs have related structure
and models are small. The interval is descriptive for this workload.
