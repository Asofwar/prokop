#!/usr/bin/env bash
set -euo pipefail

# The outcome of a Prokop start or restart (UC-013).
#
# procd.sh opens its lock on fd 1000 for every init.d call, so start_service
# always detaches the start worker and `/etc/init.d/prokop start|restart`
# exits 0 before the start has run. Callers that act on the outcome (the
# Direct Proxy rollback, the restart after a component change, the WAN-up
# retry, the package postinst, a UI start) must learn the real result:
# service/initd start-and-wait runs the same init.d command, waits for the
# detached worker's own result and then checks the runtime.
#
# The init script is the real one behind an rc.common stand-in that holds fd
# 1000 like procd.sh; its backend `prokop` fails or succeeds on demand and
# reports the runtime as running or not. The component action paths are
# checked on the real action functions with doubles.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
REAL_INITD="$ROOT_DIR/prokop/files/etc/init.d/prokop"
WORK_DIR="$(mktemp -d)"
# shellcheck source=tests/helpers/wait.sh
. "$ROOT_DIR/tests/helpers/wait.sh"
# shellcheck source=tests/helpers/owned_processes.sh
. "$ROOT_DIR/tests/helpers/owned_processes.sh"

# Detached Rust retry timers own the PID file until the next attempt.
kill_retry_workers() {
  local pid
  for pid in $(pgrep -f "$WORK_DIR/run/prokop/start-retry.pid" 2>/dev/null); do
    owned_kill_children KILL "$pid"
    owned_kill KILL "$pid" || true
  done
  rm -f "$WORK_DIR/run/prokop/start-retry.pid"
}

cleanup() {
  local owner
  # A detached start worker that still runs (a slow start when a check
  # failed) would schedule its retry once its `prokop start` is killed: stop
  # it first by the reload.lock it holds.
  owner="$("$PROKOP_RUST_CORE" router-v1 "service/state" "$LIB" runtime-dir-lock-owner "$PROKOP_RELOAD_LOCK_DIR" 2>/dev/null || true)"
  [ -z "$owner" ] || owned_kill KILL "$owner" || true
  # Scheduled retries, detached start workers and UI waiters.
  kill_retry_workers
  pkill -KILL -f "$WORK_DIR" 2>/dev/null || true
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

mkdir -p "$WORK_DIR/bin" "$WORK_DIR/run/prokop" "$WORK_DIR/tmp" "$WORK_DIR/proc"
# An upgrade restarts Prokop only on a configuration this release has
# migrated (UC-026).
# shellcheck source=tests/helpers/migrated_config.sh
. "$ROOT_DIR/tests/helpers/migrated_config.sh"
{
  printf 'prokop.settings=settings\n'
  migrated_settings_state "$LIB" "$WORK_DIR"
} >"$WORK_DIR/uci.state" || fail "could not describe a migrated configuration"
printf "config settings 'settings'\n" >"$WORK_DIR/prokop.conf"

export TMPDIR="$WORK_DIR/tmp"
export PATH="$WORK_DIR/bin:$PATH"
export TEST_WORK="$WORK_DIR" REAL_INITD PROKOP_RUST_CORE
export TEST_LIB="$LIB"
export RC_PROCD_LOCK="$WORK_DIR/procd_prokop.lock"
export PROKOP_LIB="$LIB"
export PROKOP_BIN="$WORK_DIR/bin/prokop"
export PROKOP_SERVICE_INIT="$WORK_DIR/bin/init"
export PROKOP_RELOAD_LOCK_DIR="$WORK_DIR/run/prokop.reload.lock"
export PROKOP_RUNTIME_STATE_DIR="$WORK_DIR/run/prokop"
export PROKOP_PENDING_RELOAD_FILE="$WORK_DIR/run/prokop/reload.pending"
export PROKOP_UCI_STATE_FILE="$WORK_DIR/uci.state"
export PROKOP_START_RETRY_DELAY_SECONDS=300
export PROKOP_START_WAIT_TIMEOUT_SECONDS=20
export PROKOP_START_SETTLE_SECONDS=6
export PROKOP_UI_ACTION_TRACKED=1

# Nothing here may reach the host's syslog, nftables or init scripts.
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >>"$TEST_WORK/syslog"\n' >"$WORK_DIR/bin/logger"
printf '#!/bin/sh\nexit 1\n' >"$WORK_DIR/bin/nft"

# `prokop` behind initd: start exits with start.status and brings the
# modelled runtime up when runtime.comes-up exists.
cat >"$WORK_DIR/bin/prokop" <<'SH'
#!/bin/sh
case "$1" in
  start)
    printf 'start\n' >>"$TEST_WORK/starts"
    # A slow cold start runs until start.slow is removed.
    n=0
    while [ -e "$TEST_WORK/start.slow" ] && [ "$n" -lt 600 ]; do n=$((n + 1)); sleep 0.1; done
    status="$(cat "$TEST_WORK/start.status" 2>/dev/null || echo 0)"
    [ "$status" != 0 ] || [ ! -e "$TEST_WORK/runtime.comes-up" ] || : >"$TEST_WORK/runtime.up"
    # A reload drained right after the start takes the runtime out of
    # "stably running" for a moment.
    if [ "$status" = 0 ] && [ -e "$TEST_WORK/runtime.comes-up-later" ]; then
      (sleep 2; : >"$TEST_WORK/runtime.up") </dev/null >/dev/null 2>&1 &
    fi
    exit "$status"
    ;;
  stop) rm -f "$TEST_WORK/runtime.up" ;;
  get_status)
    if [ -e "$TEST_WORK/runtime.up" ]; then printf '{"running":1}\n'; else printf '{"running":0}\n'; fi
    ;;
