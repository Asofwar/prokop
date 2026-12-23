#!/usr/bin/env bash
set -euo pipefail

# A stop that overtakes a reload in progress holds for the rest of that
# reload (D-15(a), UC-056).
#
# The reload holds reload.lock; init.d stop_service records the stop request,
# waits for the lock only for a bounded time and then stops without it. The
# reload checked for a stop only when it began: once past that check it
# started the new sing-box, Priority, DNS failover, the DPI providers, the new
# nft table and the dnsmasq change after the stop had torn the runtime down,
# and a transition that failed because of the teardown was "rolled back" by
# starting the previous sing-box again. Prokop then showed "Stopped by user"
# with a lone sing-box behind it.
#
# Now every start, commit and rollback step of the reload gives way to a
# recorded stop request: the reload is abandoned, leaves sing-box stopped and
# the teardown to the stop, and reports no failure (the next explicit start
# applies the whole configuration).
#
# The reload is the real service/lifecycle under reload.lock; the stop is
# the real init.d stop_service and service/initd, with a backend that
# stands in for `prokop stop` (tears the modelled runtime down). Locks and
# the stop marker go through the real service/state; sing-box, nft and
# the modules the reload calls are modelled.

# shellcheck source=tests/helpers/reload_fixture.sh
. "$(dirname "${BASH_SOURCE[0]}")/helpers/reload_fixture.sh"

start_actor() {
  setsid timeout -s KILL 90 "$@" &
  LAST_ACTOR=$!
  actors+=("$LAST_ACTOR")
}

finish() {
  local label="$1" pid="$2" out="$3" status=0
  wait_until 60 process_gone "$pid" || fail "$label did not finish"
  wait "$pid" || status=$?
  [ "$status" = 0 ] || fail "$label failed with status $status: $(cat "$out")"
}

# The reload runs until it is held at HOLD_AT; a stop that gives up waiting
# for reload.lock after STOP_WAIT seconds tears the runtime down; then the
# reload goes on.
reload_overtaken_by_stop() {
  local plan="$1" hold_at="$2"
  : >"$GATE.armed"
  start_actor env PLAN="$plan" HOLD_AT="$hold_at" "$WORK_DIR/reload" "" >"$WORK_DIR/reload.out" 2>&1
  RELOAD_PID="$LAST_ACTOR"
  wait_until 30 has_event "^held at $hold_at\$" || fail "the reload did not reach $hold_at"
  start_actor env PROKOP_BIN="$WORK_DIR/bin/prokop" PROKOP_LIB="$REAL_LIB" \
    PROKOP_STOP_RUNTIME_LOCK_WAIT_SECONDS="${STOP_WAIT:-1}" sh "$WORK_DIR/rc" stop >"$WORK_DIR/stop.out" 2>&1
  STOP_PID="$LAST_ACTOR"
  if [ "${STOP_WAIT:-1}" -le 1 ]; then
    finish "the stop" "$STOP_PID" "$WORK_DIR/stop.out"
  else
    wait_until 10 test -e "$STOP_MARKER" || fail "the stop did not record its request"
  fi
  : >"$GATE"
  finish "the reload overtaken by the stop" "$RELOAD_PID" "$WORK_DIR/reload.out"
  finish "the stop" "$STOP_PID" "$WORK_DIR/stop.out"
}

assert_nothing_started_after_stop() {
  local label="$1" anchor="${2:-stop end}"
  ! event_after '^start-managed$' "$anchor" || fail "$label: sing-box was started after the stop"
  ! event_after '^(priority|dns_failover|zapret|zapret2|byedpi) (start-runtime|restore-runtime)$' "$anchor" ||
    fail "$label: an auxiliary or DPI runtime was started after the stop"
  ! event_after '^nft nft-(apply|commit)-candidate-batch$' "$anchor" || fail "$label: the nft table was rebuilt after the stop"
  ! event_after '^dns (configure|restore)' "$anchor" || fail "$label: dnsmasq was changed after the stop"
  [ "$(cat "$SING_BOX_STATE")" = stopped ] || fail "$label: sing-box runs after the stop"
  [ ! -e "$NFT_TABLE_FILE" ] || fail "$label: the nft table is back after the stop"
  ! has_event '^health record reload' || fail "$label: the abandoned reload was recorded as a success or a failure"
  grep -q 'reload abandoned' "$WORK_DIR/syslog" || fail "$label: the abandoned reload was not logged"
  [ -e "$STOP_MARKER" ] || fail "$label: the explicit stop is not recorded"
  [ ! -e "$RELOAD_LOCK" ] || fail "$label: reload.lock was left behind"
}

