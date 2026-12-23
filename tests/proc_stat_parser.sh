#!/usr/bin/env bash
set -euo pipefail

# One /proc/<pid>/stat parser (UC-158).
#
# The command name (field 2) is the only stat field that may contain spaces
# and parentheses, so the fields after it start at the last ") " of the line.
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB=/usr/lib/prokop
WORK="$(mktemp -d)"
# shellcheck source=tests/helpers/wait.sh
. "$ROOT_DIR/tests/helpers/wait.sh"
# shellcheck source=tests/helpers/owned_processes.sh
. "$ROOT_DIR/tests/helpers/owned_processes.sh"

process=""
cleanup() {
  if [ -n "$process" ]; then
    owned_kill KILL "$process" || true
    wait "$process" 2>/dev/null || true
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }
export PROPERTY_WORK="$WORK"

# 1.
node "$ROOT_DIR/tests/helpers/property/proc_stat.js" "$LIB"

# 2. A shell that renames itself: its command name shifts every field after
#    it for a parser that splits at the first ") ".
bash -c 'printf "%s" "x) 1 2 3" >/proc/$$/comm; : >"$1"; while [ ! -e "$2" ]; do sleep 0.1; done' \
  renamed "$WORK/ready" "$WORK/stop" &
process=$!
wait_until 10 test -e "$WORK/ready" || fail "fixture: the renamed process did not start"
[ "$(cat "/proc/$process/comm")" = "x) 1 2 3" ] || fail "fixture: the command name was not changed"
stat="$(cat "/proc/$process/stat")"
# shellcheck disable=SC2086 # split the fields after the command name
set -- ${stat##*) }
expected_ppid="$2"
expected_ticks="${20}"
[ "$expected_ppid" = "$$" ] || fail "fixture: unexpected parent $expected_ppid"
[ "$("$PROKOP_RUST_CORE" router-v1 tests/fixtures "$LIB" identity "$process")" = "$expected_ticks $expected_ppid" ] ||
  fail "identity mismatch on a command containing a closing parenthesis"
printf 'proc stat parser checks passed\n'
