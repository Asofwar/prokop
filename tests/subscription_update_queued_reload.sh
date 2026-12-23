#!/usr/bin/env bash
set -eo pipefail

# A subscription update does not record the reload state as applied while a
# reload is queued (UC-057 follow-up).
#
# A subscription update with changes applies the sing-box configuration only
# and then records the current configuration as the applied reload state. A
# reload queued meanwhile has not been applied: init.d queues every reload
# while the list worker runs its downloads without reload.lock, and a
# subscription update now runs next to them. When the recorded state already
# held that reload's changes, the queued reload found nothing to do ("Reload
# skipped: runtime-relevant configuration is unchanged") and, for a list
# source changed during a list update, the new source was never downloaded.
# The recorded state is left to the queued reload, whether it was queued
# before the update or while it ran; without one the update records it.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
UPDATES_MODULE=components/updates
REAL_LIB="$ROOT_DIR/rust/src/router"
WORK_DIR="$(mktemp -d)"
: >"$WORK_DIR/start.explicit"

cleanup() {
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  [ ! -s "$WORK_DIR/calls.log" ] || sed 's/^/  call: /' "$WORK_DIR/calls.log" >&2
  exit 1
}

RUN="$WORK_DIR/run"
PENDING="$RUN/reload.pending"
RELOAD_STATE="$WORK_DIR/reload-state"

run_update() {
  : >"$WORK_DIR/calls.log"
  mkdir -p "$WORK_DIR/tmp" "$RUN"
  env \
    TMPDIR="$WORK_DIR/tmp" \
    PROKOP_TEST_DRIVER="$ROOT_DIR/tests/helpers/subscription_peer.sh" \
    PROKOP_RUNTIME_STATE_DIR="$RUN" \
    PROKOP_EXPLICIT_START_FILE="$WORK_DIR/start.explicit" \
    PROKOP_SUBSCRIPTION_UPDATE_LOCK_DIR="$RUN/subscription-update.lock" \
    PROKOP_RELOAD_LOCK_DIR="$RUN/reload.lock" \
    PROKOP_SUBSCRIPTION_UPDATE_STATE_DIR="$RUN/subscription-update" \
    PROKOP_SUBSCRIPTION_UPDATE_JOB_DIR="$RUN/subscription-update-jobs" \
    PROKOP_SUBSCRIPTION_LINKS_DIR="$RUN/subscription-links" \
    PROKOP_SUBSCRIPTION_METADATA_DIR="$RUN/subscription-metadata" \
    PROKOP_OUTBOUND_METADATA_DIR="$RUN/outbound-metadata" \
    PROKOP_SECTION_CACHE_DIR="$RUN/section-cache" \
    PROKOP_RUNTIME_CACHE_FORMAT_FILE="$RUN/cache-format" \
    PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_DIR="$WORK_DIR/persistent/subscription-cache" \
    PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_FORMAT_FILE="$WORK_DIR/persistent/subscription-cache/cache-format" \
    PROKOP_PENDING_RELOAD_FILE="$PENDING" \
    PROKOP_RELOAD_STATE_FILE="$RUN/reload-state" \
    PROKOP_RULE_CONDITION_CACHE_DIR="$RUN/rule-condition-cache" \
    FAKE_RELOAD_STATE="$RELOAD_STATE" \
    FAKE_CALL_LOG="$WORK_DIR/calls.log" \
    "$PROKOP_RUST_CORE" router-v1 "$UPDATES_MODULE" "$REAL_LIB" subscription-update-if-due
}

applied() {
  grep -qx 'singbox/providers:requested' "$WORK_DIR/calls.log" &&
    grep -qx 'service/state:start-managed-sing-box-runtime' "$WORK_DIR/calls.log"
}
recorded() { [ "$(cat "$RELOAD_STATE" 2>/dev/null)" = current ]; }
drained() { grep -qx 'service/state:run-pending-reload-if-requested' "$WORK_DIR/calls.log"; }

# 1. A reload was queued before the update (a list source changed while the
#    list worker downloads).
rm -f "$RELOAD_STATE"
mkdir -p "$RUN"
printf 'reason=on_config_change\nupdated_at=1\nrequest=1\n' >"$PENDING"
run_update || fail "1: the subscription update failed"
applied || fail "1: the subscription update did not apply sing-box"
! recorded || fail "1: the subscription update recorded the reload state over a queued reload"
drained || fail "1: the subscription update did not hand the queued reload on"

# 2. A reload is queued while the update runs.
rm -f "$RELOAD_STATE" "$PENDING"
FAKE_QUEUE_DURING_UPDATE=1 run_update || fail "2: the subscription update failed"
applied || fail "2: the subscription update did not apply sing-box"
[ -e "$PENDING" ] || fail "2: fixture: no reload was queued during the update"
! recorded || fail "2: the subscription update recorded the reload state over a reload queued meanwhile"
drained || fail "2: the subscription update did not hand the queued reload on"

# 3. Nothing is queued: the update records the state it applied, as before.
rm -f "$RELOAD_STATE" "$PENDING"
run_update || fail "3: the subscription update failed"
recorded || fail "3: the subscription update did not record the reload state"

printf 'subscription_update_queued_reload: ok\n'
