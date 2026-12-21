#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=tests/helpers/reload_fixture.sh
. "$(dirname "${BASH_SOURCE[0]}")/helpers/reload_fixture.sh"

start() {
  local expected="$1" rc=0
  reset_case
  rm -f "$PROKOP_RUNTIME_STATE_DIR/start.explicit"
  touch "$STOP_MARKER"
  PROKOP_TEST_DRIVER="$PROKOP_PEER" VALIDATE=23 \
    "$PROKOP_RUST_CORE" router-v1 service/lifecycle "$REAL_LIB" start || rc=$?
  [ "$rc" = "$expected" ] || fail "expected $expected, got $rc"
  [ ! -e "$STOP_MARKER" ] || fail "explicit start left a stop request"
  [ -s "$PROKOP_RUNTIME_STATE_DIR/start.explicit" ] || fail "explicit start not recorded"
  [ ! -e "$PROKOP_RUNTIME_STATE_DIR/start.in-progress" ] || fail "leaked start marker"
  [ ! -e "$PROKOP_SUBSCRIPTION_UPDATE_LOCK_DIR" ] || fail "leaked subscription lock"
  if [ "$rc" = 23 ]; then
    has_event 'cold start' || fail "skipped cold start"
  elif has_event 'cold start\|stop-managed\|start-managed'; then
    fail "disturbed the existing instance"
  fi
}

start 0
GUARD=transition start 1
GUARD=restore start 1
GUARD=dpi start 1
STARTING=1 GUARD=dpi start 1
STARTING=1 GUARD=restore start 23
STARTING=1 start 23
touch "$PROKOP_MANAGED_UPGRADE_SING_BOX_MARKER"
start 0
STARTING=1 UNRESOLVED=1 start 1
has_event 'dns restore' || fail "DNS still points to a stopped sing-box after an unresolved upgrade"
rm -f "$PROKOP_MANAGED_UPGRADE_SING_BOX_MARKER"
STARTING=1 CONFLICT=1 start 1
has_event 'dns restore' || fail "DNS still points to a stopped sing-box after a conflict"
echo 'idempotent start checks passed'