esac
exit 0
SH

# /etc/init.d/prokop as procd runs it: rc.common with fd 1000 open and
# flocked (procd.sh procd_lock); bash stands in for busybox ash (dash has no
# file descriptor above 9). start and restart return service_started's
# status, as rc.common does.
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
PROKOP_LIB="$TEST_LIB"
PROKOP_CORE="${TEST_CORE:-$PROKOP_RUST_CORE}"
case "$action" in
  start) start_service "$@"; service_started ;;
  stop) stop_service "$@" ;;
  restart) stop_service; start_service "$@"; service_started ;;
  *) exit 64 ;;
esac
SH

# ui asks service/state whether the runtime is stably running.
export PROKOP_TEST_DRIVER="$WORK_DIR/bin/peer"
cat >"$WORK_DIR/bin/peer" <<'SH'
#!/bin/sh
case "${2:-}" in
  service/state)
    if [ "${4:-}" = prokop-stably-running ]; then
      [ -e "$TEST_WORK/runtime.up" ]
      exit $?
    fi
    ;;
  dns/apply | diagnostics/health) exit 0 ;;
esac
exec "$PROKOP_RUST_CORE" "$@"
SH
chmod +x "$WORK_DIR/bin/"* "$WORK_DIR/rc"

initd() { "$PROKOP_RUST_CORE" router-v1 "service/initd" "$LIB" "$@"; }

reset_case() {
  kill_retry_workers
  rm -f "$WORK_DIR/runtime.up" "$WORK_DIR/runtime.comes-up" "$WORK_DIR/runtime.comes-up-later" "$WORK_DIR/start.status" \
    "$PROKOP_RUNTIME_STATE_DIR"/start.retry "$PROKOP_RUNTIME_STATE_DIR"/stop.requested
  : >"$WORK_DIR/syslog"
}

start_fails() { printf '1\n' >"$WORK_DIR/start.status"; }
start_succeeds() { printf '0\n' >"$WORK_DIR/start.status"; : >"$WORK_DIR/runtime.comes-up"; }

# timed ACTION: the start-and-wait status; failures must be reported within
# a bounded time, not by running into the wait timeout.
timed_wait() {
  local began status=0
  began="$(date +%s)"
  initd start-and-wait "$@" >"$WORK_DIR/wait.out" 2>&1 || status=$?
  WAIT_SECONDS=$(($(date +%s) - began))
  return "$status"
}

