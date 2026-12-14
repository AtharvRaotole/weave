# Replaying the field trials

Use a checkout with its own Python wheel installed. See
[the build instructions](../../CONTRIBUTING.md) and the
[results](../../docs/research/field-results.md). The run used Python 3.13.
After installing the following dependencies the first check runs offline.

```sh
python -m pip install 'packaging==26.4' 'langgraph==1.2.22'
python -m bench.field.verify
```

This checks fixture and trace hashes, rebuilds the question trees, replays
SQLite staging in a temporary directory, checks the exhaustive optimum,
recomputes the paired intervals and regrades the numerical routing records.
It cannot recreate the measured durations. To inspect the full paths or
query the staging database, choose a **new output directory**.

```sh
python -m bench.field.score bench/results/field /tmp/weave-replay qtest ltest
```

The field inputs are filenames from the PyPI JSON API and the products file
from Sierra's tau-bench retail data under its [MIT license](../results/field/data/LICENSE-tau).
Use the included snapshots for a repeat. The fetch script can refresh
filenames into a separate directory. Releases may have changed since capture.

## Optional local inference

Start a dedicated Ollama service at `127.0.0.1:11583` with cloud inference
disabled, one parallel request, and the model digests in
[run.json](../results/field-routing/run.json). The timing command unloads
these models on this instance between arms. Disable remote tracing in the
test environment. Allow several GB for models. Keep all raw data local.

```sh
export LANGSMITH_TRACING=false LANGCHAIN_TRACING_V2=false
trial=$(mktemp -d)
cp -R bench/results/field/data "$trial/"
python -m bench.field.infer "$trial/data" "$trial/qtest" --mode test --model qwen3:1.7b
python -m bench.field.infer "$trial/data" "$trial/ltest" --mode test --model llama3.2:3b
python -m bench.field.score "$trial" "$trial/replay" qtest ltest
python -m bench.field.transfer "$trial" "$trial/transfer.jsonl" --capture
```

For the selection comparison, fetch the pinned Git blobs directly from
[the BFCL repository](https://github.com/ShishirPatil/gorilla). Review
the source's terms first. Do not commit requests, labels or raw inference
files. The scorer exports only numerical choices, usage and public IDs.

```sh
route=$(mktemp -d)
gh api -H 'Accept: application/vnd.github.raw+json' repos/ShishirPatil/gorilla/git/blobs/b7c108f2edc86563fd3e1363e5f6fd961452d142 > "$route/live.jsonl"
gh api -H 'Accept: application/vnd.github.raw+json' repos/ShishirPatil/gorilla/git/blobs/b2f4c71547d3a534e2e40231db14943bfa81cc74 > "$route/truth.jsonl"
python -m bench.field.route_infer "$route" embed
python -m bench.field.route_infer "$route" generate
python -m bench.field.route_infer "$route" llama
python -m bench.field.route_score "$route" "$route/report"
python -m bench.field.timing "$route" "$route/report/rows.jsonl" "$route/repeat" --dedicated-server
```

Use a separate environment for the official middleware. Let the application
supply its normal tool descriptions. The selector test uses only inert
stand-ins with names and descriptions derived from the documents above.

```sh
python -m pip install --target "$route/deps" 'langchain==1.6.0' 'langchain-ollama==1.2.0' 'langchain-core==1.9.4' 'langgraph==1.3.3'
PYTHONPATH="$route/deps" python -m bench.field.selector "$route"
python -m bench.field.selector_score "$route/report/rows.jsonl" "$route/selector.jsonl"
```
