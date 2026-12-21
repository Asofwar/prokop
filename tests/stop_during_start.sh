#!/usr/bin/env bash
set -euo pipefail

# An explicit stop against a start that is still at work (UC-012).
#
# A start holds reload.lock for all of `prokop start`, and a stop waits for
# that lock only for a bounded time. Neither the start that holds the lock
# nor one that still waits for it may bring Prokop back after the stop: a
# failed start must not schedule its automatic retry, a retry must not run
# after a stop, a start requested before the stop must not run after it, and
# a start that outlives the stop's wait abandons its remaining phases.
#
# Part 1 runs the real init script behind an rc.common stand-in that holds
# fd 1000 like procd.sh (so start detaches its worker, as on a router) and
# the real service/initd; `prokop` is a double. Part 2 runs the real
# service/lifecycle start with every module it calls replaced by a double.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
REAL_INITD="$ROOT_DIR/prokop/files/etc/init.d/prokop"
WORK_DIR="$(mktemp -d)"
# shellcheck source=tests/helpers/wait.sh
. "$ROOT_DIR/tests/helpers/wait.sh"
# shellcheck source=tests/helpers/owned_processes.sh
. "$ROOT_DIR/tests/helpers/owned_processes.sh"

actors=()
cleanup() {
  owned_kill KILL "${actors[@]}" || true
  pkill -KILL -f "$WORK_DIR" 2>/dev/null || true
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

EVENTS="$WORK_DIR/events"
fail() {
  printf 'FAIL: %s\n' "$1" >&2
  if [ -s "$EVENTS" ]; then
    sed 's/^/  event: /' "$EVENTS" >&2
  fi
  if [ -s "$WORK_DIR/syslog" ]; then
    sed 's/^/  syslog: /' "$WORK_DIR/syslog" >&2
  fi
  exit 1
}

mkdir -p "$WORK_DIR/bin" "$WORK_DIR/run/prokop" "$WORK_DIR/tmp"
printf 'prokop.settings=settings\n' >"$WORK_DIR/uci.state"

export TMPDIR="$WORK_DIR/tmp"
export PATH="$WORK_DIR/bin:$PATH"
export TEST_WORK="$WORK_DIR" EVENTS REAL_INITD PROKOP_RUST_CORE
export TEST_LIB="$LIB"
export RC_PROCD_LOCK="$WORK_DIR/procd_prokop.lock"
export RELOAD_LOCK="$WORK_DIR/run/prokop.reload.lock"
export STATE_DIR="$WORK_DIR/run/prokop"
export STOP_MARKER="$STATE_DIR/stop.requested"
export PROKOP_LIB="$LIB"
export PROKOP_BIN="$WORK_DIR/bin/prokop"
export PROKOP_SERVICE_INIT="$WORK_DIR/bin/init"
export PROKOP_RELOAD_LOCK_DIR="$RELOAD_LOCK"
export PROKOP_RUNTIME_STATE_DIR="$STATE_DIR"
export PROKOP_PENDING_RELOAD_FILE="$STATE_DIR/reload.pending"
export PROKOP_UCI_STATE_FILE="$WORK_DIR/uci.state"
export PROKOP_START_RETRY_DELAY_SECONDS=300
export PROKOP_STOP_RUNTIME_LOCK_WAIT_SECONDS=20
export PROKOP_UI_ACTION_TRACKED=1

# Nothing here may reach the host's syslog, nftables or init scripts.
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >>"$TEST_WORK/syslog"\n' >"$WORK_DIR/bin/logger"
printf '#!/bin/sh\nexit 1\n' >"$WORK_DIR/bin/nft"
printf '#!/bin/sh\nexit 0\n' >"$WORK_DIR/bin/ip"

# `prokop` behind initd. start can be held at a gate, exits with
# start.status and brings the modelled runtime up on success; stop records
# whether it runs inside reload.lock.
cat >"$WORK_DIR/bin/prokop" <<'SH'
#!/bin/sh
ev() { printf '%s\n' "$1" >>"$EVENTS"; }
case "$1" in
  start)
    ev "prokop start"
    while [ -e "$TEST_WORK/start.gate-armed" ] && [ ! -e "$TEST_WORK/start.gate" ]; do sleep 0.05; done
    status="$(cat "$TEST_WORK/start.status" 2>/dev/null || echo 0)"
    [ "$status" != 0 ] || : >"$TEST_WORK/runtime.up"
    ev "prokop start exit $status"
    exit "$status"
    ;;
  stop)
    owner="$("$PROKOP_RUST_CORE" router-v1 service/state "$TEST_LIB" runtime-dir-lock-owner "$RELOAD_LOCK" || true)"
    cmd=""
    [ -z "$owner" ] || cmd="$(tr '\0' ' ' <"/proc/$owner/cmdline" 2>/dev/null || true)"
    case "$cmd" in
      *"router-v1 service/initd /usr/lib/prokop stop-service"*) ev "prokop stop (locked)" ;;
      *) ev "prokop stop (unlocked)" ;;
    esac
    rm -f "$TEST_WORK/runtime.up"
    ;;
  get_status)
    if [ -e "$TEST_WORK/runtime.up" ]; then printf '{"running":1}\n'; else printf '{"running":0}\n'; fi
    ;;