# 1. The detached start still returns at once with 0 (procd), but its
#    failure reaches a caller that waits for it.
reset_case
start_fails
status=0
"$PROKOP_SERVICE_INIT" start >"$WORK_DIR/init.out" 2>&1 || status=$?
[ "$status" = 0 ] || fail "a detached init.d start no longer returns at once: status $status"
# Its worker fails afterwards and schedules a retry.
wait_until 10 file_nonempty "$PROKOP_RUNTIME_STATE_DIR/start-retry.pid" ||
  fail "the detached start worker did not fail and schedule its retry"
reset_case
start_fails
timed_wait start && fail "a failed start was reported as successful to a waiting caller"
[ "$WAIT_SECONDS" -lt "$PROKOP_START_WAIT_TIMEOUT_SECONDS" ] ||
  fail "a failed start was only noticed after the wait timeout"
# The failed start scheduled its retry; that later start is not the one the
# caller waited for and must not report under its request.
retry_timer() {
  local pid
  pid="$(head -n 1 "$PROKOP_RUNTIME_STATE_DIR/start-retry.pid" 2>/dev/null)" || return 1
  [[ $pid =~ ^[1-9][0-9]*$ ]] && process_running "$pid" || return 1
  tr '\0' '\n' <"/proc/$pid/cmdline" | grep -Fxq 'start-retry-timer' || return 1
  printf '%s\n' "$pid"
}
wait_until 10 retry_timer >/dev/null || fail "the failed start scheduled no retry"
if tr '\0' '\n' <"/proc/$(retry_timer)/environ" | grep -q '^PROKOP_START_REQUEST='; then
  fail "the scheduled retry inherited the waiting caller's start request"
fi

# 2. A start that succeeds and leaves the runtime running.
reset_case
start_succeeds
timed_wait start || fail "a successful start was reported as failed: $(cat "$WORK_DIR/wait.out")"

# 3. A start whose backend reports success while the runtime is not running.
reset_case
printf '0\n' >"$WORK_DIR/start.status"
timed_wait start && fail "a start that left no running runtime was reported as successful"
# ... but only briefly after its result: the runtime is given time to settle.
reset_case
printf '0\n' >"$WORK_DIR/start.status"
: >"$WORK_DIR/runtime.comes-up-later"
timed_wait start || fail "a start whose runtime settled shortly after its result was reported as failed"

# 3b. A result that its caller no longer waits for (the wait timed out) does
#     not stay in the runtime state directory for good: the next wait removes
#     results older than the wait timeout, and leaves recent ones alone.
reset_case
start_succeeds
printf 'status=0\n' >"$PROKOP_RUNTIME_STATE_DIR/start-result.gone.1"
touch -d '1 hour ago' "$PROKOP_RUNTIME_STATE_DIR/start-result.gone.1"
printf 'status=0\n' >"$PROKOP_RUNTIME_STATE_DIR/start-result.recent.1"
timed_wait start || fail "a successful start was reported as failed: $(cat "$WORK_DIR/wait.out")"
[ ! -e "$PROKOP_RUNTIME_STATE_DIR/start-result.gone.1" ] || fail "a start result nobody waits for was left behind"
[ -e "$PROKOP_RUNTIME_STATE_DIR/start-result.recent.1" ] || fail "a recent start result was removed"
rm -f "$PROKOP_RUNTIME_STATE_DIR/start-result.recent.1"

# 4. restart: stop, then the detached start.
reset_case
start_fails
timed_wait restart && fail "a failed restart was reported as successful"
reset_case
start_succeeds
timed_wait restart || fail "a successful restart was reported as failed: $(cat "$WORK_DIR/wait.out")"

# 5. A worker that cannot be launched at all fails the init.d start itself.
reset_case
start_succeeds
status=0
TEST_CORE="$WORK_DIR/missing-initd" "$PROKOP_SERVICE_INIT" start >"$WORK_DIR/init.out" 2>&1 || status=$?
[ "$status" != 0 ] || fail "init.d start reported success without a start worker"

