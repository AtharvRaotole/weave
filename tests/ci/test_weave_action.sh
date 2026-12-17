#!/usr/bin/env bash
# Local smoke test for scripts/ci/weave-action.sh (composite action runner).
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"

if [[ -z "${WEAVE_BIN:-}" ]]; then
  cargo build -p weave-cli --quiet
  WEAVE_BIN="$root/target/debug/weave"
fi

tmpdir="$(mktemp -d)"
trap 'rm -rf "$tmpdir"' EXIT
github_output="$tmpdir/github_output"
: >"$github_output"

export GITHUB_OUTPUT="$github_output"
export INPUT_WEAVE_BIN="$WEAVE_BIN"
export INPUT_COMMAND=gate
export INPUT_POLICY="$root/tests/fixtures/weave-cli/policy-readonly.json"
export INPUT_TOOLS_FILE="$root/tests/fixtures/weave-cli/tools-weather.json"
export INPUT_FILES="$root/tests/fixtures/weave-cli/ok.weave"
export INPUT_SARIF_FILE="$tmpdir/ok.sarif"
export INPUT_FAIL_ON_VIOLATION=true

bash "$root/scripts/ci/weave-action.sh"

grep -q '^passed=true$' "$github_output"
grep -q '^violations-count=0$' "$github_output"
grep -q "^sarif-file=$tmpdir/ok.sarif\$" "$github_output"
python3 - "$tmpdir/ok.sarif" <<'PY'
import json, sys
doc = json.load(open(sys.argv[1], encoding="utf-8"))
assert doc["version"] == "2.1.0"
assert doc["runs"][0]["results"] == []
PY

: >"$github_output"
export INPUT_FILES="$root/tests/fixtures/weave-cli/bad.weave"
export INPUT_COMMAND=check
export INPUT_POLICY=""
export INPUT_TOOLS_FILE=""
export INPUT_SARIF_FILE="$tmpdir/bad.sarif"
export INPUT_FAIL_ON_VIOLATION=false

bash "$root/scripts/ci/weave-action.sh"

grep -q '^passed=false$' "$github_output"
violations="$(grep '^violations-count=' "$github_output" | cut -d= -f2)"
[[ "$violations" -gt 0 ]]
python3 - "$tmpdir/bad.sarif" <<'PY'
import json, sys
doc = json.load(open(sys.argv[1], encoding="utf-8"))
assert doc["version"] == "2.1.0"
assert doc["runs"][0]["results"]
assert doc["runs"][0]["results"][0]["ruleId"] == "weave/check/diagnostic"
rule_ids = {r["id"] for r in doc["runs"][0]["tool"]["driver"]["rules"]}
for result in doc["runs"][0]["results"]:
    assert result["ruleId"] in rule_ids
PY

# Typos / alternate truthy spellings must fail closed (exit 1), never silently pass.
for bad in ture yes False FALSE " true " TRUE; do
  : >"$github_output"
  export INPUT_FILES="$root/tests/fixtures/weave-cli/bad.weave"
  export INPUT_COMMAND=check
  export INPUT_POLICY=""
  export INPUT_TOOLS_FILE=""
  export INPUT_SARIF_FILE="$tmpdir/typo.sarif"
  export INPUT_FAIL_ON_VIOLATION="$bad"
  set +e
  err="$(bash "$root/scripts/ci/weave-action.sh" 2>&1)"
  code=$?
  set -e
  [[ "$code" -eq 1 ]] || {
    echo "expected exit 1 for fail-on-violation=$bad, got $code" >&2
    exit 1
  }
  [[ "$err" == *"fail-on-violation must be exactly"* ]] || {
    echo "missing validation error for fail-on-violation=$bad: $err" >&2
    exit 1
  }
done

# sarif-file must not be an existing directory.
: >"$github_output"
mkdir -p "$tmpdir/sarif-dir"
export INPUT_FILES="$root/tests/fixtures/weave-cli/ok.weave"
export INPUT_COMMAND=gate
export INPUT_POLICY="$root/tests/fixtures/weave-cli/policy-readonly.json"
export INPUT_TOOLS_FILE="$root/tests/fixtures/weave-cli/tools-weather.json"
export INPUT_SARIF_FILE="$tmpdir/sarif-dir"
export INPUT_FAIL_ON_VIOLATION=true
set +e
err="$(bash "$root/scripts/ci/weave-action.sh" 2>&1)"
code=$?
set -e
[[ "$code" -eq 1 ]] || {
  echo "expected exit 1 when sarif-file is a directory, got $code" >&2
  exit 1
}
[[ "$err" == *"sarif-file points to a directory"* ]] || {
  echo "missing directory error: $err" >&2
  exit 1
}

# approval-receipt / approval-secret-env must be paired (never echo secrets).
: >"$github_output"
export INPUT_SARIF_FILE=""
export INPUT_APPROVAL_RECEIPT="$tmpdir/receipt.json"
export INPUT_APPROVAL_SECRET_ENV=""
export INPUT_RECEIPT_MAX_TTL_SECS=""
set +e
err="$(bash "$root/scripts/ci/weave-action.sh" 2>&1)"
code=$?
set -e
[[ "$code" -eq 1 ]] || {
  echo "expected exit 1 when approval-receipt lacks approval-secret-env, got $code" >&2
  exit 1
}
[[ "$err" == *"approval-secret-env"* ]] || {
  echo "missing paired-input error: $err" >&2
  exit 1
}

: >"$github_output"
export INPUT_APPROVAL_RECEIPT=""
export INPUT_APPROVAL_SECRET_ENV="WEAVE_APPROVAL_SECRET"
set +e
err="$(bash "$root/scripts/ci/weave-action.sh" 2>&1)"
code=$?
set -e
[[ "$code" -eq 1 ]] || {
  echo "expected exit 1 when approval-secret-env lacks approval-receipt, got $code" >&2
  exit 1
}
[[ "$err" == *"approval-receipt"* ]] || {
  echo "missing paired-input error: $err" >&2
  exit 1
}

# receipt-max-ttl-secs requires approval-receipt and a positive integer.
: >"$github_output"
export INPUT_APPROVAL_RECEIPT=""
export INPUT_APPROVAL_SECRET_ENV=""
export INPUT_RECEIPT_MAX_TTL_SECS="0"
set +e
err="$(bash "$root/scripts/ci/weave-action.sh" 2>&1)"
code=$?
set -e
[[ "$code" -eq 1 ]] || {
  echo "expected exit 1 for receipt-max-ttl-secs without receipt, got $code" >&2
  exit 1
}

unset INPUT_APPROVAL_RECEIPT INPUT_APPROVAL_SECRET_ENV INPUT_RECEIPT_MAX_TTL_SECS

echo "weave-action.sh ok"