esac
exit 0
SH

# /etc/init.d/prokop as procd runs it: rc.common with fd 1000 open and
# flocked (procd.sh procd_lock); bash stands in for busybox ash.
cat >"$WORK_DIR/bin/init" <<'SH'
#!/bin/sh
exec bash "$TEST_WORK/rc" "$@"
SH
cat >"$WORK_DIR/rc" <<'SH'
#!/usr/bin/env bash
action="$1"
shift
exec 1000>"$RC_PROCD_LOCK"
flock 1000
initscript="$REAL_INITD"
# shellcheck disable=SC1090
. "$REAL_INITD"
PROKOP_CORE="$PROKOP_RUST_CORE"
case "$action" in
  start) start_service "$@"; service_started ;;
  stop) stop_service "$@" ;;
  *) exit 64 ;;
esac
SH
chmod +x "$WORK_DIR/bin/"* "$WORK_DIR/rc"

initd() { "$PROKOP_RUST_CORE" router-v1 "service/initd" "$LIB" "$@"; }

has_event() { grep -qx "$1" "$EVENTS" 2>/dev/null; }
no_event() { ! grep -q "$1" "$EVENTS" 2>/dev/null; }
before() {
  awk -v first="$1" -v second="$2" '
    $0 == first && !seen_second { seen_first = 1 }
    $0 == second { seen_second = 1 }
    END { exit seen_first && seen_second ? 0 : 1 }
  ' "$EVENTS"
}

# Actors run in their own process group under a hard deadline.
start_actor() {
  (export PROKOP_TEST_LOCK_WAIT="$WORK_DIR/waiting.$BASHPID"
    exec setsid timeout -s KILL 90 "$@") &
  LAST_ACTOR=$!
  actors+=("$LAST_ACTOR")
}

# A native waiter records an unsuccessful acquire before its first sleep.
# The separate files identify each actor even when start and stop overlap.
in_lock_wait() {
  local pid path
  [ -s "$WORK_DIR/waiting.$1" ] || return 1
  read -r pid path <"$WORK_DIR/waiting.$1" || return 1
  [ "$path" = "$RELOAD_LOCK" ] && [ "$(ps -o pgid= -p "$pid" | tr -d ' ')" = "$1" ]
}

# The detached start worker of the actor's init.d start has finished (a retry
# it may have scheduled stays in the same process group).
start_worker_gone() {
  ! pgrep -g "$1" -f 'router-v1 service/initd [^ ]+ start-service' >/dev/null 2>&1
}

finish() {
  local label="$1" pid="$2" status=0
  wait_until 60 process_gone "$pid" || fail "$label did not finish"
  wait "$pid" || status=$?
  [ "$status" = 0 ] || fail "$label failed with status $status"
}

# Some other work (a subscription update, say) holds reload.lock until the
# gate opens.
hold_reload_lock() {
  rm -f "$WORK_DIR/hold.gate"
  start_actor sh -c '
    "$PROKOP_RUST_CORE" router-v1 service/state "$TEST_LIB" acquire-runtime-dir-lock "$RELOAD_LOCK" "$$" || exit 1
    : >"$TEST_WORK/hold.acquired"
    while [ ! -e "$TEST_WORK/hold.gate" ]; do sleep 0.05; done
    "$PROKOP_RUST_CORE" router-v1 service/state "$TEST_LIB" release-runtime-dir-lock "$RELOAD_LOCK" "$$"
  '
  HOLDER="$LAST_ACTOR"
  wait_until 10 test -e "$WORK_DIR/hold.acquired" || fail "the lock holder did not get reload.lock"
}