SINGBOX_PLAN="has_work=1 needs_sing_box_reload=1 changed_sing_box=1"
NFT_DNS_PLAN="has_work=1 needs_nft_rebuild=1 needs_dnsmasq_configure=1"
DPI_PLAN="has_work=1 needs_zapret_restart=1"
DPI_DNS_PLAN="has_work=1 needs_zapret_restart=1 needs_dnsmasq_configure=1"

# 0. Controls: without a stop each reload applies its plan.
reset_case
: >"$GATE"
env PLAN="$SINGBOX_PLAN" "$WORK_DIR/reload" "" >"$WORK_DIR/reload.out" 2>&1 || fail "the sing-box reload failed: $(cat "$WORK_DIR/reload.out")"
has_event '^start-managed$' || fail "the sing-box reload did not start the new sing-box"
has_event '^priority start-runtime$' || fail "the sing-box reload did not restart Priority"
reset_case
: >"$GATE"
env PLAN="$NFT_DNS_PLAN" "$WORK_DIR/reload" "" >"$WORK_DIR/reload.out" 2>&1 || fail "the nft reload failed: $(cat "$WORK_DIR/reload.out")"
has_event '^nft nft-apply-candidate-batch$' || fail "the nft reload did not apply the new table"
has_event '^dns configure' || fail "the nft reload did not configure dnsmasq"
reset_case
: >"$GATE"
env PLAN="$DPI_PLAN" "$WORK_DIR/reload" "" >"$WORK_DIR/reload.out" 2>&1 || fail "the DPI reload failed: $(cat "$WORK_DIR/reload.out")"
has_event '^zapret start-runtime$' || fail "the DPI reload did not restart Zapret"

# 1. The stop gives up waiting while the reload publishes the new sing-box
#    configuration (sing-box is down): the reload does not start it.
reset_case
reload_overtaken_by_stop "$SINGBOX_PLAN" commit-config-stage
assert_nothing_started_after_stop "stop during the sing-box switch"

# 2. The stop tears the runtime down while the reload verifies the new
#    sing-box: the failed verification is not "rolled back" by starting the
#    previous sing-box again.
reset_case
reload_overtaken_by_stop "$SINGBOX_PLAN" wait-stable
has_event '^wait-stable failed$' || fail "the verification did not see the teardown"
assert_nothing_started_after_stop "stop during the sing-box verification"

# 3. The stop gives up waiting while the reload builds its nft candidate: the
#    candidate is not committed and dnsmasq is not pointed at a stopped
#    sing-box.
reset_case
reload_overtaken_by_stop "$NFT_DNS_PLAN" nft-rebuild
assert_nothing_started_after_stop "stop during the nft rebuild"

# 4. The stop gives up waiting while the reload snapshots the DPI provider it
#    is about to restart: the provider is not started again.
reset_case
reload_overtaken_by_stop "$DPI_PLAN" "zapret snapshot-runtime"
assert_nothing_started_after_stop "stop before the DPI switch"

# 5. A stop that is still waiting for reload.lock when the reload reaches the
#    sing-box start: the reload does not start it either, and the stop then
#    runs under the lock.
reset_case
STOP_WAIT=20 reload_overtaken_by_stop "$SINGBOX_PLAN" commit-config-stage
assert_nothing_started_after_stop "stop waiting during the sing-box switch" "held at commit-config-stage"
grep -q 'did not get the runtime lock' "$WORK_DIR/syslog" && fail "the waiting stop did not get reload.lock"

# 6. The stop gives up waiting once the reload has switched the DPI provider:
#    dnsmasq is not pointed at the stopped runtime.
reset_case
reload_overtaken_by_stop "$DPI_DNS_PLAN" dpi-guard-removal
assert_nothing_started_after_stop "stop before the dnsmasq change"

# 7. A stop still waiting for reload.lock when the reload reaches its DPI
#    switch: the reload leaves sing-box stopped behind, so that init.d tells
#    a snapshot restore or an autotune apply "stopped" rather than a reload
#    that ran, before the stop has even begun its teardown.
reset_case
STOP_WAIT=20 reload_overtaken_by_stop "$DPI_PLAN" "zapret snapshot-runtime"
assert_nothing_started_after_stop "stop waiting before the DPI switch" "held at zapret snapshot-runtime"
has_event '^reload returned, sing-box stopped$' || fail "the abandoned reload left sing-box running for init.d to report"

printf 'reload overtaken by stop checks passed\n'