# No result is left behind for callers that are gone.
if ls "$PROKOP_RUNTIME_STATE_DIR"/start-result.* >/dev/null 2>&1; then
  fail "start results were left in the runtime state directory"
fi

# 6. The WAN-up retry start (reason "triggered") reports its own outcome:
#    "recovered" only after the start really succeeded.
reset_case
start_succeeds
initd start-service triggered >/dev/null 2>&1 || fail "a successful retry start failed"
grep -q 'recovered automatically after a failed start' "$WORK_DIR/syslog" ||
  fail "a successful retry start did not report the recovery"
reset_case
start_fails
initd start-service triggered >/dev/null 2>&1 && fail "a failed retry start succeeded"
grep -q 'recovered automatically' "$WORK_DIR/syslog" && fail "a failed retry start was logged as a recovery"
grep -q 'automatic recovery attempt failed' "$WORK_DIR/syslog" ||
  fail "a failed retry start was not logged as a failed recovery"

# 7. A UI start (service/ui job worker, service disabled on this host)
#    finishes as failed when the start fails, and as success when it works.
export PROKOP_UI_STATE_DIR="$WORK_DIR/ui-state"
export PROKOP_UI_SERVICE_ACTION_DIR="$PROKOP_UI_STATE_DIR/service-actions"
export PROKOP_UI_SERVICE_ACTION_LOCK_DIR="$PROKOP_UI_STATE_DIR/service-actions.lock"
export PROKOP_UI_LATENCY_ACTION_DIR="$PROKOP_UI_STATE_DIR/latency-actions"
export PROKOP_UI_COMPONENT_ACTION_DIR="$PROKOP_UI_STATE_DIR/component-actions"
export PROKOP_UI_SUBSCRIPTION_ACTION_DIR="$PROKOP_UI_STATE_DIR/subscription-actions"
export PROKOP_UI_SERVICE_ACTION_SETTLE_SECONDS=1
export PROKOP_UI_SERVICE_ACTION_TIMEOUT_SECONDS=20
ui() { "$PROKOP_RUST_CORE" router-v1 "service/ui" "$LIB" "$@"; }
ui_start() {
  local job
  job="$(ui service-action-begin-if-idle start ui)" || fail "could not begin a UI start job"
  ui service-action-worker "$PROKOP_UI_SERVICE_ACTION_DIR/$job.json" start "$job" "" >/dev/null 2>&1 || true
  UI_JOB="$PROKOP_UI_SERVICE_ACTION_DIR/$job.json"
}
reset_case
start_fails
began="$(date +%s)"
ui_start
grep -q '"success": *false' "$UI_JOB" || fail "a failed UI start finished as success: $(cat "$UI_JOB")"
[ "$(($(date +%s) - began))" -lt "$PROKOP_UI_SERVICE_ACTION_TIMEOUT_SECONDS" ] ||
  fail "a failed UI start was only reported after the action timeout"
reset_case
start_succeeds
ui_start
grep -q '"success": *true' "$UI_JOB" || fail "a successful UI start did not finish as success: $(cat "$UI_JOB")"
unset PROKOP_UI_ACTION_TRACKED