release_reload_lock() {
  : >"$WORK_DIR/hold.gate"
  wait_until 10 process_gone "$HOLDER" || fail "the lock holder did not finish"
  wait "$HOLDER" 2>/dev/null || true
}

launch_stop() {
  start_actor "$PROKOP_SERVICE_INIT" stop
  STOP_ACTOR="$LAST_ACTOR"
}

# A scheduled start retry, waiting out its delay: start-retry.pid records the
# worker (pid and start ticks) and start.retry marks the retry as pending.
fake_scheduled_retry() {
  initd schedule-start-retry "$STATE_DIR/start-retry.pid" 300 || fail "the start retry was not scheduled"
  RETRY_WORKER="$(head -n 1 "$STATE_DIR/start-retry.pid")"
  actors+=("$RETRY_WORKER")
  process_running "$RETRY_WORKER" || fail "the scheduled retry did not start"
  printf 'reason=start_failed\n' >"$STATE_DIR/start.retry"
}

retry_scheduled() {
  local pid
  [ ! -e "$STATE_DIR/start.retry" ] || return 0
  pid="$(head -n 1 "$STATE_DIR/start-retry.pid" 2>/dev/null)" || return 1
  [ -n "$pid" ] && process_running "$pid"
}

reset_case() {
  local pid
  pid="$(head -n 1 "$STATE_DIR/start-retry.pid" 2>/dev/null || true)"
  if [ -n "$pid" ]; then
    owned_kill_children KILL "$pid"
    owned_kill KILL "$pid" || true
  fi
  rm -f "$WORK_DIR"/runtime.up "$WORK_DIR"/start.status "$WORK_DIR"/start.gate "$WORK_DIR"/start.gate-armed \
    "$WORK_DIR"/hold.gate "$WORK_DIR"/hold.acquired \
    "$STATE_DIR"/start.retry "$STATE_DIR"/start-retry.pid "$STOP_MARKER"
  : >"$EVENTS"
  : >"$WORK_DIR/syslog"
  [ ! -e "$RELOAD_LOCK" ] || fail "reload.lock leaked from the previous case"
}

# 1. The detached start holds reload.lock while an explicit stop waits for
#    it, and then fails: it schedules no retry, the stop runs after it under
#    the lock, and nothing starts Prokop after the stop.
reset_case
printf '1\n' >"$WORK_DIR/start.status"
: >"$WORK_DIR/start.gate-armed"
start_actor "$PROKOP_SERVICE_INIT" start
START_ACTOR="$LAST_ACTOR"
wait_until 10 has_event "prokop start" || fail "the detached start worker did not run prokop start"
[ -d "$RELOAD_LOCK" ] || fail "the start worker runs prokop start without reload.lock"
launch_stop
wait_until 10 in_lock_wait "$STOP_ACTOR" || fail "the stop did not wait for the start's reload.lock"
[ -s "$STOP_MARKER" ] || fail "the stop did not record the stop request before waiting"
: >"$WORK_DIR/start.gate"
finish "stop during a failing start" "$STOP_ACTOR"
wait_until 20 start_worker_gone "$START_ACTOR" || fail "the start worker did not finish"
before "prokop start exit 1" "prokop stop (locked)" || fail "the stop did not run after the start under reload.lock"
retry_scheduled && fail "a start that failed during an explicit stop scheduled its automatic retry"
grep -q 'scheduled an automatic retry' "$WORK_DIR/syslog" &&
  fail "a start that failed during an explicit stop announced an automatic retry"
grep -q 'stop was requested; no automatic retry' "$WORK_DIR/syslog" ||
  fail "the start did not log why it schedules no retry"
[ "$(grep -c '^prokop start$' "$EVENTS")" = 1 ] || fail "Prokop was started again after the explicit stop"
[ -e "$STOP_MARKER" ] || fail "the explicit stop is no longer recorded"

# 2. A start that still waits for reload.lock when the stop is requested does
#    not run: whichever of them gets the lock first, the stop wins.
reset_case
printf '0\n' >"$WORK_DIR/start.status"
hold_reload_lock
start_actor "$PROKOP_SERVICE_INIT" start
START_ACTOR="$LAST_ACTOR"
wait_until 10 in_lock_wait "$START_ACTOR" || fail "the detached start did not wait for reload.lock"
launch_stop
wait_until 10 in_lock_wait "$STOP_ACTOR" || fail "the stop did not wait for reload.lock"
release_reload_lock
finish "stop requested after a waiting start" "$STOP_ACTOR"
wait_until 60 start_worker_gone "$START_ACTOR" || fail "the start worker did not finish"
no_event '^prokop start' || fail "a start requested before the explicit stop ran after it"
[ ! -e "$WORK_DIR/runtime.up" ] || fail "Prokop runs after the explicit stop"
has_event "prokop stop (locked)" || fail "the stop did not run under reload.lock"
grep -q 'start skipped: a stop was requested after it' "$WORK_DIR/syslog" ||
  fail "the skipped start was not logged"
