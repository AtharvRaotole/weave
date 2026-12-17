#!/usr/bin/env bash
# Composite-action runner for Weave check/gate. Inputs arrive via env vars
# (never interpolate untrusted GitHub expressions into the shell command).
set -euo pipefail

weave_bin="${INPUT_WEAVE_BIN:-}"
if [[ -z "$weave_bin" ]]; then
  weave_bin="${BUILT_WEAVE_BIN:-}"
fi
if [[ -z "$weave_bin" || ! -x "$weave_bin" ]]; then
  echo "weave binary not found or not executable: ${weave_bin:-<empty>}" >&2
  exit 1
fi

command="${INPUT_COMMAND:-gate}"
case "$command" in
  gate|check) ;;
  *)
    echo "unsupported command \`$command\`; use gate or check" >&2
    exit 1
    ;;
esac

if [[ "$command" == "gate" && -z "${INPUT_POLICY:-}" ]]; then
  echo "policy is required when command is gate" >&2
  exit 1
fi

approval_receipt="${INPUT_APPROVAL_RECEIPT:-}"
approval_secret_env="${INPUT_APPROVAL_SECRET_ENV:-}"
receipt_max_ttl_secs="${INPUT_RECEIPT_MAX_TTL_SECS:-}"

# Fail closed: approval-receipt and approval-secret-env must be paired.
# Never echo receipt contents or secret values.
if [[ -n "$approval_receipt" || -n "$approval_secret_env" ]]; then
  if [[ "$command" != "gate" ]]; then
    echo "approval-receipt / approval-secret-env are only supported when command is gate" >&2
    exit 1
  fi
  if [[ -z "$approval_receipt" ]]; then
    echo "approval-secret-env requires approval-receipt (pass both or neither)" >&2
    exit 1
  fi
  if [[ -z "$approval_secret_env" ]]; then
    echo "approval-receipt requires approval-secret-env naming a non-empty secret" >&2
    exit 1
  fi
fi

if [[ -n "$receipt_max_ttl_secs" ]]; then
  if [[ "$command" != "gate" ]]; then
    echo "receipt-max-ttl-secs is only supported when command is gate" >&2
    exit 1
  fi
  if [[ -z "$approval_receipt" ]]; then
    echo "receipt-max-ttl-secs requires approval-receipt" >&2
    exit 1
  fi
  if ! [[ "$receipt_max_ttl_secs" =~ ^[1-9][0-9]*$ ]]; then
    echo "receipt-max-ttl-secs must be a positive integer (>= 1)" >&2
    exit 1
  fi
fi

if [[ -z "${INPUT_FILES:-}" ]]; then
  echo "files input is required" >&2
  exit 1
fi

# Fail closed: typos like "ture" / "yes" / "FALSE" must not silently allow violations.
fail_on="${INPUT_FAIL_ON_VIOLATION:-true}"
case "$fail_on" in
  true|false) ;;
  *)
    echo "fail-on-violation must be exactly \"true\" or \"false\" (got: ${fail_on})" >&2
    exit 1
    ;;
esac

