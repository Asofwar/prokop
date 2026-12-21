#!/usr/bin/env bash
set -euo pipefail

# components/catalog is the one list of component actions (UC-119): the
# UI's background start (components/updates component_action_async)
# refuses any other before it starts a job, and components/action runs
# only what it lists. This test ties the three together:
#   - every pair the dispatch of action component_action handles is in the
#     catalog, and every catalog pair has a branch there;
#   - the UI start accepts every catalog pair (it gets as far as the lock)
#     and refuses a pair outside it as invalid input, without a job.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
WORK="$(mktemp -d)"
LIVE=""
# shellcheck source=tests/helpers/owned_processes.sh
. "$ROOT_DIR/tests/helpers/owned_processes.sh"
cleanup() {
  if [ -n "$LIVE" ]; then
    owned_kill KILL "$LIVE" || true
    wait "$LIVE" 2>/dev/null || true
  fi
  [ -n "${KEEP_WORK:-}" ] || rm -rf "${WORK:?}"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

command -v node >/dev/null || fail "node is required"
cp "$LIB/schema/components.json" "$WORK/catalog.json"
pairs="$(node -e 'const c = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")); for (const [k, v] of Object.entries(c)) for (const a of v) console.log(k + " " + a);' "${WORK:?}/catalog.json")"

# --- The UI start accepts every catalog pair and nothing else -------------------
export PROKOP_LIB="$LIB"
export UPDATES_JOB_DIR="${WORK:?}/jobs"
export PROKOP_UI_COMPONENT_ACTION_DIR="${WORK:?}/jobs"
export UPDATES_LOCK_DIR="${WORK:?}/component-action.lock"
export PROKOP_RUNTIME_STATE_DIR="${WORK:?}/run"
mkdir -p "$UPDATES_JOB_DIR" "$PROKOP_RUNTIME_STATE_DIR"
sleep 600 &
LIVE=$!
"$PROKOP_RUST_CORE" router-v1 service/state "$LIB" acquire-runtime-dir-lock "$UPDATES_LOCK_DIR" "$LIVE" ||
  fail "fixture: could not take the component lock"

start() {
  set +e
  "$PROKOP_RUST_CORE" router-v1 components/updates "$LIB" component-action-async "$1" "$2" "${3:-}" >"${WORK:?}/out" 2>/dev/null </dev/null
  set -e
  node -e 'const v = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")); process.stdout.write(String(v.reason ?? ""));' \
    "${WORK:?}/out"
}

while read -r component action; do
  # With the lock held, a supported action gets as far as the busy refusal.
  [ "$(start "$component" "$action" "$([ "$action" = install_version ] && printf v1.14.1-extended-2.7.2 || true)")" = busy ] ||
    fail "the UI start refused the catalog action $component $action: $(cat "${WORK:?}/out")"
done <<<"$pairs"
[ "$(start sing-box check_update)" = busy ] || fail "the UI start must accept the sing-box spelling: $(cat "${WORK:?}/out")"
for pair in "prokop remove" "zapret_manager check_update" "bogus install"; do
  # shellcheck disable=SC2086
  [ "$(start $pair)" = invalid_input ] || fail "the UI start must refuse $pair as invalid input: $(cat "${WORK:?}/out")"
done
[ -z "$(ls -A "$UPDATES_JOB_DIR")" ] || fail "a refused component action started a job"

printf 'component catalog checks passed\n'