retry_scheduled && fail "a start skipped for an explicit stop scheduled a retry"

# 2b. Control: a start requested after an earlier stop does run, and ends the
#     explicit stop.
reset_case
printf '0\n' >"$WORK_DIR/start.status"
printf 'earlier\n' >"$STOP_MARKER"
hold_reload_lock
start_actor "$PROKOP_SERVICE_INIT" start
START_ACTOR="$LAST_ACTOR"
wait_until 10 in_lock_wait "$START_ACTOR" || fail "the detached start did not wait for reload.lock"
release_reload_lock
wait_until 30 start_worker_gone "$START_ACTOR" || fail "the start worker did not finish"
has_event "prokop start exit 0" || fail "a start after an earlier stop did not run"
[ ! -e "$STOP_MARKER" ] || fail "a start after an earlier stop kept the explicit stop"

# 3. A retry that a failed start scheduled while the stop waited for
#    reload.lock is cancelled before the stop tears the runtime down.
reset_case
hold_reload_lock
launch_stop
wait_until 10 in_lock_wait "$STOP_ACTOR" || fail "the stop did not wait for reload.lock"
fake_scheduled_retry
release_reload_lock
finish "stop with a retry scheduled meanwhile" "$STOP_ACTOR"
wait_until 10 process_gone "$RETRY_WORKER" || fail "the stop left the retry scheduled meanwhile running"
[ ! -e "$STATE_DIR/start.retry" ] || fail "the stop left the retry scheduled meanwhile pending"

# 4. The WAN-up retry after an explicit stop does not start Prokop, and the
#    WAN-up handler cancels the scheduled retry.
reset_case
printf '1\n' >"$STOP_MARKER"
printf 'reason=start_failed\n' >"$STATE_DIR/start.retry"
initd retry-start-on-wan-up >/dev/null 2>&1 || fail "the WAN-up retry after a stop failed"
no_event '^prokop start' || fail "the WAN-up retry started Prokop after an explicit stop"
[ ! -e "$STATE_DIR/start.retry" ] || fail "the WAN-up retry after a stop stayed pending"
grep -q 'retry skipped: Prokop was stopped' "$WORK_DIR/syslog" || fail "the skipped WAN-up retry was not logged"
reset_case
printf '1\n' >"$STOP_MARKER"
fake_scheduled_retry
initd handle-wan-up >/dev/null 2>&1 || fail "WAN-up after a stop failed"
wait_until 10 process_gone "$RETRY_WORKER" || fail "WAN-up after a stop kept the scheduled retry"
[ ! -e "$STATE_DIR/start.retry" ] || fail "WAN-up after a stop kept the retry pending"
no_event '^prokop start' || fail "WAN-up started Prokop after an explicit stop"
# The retry's own start (reason "triggered") does not run once a stop was
# requested, even if the stop came after the retry's check.
reset_case
printf '0\n' >"$WORK_DIR/start.status"
printf '1\n' >"$STOP_MARKER"
initd start-service triggered >/dev/null 2>&1 && fail "the retry's start after an explicit stop succeeded"
no_event '^prokop start' || fail "the retry's start ran after an explicit stop"
[ -e "$STOP_MARKER" ] || fail "the retry's start ended the explicit stop"
# A retry's start that fails because a stop was requested while it ran is
# not a failed recovery.
reset_case
printf '1\n' >"$WORK_DIR/start.status"
: >"$WORK_DIR/start.gate-armed"
start_actor sh -c 'exec "$0" router-v1 service/initd "$1" start-service triggered >/dev/null 2>&1' "$PROKOP_RUST_CORE" "$LIB"
RETRY_START_ACTOR="$LAST_ACTOR"
wait_until 10 has_event "prokop start" || fail "the retry's start did not run prokop start"
printf 'stop\n' >"$STOP_MARKER"
: >"$WORK_DIR/start.gate"
wait_until 20 process_gone "$RETRY_START_ACTOR" || fail "the retry's start did not finish"
grep -q 'automatic recovery attempt failed' "$WORK_DIR/syslog" &&
  fail "a retry's start overtaken by an explicit stop was logged as a failed recovery"