# 8. The package postinst restores the pre-upgrade service and reports a
#    start that did not come up, without failing the package operation: the
#    failed start schedules its own retry, and opkg configures a package whose
#    postinst failed again on every later install. The upgrade hand-off is
#    consumed either way, so such a re-run neither waits for the runtime that
#    came up meanwhile nor starts a Prokop that was stopped since.
postinst() {
  PROKOP_POSTINST_START_WAIT_SECONDS="${POSTINST_WAIT:-15}" \
  PROKOP_INIT="$PROKOP_SERVICE_INIT" \
  PROKOP_CONFIG_PATH="$WORK_DIR/prokop.conf" \
  PROKOP_DEFAULT_CONFIG_PATH="$WORK_DIR/prokop.conf" \
  PROKOP_PACKAGE_UPGRADE_STATE="$WORK_DIR/was-running" \
  PROKOP_PROC_DIR="$WORK_DIR/proc" \
  PROKOP_RC_D_DIR="$WORK_DIR/rc.d" \
  PROKOP_TORRSERVER_DIRECT_INIT="$WORK_DIR/missing-torrserver-direct-init" \
  PROKOP_UPGRADE_SING_BOX_WAIT_SECONDS=1 \
    "$PROKOP_RUST_CORE" router-v1 "service/package" "$LIB" postinst >"$WORK_DIR/postinst.out" 2>&1
}
starts() { grep -c '^start$' "$WORK_DIR/starts" 2>/dev/null || true; }
reset_case
rm -f "$WORK_DIR/starts"
start_fails
printf '1\n' >"$WORK_DIR/was-running"
postinst || fail "postinst failed the package operation for a start that failed: $(cat "$WORK_DIR/postinst.out")"
grep -q 'did not start after the package upgrade' "$WORK_DIR/postinst.out" ||
  fail "postinst did not report the start that failed: $(cat "$WORK_DIR/postinst.out")"
[ ! -e "$WORK_DIR/was-running" ] || fail "postinst kept the upgrade hand-off of a failed start"
[ "$(starts)" = 1 ] || fail "postinst did not attempt the start exactly once"
# The retry brought Prokop up (a sing-box runs); opkg configures the package
# again during an unrelated install.
kill_retry_workers
mkdir -p "$WORK_DIR/proc/4242"
ln -s /usr/bin/sing-box "$WORK_DIR/proc/4242/exe"
began="$(date +%s)"
postinst || fail "a postinst re-run with Prokop running failed: $(cat "$WORK_DIR/postinst.out")"
[ "$(($(date +%s) - began))" -lt 5 ] || fail "a postinst re-run waited for the running sing-box"
[ "$(starts)" = 1 ] || fail "a postinst re-run started Prokop again"
rm -rf "$WORK_DIR/proc/4242"
# The user has stopped Prokop since; a re-run does not start it.
start_succeeds
postinst || fail "a postinst re-run with Prokop stopped failed: $(cat "$WORK_DIR/postinst.out")"
[ "$(starts)" = 1 ] || fail "a postinst re-run started a Prokop that was stopped"
[ ! -e "$WORK_DIR/runtime.up" ] || fail "a postinst re-run brought a stopped Prokop up"
reset_case
start_succeeds
printf '1\n' >"$WORK_DIR/was-running"
postinst || fail "postinst failed for a start that succeeded: $(cat "$WORK_DIR/postinst.out")"
[ ! -e "$WORK_DIR/was-running" ] || fail "postinst kept the upgrade hand-off after a successful start"
[ -e "$WORK_DIR/runtime.up" ] || fail "postinst did not start Prokop"
# A slow cold start runs inside the package manager's transaction (it holds
# its lock): the postinst waits for it only for its own, shorter bound, then
# says that the start carries on instead of reporting a failure.
reset_case
rm -f "$WORK_DIR/starts"
start_succeeds
: >"$WORK_DIR/start.slow"
printf '1\n' >"$WORK_DIR/was-running"
began="$(date +%s)"
POSTINST_WAIT=2 postinst || fail "postinst failed for a slow start: $(cat "$WORK_DIR/postinst.out")"
[ "$(($(date +%s) - began))" -lt 10 ] || fail "postinst waited for a slow start beyond its own bound"
grep -q 'still starting after the package upgrade' "$WORK_DIR/postinst.out" ||
  fail "postinst did not say that the slow start carries on: $(cat "$WORK_DIR/postinst.out")"
if grep -q 'did not start after the package upgrade' "$WORK_DIR/postinst.out"; then
  fail "postinst reported a slow start as failed"
fi
[ ! -e "$WORK_DIR/was-running" ] || fail "postinst kept the upgrade hand-off of a slow start"
rm -f "$WORK_DIR/start.slow"
wait_until 20 test -e "$WORK_DIR/runtime.up" || fail "the slow start did not finish after the postinst"

printf 'start result wait checks passed\n'
