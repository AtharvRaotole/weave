#!/bin/sh
# Exercise the installer entry point without a network or a built wheel.
set -eu
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

cat > "$TMP/python" <<'PYTHON'
#!/bin/sh
set -eu
if [ "$#" -ge 3 ] && [ "$1" = -m ] && [ "$2" = pip ] && [ "$3" = install ]; then
  shift 3
  printf '%s\n' "$@" > "$PIP_CALL"
fi
PYTHON
chmod +x "$TMP/python"
export PYTHON="$TMP/python" PIP_CALL="$TMP/pip-call"

check_install() {
  grep -Fxq -- --no-index "$PIP_CALL"
  awk -v expected="$1" '$0 == "--find-links" { if (getline && $0 == expected) found = 1 } END { exit !found }' "$PIP_CALL"
  grep -Fxq -- "$2" "$PIP_CALL"
  rm "$PIP_CALL"
}

WEAVE_VERSION= WEAVE_FIND_LINKS="$TMP/wheels with spaces" sh "$ROOT/scripts/install.sh"
check_install "$TMP/wheels with spaces" weave-lang

WEAVE_FIND_LINKS= WEAVE_VERSION=v1.3.0 sh "$ROOT/scripts/install.sh"
check_install https://github.com/AtharvRaotole/weave/releases/expanded_assets/v1.3.0 weave-lang==1.3.0

echo 'Installer wheel-source checks passed.'