retry_scheduled && fail "a retry's start overtaken by an explicit stop scheduled another retry"
# The same retry's start skipped for an earlier stop.
reset_case
printf '1\n' >"$STOP_MARKER"
initd start-service triggered >/dev/null 2>&1 || true
grep -q 'automatic recovery attempt failed' "$WORK_DIR/syslog" &&
  fail "a retry's start skipped for an explicit stop was logged as a failed recovery"
[ "$(initd retry-start-on-wan-up-action 0 1 1 1)" = skip_stopped ] ||
  fail "the retry decision ignores an explicit stop"
[ "$(initd wan-up-action 0 1 1 0 1)" = skip_stopped ] || fail "the WAN-up decision ignores an explicit stop"
[ "$(initd retry-start-on-wan-up-action 0 1 1)" = start ] || fail "the retry decision changed without a stop"

# Part 2. The real lifecycle start abandons its remaining phases once a stop
# was requested during it: before the nftables policy is applied (after the
# network I/O of the caches) and before sing-box is started.
FAKE_LIB="$WORK_DIR/fake-lib"
mkdir -p "$FAKE_LIB"
printf 'prokop.settings=settings\nprokop.settings.yacd_secret_key=0123456789abcdef\nprokop.settings.dont_touch_dhcp=1\n' >"$WORK_DIR/uci.state"

# Every module the start calls: records "<module> <mode>", can be held at a
# gate, and succeeds unless it is FAKE_FAIL. Locks go to the real
# service/state.
ln -s "$ROOT_DIR/tests/helpers/lifecycle_peer.sh" "$FAKE_LIB/peer"

run_lifecycle_start() {
  start_actor env PROKOP_TEST_DRIVER="$FAKE_LIB/peer" FAKE_GATE="$1" FAKE_FAIL="${FAKE_FAIL:-}" \
    "$PROKOP_RUST_CORE" router-v1 service/lifecycle "$LIB" start
  LIFECYCLE_ACTOR="$LAST_ACTOR"
}

# The exit status of the lifecycle start in LIFECYCLE_STATUS. Only the shell
# that started the actor can wait for it: in a command substitution `wait`
# fails ("not a child of this shell") and its status passes any "!= 0"
# check (UC-234).
lifecycle_start_status() {
  [ "$BASH_SUBSHELL" = 0 ] || fail "lifecycle_start_status runs in a subshell, which cannot wait for the lifecycle start"
  LIFECYCLE_STATUS=0
  wait_until 60 process_gone "$LIFECYCLE_ACTOR" || fail "the lifecycle start did not finish"
  wait "$LIFECYCLE_ACTOR" || LIFECYCLE_STATUS=$?
}

# 5. A stop requested while the start prepares the subscription caches.
reset_case
rm -f "$WORK_DIR/fake.gate"
run_lifecycle_start "subscription/cache prepare-caches"
wait_until 20 has_event "held subscription/cache prepare-caches" ||
  fail "the lifecycle start did not reach its subscription caches"
printf 'stop\n' >"$STOP_MARKER"
: >"$WORK_DIR/fake.gate"
lifecycle_start_status
[ "$LIFECYCLE_STATUS" != 0 ] || fail "a start abandoned for a stop reported success"
no_event '^nft/apply nft-rebuild-runtime' || fail "the start built the nftables policy after a stop request"
no_event '^service/state start-managed-sing-box-runtime' || fail "the start started sing-box after a stop request"
grep -q 'start abandoned before the nftables policy' "$WORK_DIR/syslog" || fail "the abandoned start was not logged"
no_event '^diagnostics/health record start failure' || fail "a start abandoned for a stop was recorded as a failed start"

# 6. A stop requested once the nftables policy is in place, before sing-box.
reset_case
rm -f "$WORK_DIR/fake.gate"
run_lifecycle_start "singbox/runtime init-config"
wait_until 20 has_event "held singbox/runtime init-config" ||
  fail "the lifecycle start did not reach the sing-box configuration"
