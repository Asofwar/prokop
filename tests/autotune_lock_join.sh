#!/usr/bin/env bash
set -euo pipefail

# The control run of an apply joins the apply's autotune lock (autotune/lock,
# AT-6) with an owner record of its own (AT-11): when the apply dies by
# SIGKILL (OOM, kill -9) while the control runs, the lock stays held by the
# joined run until it ends, and no other operation takes it meanwhile (a new
# tune would tear down the live probe table). The joined run removes only its
# own record; the lock is free once both are gone.
# The real lock; stand-ins at the paths of autotune/apply and
# autotune/isolation in a copy of the library (the lock identifies its
# owners by that command line).

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=tests/helpers/owned_processes.sh
. "$ROOT_DIR/tests/helpers/owned_processes.sh"
# shellcheck source=tests/helpers/wait.sh
. "$ROOT_DIR/tests/helpers/wait.sh"
WORK="$(mktemp -d)"
BG_PIDS=()
cleanup() { owned_kill KILL "${BG_PIDS[@]}" || true; rm -rf "$WORK"; }
trap cleanup EXIT
fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }
LIB="$WORK/lib"
export PROKOP_LIB="$LIB" PROKOP_AUTOTUNE_STATE_DIR="$WORK/run/autotune"
held() { "$PROKOP_RUST_CORE" router-v1 tests/fixtures "$LIB" autotune-held; }
another() { "$PROKOP_RUST_CORE" router-v1 autotune/apply "$LIB" hold-lock "$WORK"; }
# ---- the apply dies by SIGKILL while its control runs -----------------------
"$PROKOP_RUST_CORE" router-v1 autotune/apply "$LIB" hold-lock "$WORK" >/dev/null 2>&1 &
apply=$!
BG_PIDS+=("$apply")
wait_until 20 test -s "$WORK/joined" || fail "the control run did not start"
iso="$(cat "$WORK/joined")"
[ -z "$iso" ] || BG_PIDS+=("$iso")
[ "$(find "$PROKOP_AUTOTUNE_STATE_DIR/lock" -name 'owner.*' | wc -l)" = 2 ] || fail "the joined run has no record of its own: $(ls "$PROKOP_AUTOTUNE_STATE_DIR/lock")"
kill -9 "$apply"; wait "$apply" 2>/dev/null || true
if [ -z "$iso" ] || ! kill -0 "$iso" 2>/dev/null; then fail "fixture: the control run died with the apply"; fi
[ "$(held)" = held ] || fail "the lock counts as free while the joined control run is alive"
[ "$(another)" = "apply: no lock" ] || fail "another operation took the lock while the joined control run is alive"
[ "$(find "$PROKOP_AUTOTUNE_STATE_DIR/lock" -name 'owner.*' | wc -l)" = 2 ] || fail "a refused acquire removed a live record"

# ---- the joined run ends: its record goes, the lock is free ------------------
: >"$WORK/release"
gone() { ! kill -0 "$iso" 2>/dev/null; }
wait_until 20 gone || fail "the control run did not end"
[ "$(held)" = free ] || fail "the lock is still held after the joined run ended"
rm -f "$WORK/joined"
# The dead apply's record is stale: the next apply takes the lock.
another >/dev/null || fail "the lock stayed taken after both owners were gone"
[ ! -e "$PROKOP_AUTOTUNE_STATE_DIR/lock" ] || fail "the lock outlived its owners: $(ls "$PROKOP_AUTOTUNE_STATE_DIR/lock")"

echo "autotune lock join: OK"