# Expand whitespace/newline-separated paths and globs into a file list.
# Patterns are never eval'd; only pathname expansion is applied.
files=()
while IFS= read -r pattern || [[ -n "$pattern" ]]; do
  # trim leading/trailing whitespace
  pattern="${pattern#"${pattern%%[![:space:]]*}"}"
  pattern="${pattern%"${pattern##*[![:space:]]}"}"
  [[ -z "$pattern" ]] && continue
  shopt -s nullglob
  # intentional glob expansion of the pattern token only
  # shellcheck disable=SC2206
  matches=( $pattern )
  shopt -u nullglob
  if ((${#matches[@]} == 0)); then
    files+=("$pattern")
  else
    for match in "${matches[@]}"; do
      files+=("$match")
    done
  fi
done < <(printf '%s\n' "$INPUT_FILES")

if ((${#files[@]} == 0)); then
  echo "no files matched inputs.files" >&2
  exit 1
fi

tmpdir="$(mktemp -d)"
cleanup() { rm -rf "$tmpdir"; }
trap cleanup EXIT
results_dir="$tmpdir/results"
mkdir -p "$results_dir"

failed=0
idx=0
for file in "${files[@]}"; do
  idx=$((idx + 1))
  out="$results_dir/${idx}.sarif"
  args=("$command" "$file" --format sarif)
  if [[ "$command" == "gate" ]]; then
    args+=(--policy "$INPUT_POLICY")
    if [[ -n "$approval_receipt" ]]; then
      args+=(--approval-receipt "$approval_receipt")
    fi
    if [[ -n "$approval_secret_env" ]]; then
      args+=(--approval-secret-env "$approval_secret_env")
    fi
    if [[ -n "$receipt_max_ttl_secs" ]]; then
      args+=(--receipt-max-ttl-secs "$receipt_max_ttl_secs")
    fi
  fi
  if [[ -n "${INPUT_TOOLS_FILE:-}" ]]; then
    args+=(--tools-file "$INPUT_TOOLS_FILE")
  fi

  set +e
  "$weave_bin" "${args[@]}" >"$out" 2>"$tmpdir/${idx}.err"
  code=$?
  set -e

  if [[ "$command" == "gate" ]]; then
    if [[ "$code" -eq 2 ]]; then
      failed=1
    elif [[ "$code" -ne 0 ]]; then
      echo "weave gate failed for $file (exit $code)" >&2
      if [[ -s "$tmpdir/${idx}.err" ]]; then
        cat "$tmpdir/${idx}.err" >&2
      fi
      exit 1
    fi
  else
    if [[ "$code" -eq 1 ]]; then
      if python3 -c 'import json,sys; d=json.load(open(sys.argv[1],encoding="utf-8")); assert d.get("version")=="2.1.0" and d.get("runs")' "$out" 2>/dev/null; then
        failed=1
      else
        echo "weave check failed for $file (exit $code)" >&2
        if [[ -s "$tmpdir/${idx}.err" ]]; then
          cat "$tmpdir/${idx}.err" >&2
        fi
        exit 1
      fi
    elif [[ "$code" -ne 0 ]]; then
      echo "weave check failed for $file (exit $code)" >&2
      if [[ -s "$tmpdir/${idx}.err" ]]; then
        cat "$tmpdir/${idx}.err" >&2
      fi
      exit 1
    fi
  fi
done

merged="$tmpdir/merged.sarif"
python3 - "$merged" "$results_dir" <<'PY'
import json, os, sys

out_path, results_dir = sys.argv[1], sys.argv[2]
results = []
rules = {}
version = None
driver = None
for name in sorted(os.listdir(results_dir)):
    if not name.endswith(".sarif"):
        continue
    with open(os.path.join(results_dir, name), encoding="utf-8") as f:
        doc = json.load(f)
    version = doc.get("version", version)
    for run in doc.get("runs", []):
        tool = run.get("tool", {}).get("driver", {})
        if driver is None:
            driver = tool
        for rule in tool.get("rules", []):
            rid = rule.get("id")
            if rid and rid not in rules:
                rules[rid] = rule
        results.extend(run.get("results", []))
if driver is None:
    driver = {
        "name": "weave",
        "informationUri": "https://github.com/AtharvRaotole/weave",
        "rules": [],
    }
driver = dict(driver)
driver["rules"] = list(rules.values()) or list(driver.get("rules") or [])
doc = {
    "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
    "version": version or "2.1.0",
    "runs": [{"tool": {"driver": driver}, "results": results}],
}
with open(out_path, "w", encoding="utf-8") as f:
    json.dump(doc, f, indent=2)
    f.write("\n")
print(len(results))
PY

violations="$(python3 -c 'import json,sys; print(len(json.load(open(sys.argv[1],encoding="utf-8"))["runs"][0].get("results",[])))' "$merged")"

github_output="${GITHUB_OUTPUT:-}"
write_output() {
  local key="$1"
  local value="$2"
  if [[ -n "$github_output" ]]; then
    printf '%s=%s\n' "$key" "$value" >> "$github_output"
  fi
}

if [[ -n "${INPUT_SARIF_FILE:-}" ]]; then
  if [[ -d "$INPUT_SARIF_FILE" ]]; then
    echo "sarif-file points to a directory: $INPUT_SARIF_FILE" >&2
    exit 1
  fi
  mkdir -p "$(dirname "$INPUT_SARIF_FILE")"
  cp "$merged" "$INPUT_SARIF_FILE"
  write_output "sarif-file" "$INPUT_SARIF_FILE"
else
  write_output "sarif-file" ""
fi

if [[ "$failed" -eq 0 && "$violations" -eq 0 ]]; then
  write_output "passed" "true"
else
  write_output "passed" "false"
fi
write_output "violations-count" "$violations"

if [[ "$fail_on" == "true" && ( "$failed" -ne 0 || "$violations" -ne 0 ) ]]; then
  echo "Weave policy/check reported $violations violation(s)" >&2
  exit 1
fi