printf 'stop\n' >"$STOP_MARKER"
: >"$WORK_DIR/fake.gate"
lifecycle_start_status
[ "$LIFECYCLE_STATUS" != 0 ] || fail "a start abandoned for a stop reported success"
has_event "nft/apply nft-rebuild-runtime-from-uci" || fail "the start did not reach the nftables policy"
no_event '^service/state start-managed-sing-box-runtime' || fail "the start started sing-box after a stop request"
no_event '^singbox/priority start-runtime' || fail "the start started Priority after a stop request"
has_event "service/state stop-managed-sing-box-runtime" || fail "the abandoned start did not clean up its runtime"
grep -q 'start abandoned before sing-box' "$WORK_DIR/syslog" || fail "the abandoned start was not logged"
no_event '^diagnostics/health record start failure' || fail "a start abandoned for a stop was recorded as a failed start"

# 6b. A stop requested once sing-box runs: the deferred subscription bootstrap
#     may download through it for a while, then a stop that no longer waits
#     for reload.lock tears the runtime down. The start brings up nothing
#     more (no DPI providers, no dnsmasq change, no DNS-failover or background
#     workers) and cleans up what it started. The same holds for a stop
#     requested while the DPI providers start and before the DNS-failover
#     worker.
for gate in "subscription/cache run-deferred-bootstrap" "providers/zapret2/runtime start-runtime" \
  "service/state write-current-reload-state-clean"; do
  reset_case
  rm -f "$WORK_DIR/fake.gate"
  run_lifecycle_start "$gate"
  wait_until 20 has_event "held $gate" || fail "the lifecycle start did not reach $gate"
  printf 'stop\n' >"$STOP_MARKER"
  printf '%s\n' "-- stop requested" >>"$EVENTS"
  : >"$WORK_DIR/fake.gate"
  lifecycle_start_status
  [ "$LIFECYCLE_STATUS" != 0 ] || fail "a start overtaken by a stop at $gate reported success"
  has_event "service/state start-managed-sing-box-runtime" || fail "the start did not reach sing-box before $gate"
  after_stop="$(sed -n '/^-- stop requested$/,$p' "$EVENTS")"
  for step in "providers/zapret/runtime start-runtime" "providers/zapret2/runtime start-runtime" \
    "dns/apply configure" "dns/apply restore" "singbox/dns_failover start-runtime" \
    "components/updates list-update-after-start" "service/lifecycle refresh-rulesets-after-start" \
    "diagnostics/runtime automatic-latency-test"; do
    if printf '%s\n' "$after_stop" | grep -q "^$step"; then
      fail "a start overtaken by a stop at $gate still ran $step"
    fi
  done
  printf '%s\n' "$after_stop" | grep -q '^service/state stop-managed-sing-box-runtime' ||
    fail "a start overtaken by a stop at $gate did not stop the sing-box it started"
  grep -q 'start abandoned before' "$WORK_DIR/syslog" || fail "the start abandoned at $gate was not logged"
  no_event '^diagnostics/health record start failure' ||
    fail "a start abandoned for a stop at $gate was recorded as a failed start"
done

# 6c. Control: a start that fails without a stop request is recorded as a
#     failed start.
reset_case
rm -f "$WORK_DIR/fake.gate"
FAKE_FAIL="subscription/cache run-deferred-bootstrap"
run_lifecycle_start ""
FAKE_FAIL=""
lifecycle_start_status
[ "$LIFECYCLE_STATUS" != 0 ] || fail "a failing start reported success"
has_event "diagnostics/health record start failure" || fail "a failed start without a stop request was not recorded"

# 7. Control: without a stop request the same start reaches sing-box, and an
#    earlier stop request does not hold it back.
reset_case
rm -f "$WORK_DIR/fake.gate"
printf 'earlier\n' >"$STOP_MARKER"
run_lifecycle_start ""
lifecycle_start_status
[ "$LIFECYCLE_STATUS" = 0 ] || fail "a start without a stop request failed with status $LIFECYCLE_STATUS"
has_event "service/state start-managed-sing-box-runtime" || fail "a start without a stop request did not start sing-box"
for step in "providers/zapret/runtime start-runtime" "providers/zapret2/runtime start-runtime" \
  "dns/apply restore" "singbox/dns_failover start-runtime"; do
  has_event "$step" || fail "a start without a stop request did not run $step"
done
wait_until 20 has_event "service/lifecycle refresh-rulesets-after-start" ||
  fail "a start without a stop request did not start its background workers"
has_event "diagnostics/health record start success" || fail "a start without a stop request was not recorded"
[ ! -e "$STOP_MARKER" ] || fail "a start kept an earlier explicit stop"

printf 'stop during start checks passed\n'
