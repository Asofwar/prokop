#!/usr/bin/env bash
set -euo pipefail

# Waiting for the deferred subscription bootstrap retry must not hold
# reload.lock (UC-057 class, found by the S3 regression).
#
# The retry (subscription/cache deferred-bootstrap-worker) is the only
# process that downloads under subscription-update.lock without reload.lock:
# it fetches the deferred rules through the sing-box service proxy under it,
# for as long as those requests take. Global lock order (service/state):
# reload.lock before subscription-update.lock. A forced subscription update
# that took reload.lock and then waited (up to 300 s) for the retry, or a
# start whose start_main waited for it inside the reload.lock of init.d, held
# reload.lock all that time: a DNS failover switch (it gives reload.lock 2 s)
# was refused, every reload only queued, a restore and an autotune apply were
# refused as busy.
#
# 1. The retry holds its lock when a forced update comes: the update
#    waits for it without reload.lock, a DNS failover switch applies
#    meanwhile, and the update then takes both locks in order and completes.
# 2. A start supersedes the retry (it prepares the caches and retries the
#    deferred rules itself): it stops the retry by its identity instead of
#    waiting for its download.
# 3. All three at once: the retry downloads, a forced update waits for it and
#    a start comes through init.d. Nobody deadlocks, and the update never
#    waits for one lock while it holds the other.
# 4. The retry lets go of its lock only as the update's wait for it runs out:
#    the update still tries the free reload.lock once and completes instead of
#    giving up as if a reload held it.
#
# The update is the real components/updates, the switch the real
# service/lifecycle dns-failover-apply, the start the real init.d
# start_service, service/initd and service/lifecycle start. The
# modules they call are doubles, but every lock goes to the real
# service/state (core/runtime_lock), and the retry is stopped by the
# real subscription/cache (core/process_identity). The retry itself is a
# double that runs under the retry's production command line.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REAL_LIB="$ROOT_DIR/rust/src/router"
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
  exit 1
}

FAKE_LIB="$WORK_DIR/fake-lib"
mkdir -p "$WORK_DIR/bin" "$WORK_DIR/run/prokop" "$WORK_DIR/tmp" "$FAKE_LIB"
cat >"$WORK_DIR/uci.state" <<'EOF'
prokop.settings=settings
prokop.settings.yacd_secret_key=0123456789abcdef
prokop.settings.dont_touch_dhcp=1
EOF

export TMPDIR="$WORK_DIR/tmp"
export PATH="$WORK_DIR/bin:$PATH"
export TEST_WORK="$WORK_DIR" EVENTS REAL_LIB REAL_INITD FAKE_LIB
export RELOAD_LOCK="$WORK_DIR/run/prokop.reload.lock"
export SUB_LOCK="$WORK_DIR/run/prokop/subscription-update.lock"
export WORKER_PID_FILE="$WORK_DIR/run/prokop/subscription-bootstrap-retry.pid"
export PROKOP_LIB="$FAKE_LIB"
export PROKOP_TEST_DRIVER="$ROOT_DIR/tests/helpers/subscription_lock_peer.sh"
export PROKOP_RELOAD_LOCK_DIR="$RELOAD_LOCK"
export PROKOP_SUBSCRIPTION_UPDATE_LOCK_DIR="$SUB_LOCK"
export PROKOP_SUBSCRIPTION_BOOTSTRAP_RETRY_PID_FILE="$WORKER_PID_FILE"
export PROKOP_RUNTIME_STATE_DIR="$WORK_DIR/run/prokop"
export PROKOP_PENDING_RELOAD_FILE="$WORK_DIR/run/prokop/reload.pending"
export PROKOP_SERVICE_INIT="$WORK_DIR/bin/no-init"
export PROKOP_UCI_STATE_FILE="$WORK_DIR/uci.state"
export PROKOP_SING_BOX_RELOAD_PID_TIMEOUT=2
export PROKOP_UI_ACTION_TRACKED=1

# Nothing here may reach the host's syslog, firewall or init scripts.
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >>"$TEST_WORK/syslog"\n' >"$WORK_DIR/bin/logger"
printf '#!/bin/sh\nexit 0\n' >"$WORK_DIR/bin/no-init"
printf '#!/bin/sh\nexit 1\n' >"$WORK_DIR/bin/nft"
printf '#!/bin/sh\nexit 0\n' >"$WORK_DIR/bin/ip"

# `prokop start` behind initd, which holds reload.lock around it: the real
# lifecycle start on the doubles.
cat >"$WORK_DIR/bin/prokop" <<'SH'
#!/bin/sh
ev() { printf '%s\n' "$1" >>"$EVENTS"; }
case "$1" in
  start)
    ev "S start begin"
    status=0
    PROKOP_LIB="$FAKE_LIB" ACTOR=S "$PROKOP_RUST_CORE" router-v1 service/lifecycle "$REAL_LIB" start >"$TEST_WORK/lifecycle.out" 2>&1 || status=$?
    ev "S start end $status"
    exit "$status"
    ;;
  get_status) printf '{"running":false}\n' ;;
esac
exit 0
SH

# rc.common stand-in: sources the real init script and runs its handler (no
# procd lock on fd 1000: the start runs in this shell).
cat >"$WORK_DIR/rc" <<'SH'
#!/bin/sh
action="$1"
shift
initscript="$REAL_INITD"
# shellcheck disable=SC1090
. "$REAL_INITD"
PROKOP_CORE="$PROKOP_RUST_CORE"
PROKOP_LIB="$REAL_LIB"
case "$action" in
  start) start_service "$@" ;;
  *) exit 64 ;;
esac
SH
chmod +x "$WORK_DIR/bin/"* "$WORK_DIR/rc"

# The waiting peer's parent is the native cache worker. Cancellation must
# identify that exact worker using its PID, ticks, executable and arguments.
mkdir -p "$FAKE_LIB/subscription"
cat >"$FAKE_LIB/subscription/cache" <<'SH'
#!/bin/sh
set -eu
[ "$1" = deferred-bootstrap-worker ] || exit 64
parent=$PPID
state() { "$PROKOP_RUST_CORE" router-v1 service/state "$REAL_LIB" "$@"; }
"$PROKOP_RUST_CORE" router-v1 core/pidfile_cli "$REAL_LIB" record "$parent" "$WORKER_PID_FILE"
state acquire-runtime-dir-lock "$SUB_LOCK" "$parent"
echo 'W sub acquired' >>"$EVENTS"
end=$(($(date +%s)+HOLD_SECONDS))
n=0
while [ "$n" -lt 2400 ]; do
  [ -e "/proc/$parent/exe" ] || exit 0
  if [ -e "$TEST_WORK/worker.gate" ] && [ "$(date +%s)" -ge "$end" ]; then break; fi
  n=$((n+1))
  sleep 0.05
done
echo 'W sub released' >>"$EVENTS"
state release-runtime-dir-lock "$SUB_LOCK" "$parent"
SH
chmod +x "$FAKE_LIB/subscription/cache"

has_event() { grep -q "$1" "$EVENTS" 2>/dev/null; }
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
  setsid timeout -s KILL 120 "$@" &
  LAST_ACTOR=$!
  actors+=("$LAST_ACTOR")
}

finish() {
  local label="$1" pid="$2" out="$3" status=0
  wait_until 60 process_gone "$pid" || fail "$label did not finish (deadlock on reload.lock/subscription-update.lock)"
  wait "$pid" || status=$?
  [ "$status" = 0 ] || fail "$label failed with status $status: $(cat "$out")"
}

reset_case() {
  : >"$EVENTS"
  rm -f "$WORK_DIR/worker.gate" "$WORKER_PID_FILE" "$PROKOP_PENDING_RELOAD_FILE"
  [ ! -e "$RELOAD_LOCK" ] || fail "reload.lock leaked from the previous case"
  [ ! -e "$SUB_LOCK" ] || fail "subscription-update.lock leaked from the previous case"
}

# The retry, under the command line start_deferred_subscription_bootstrap_retry_worker
# gives it, downloading under subscription-update.lock.
launch_worker() {
  start_actor env PROKOP_TEST_DRIVER= PROKOP_TEST_MODULES="$FAKE_LIB" ACTOR=W HOLD_SECONDS="$1" "$PROKOP_RUST_CORE" router-v1 subscription/cache "$FAKE_LIB" deferred-bootstrap-worker alpha
  wait_until 10 has_event '^W sub acquired$' || fail "the retry double did not take subscription-update.lock"
  wait_until 10 file_nonempty "$WORKER_PID_FILE" || fail "the retry double did not record itself"
  WORKER="$(head -n 1 "$WORKER_PID_FILE")"
}

# Arguments: extra environment assignments for the update.
launch_update() {
  start_actor env ACTOR=B "$@" "$PROKOP_RUST_CORE" router-v1 components/updates "$REAL_LIB" subscription-update >"$WORK_DIR/update.out" 2>&1
  UPDATE_PID="$LAST_ACTOR"
  wait_until 20 has_event '^B call acquire-runtime-dir-lock-wait sub$' ||
    fail "the forced update did not start waiting for subscription-update.lock: $(cat "$WORK_DIR/update.out")"
}

locks_released() {
  local label="$1"
  [ ! -e "$RELOAD_LOCK" ] || fail "$label: reload.lock was left behind"
  [ ! -e "$SUB_LOCK" ] || fail "$label: subscription-update.lock was left behind"
}

# The update waits for neither lock while it holds the other, and updates the
# cache only with both.
update_lock_order() {
  awk -v label="$1" '
    /^B acquire-runtime-dir-lock(-wait)? reload rc=0$/ { reload = 1 }
    /^B call release-runtime-dir-lock reload$/ { reload = 0 }
    /^B acquire-runtime-dir-lock(-wait)? sub rc=0$/ { held = 1 }
    /^B call release-runtime-dir-lock sub$/ { held = 0 }
    /^B call acquire-runtime-dir-lock-wait sub$/ {
      if (reload) bad = "the update waited for subscription-update.lock while it held reload.lock"
    }
    /^B call acquire-runtime-dir-lock(-wait)? reload$/ {
      if (held) bad = "the update waited for reload.lock while it held subscription-update.lock"
    }
    /^B subscription\/cache update-request$/ {
      if (!reload || !held) bad = "the update changed the subscription cache without both locks"
    }
    END { if (bad != "") { print label ": " bad; exit 1 } }
  ' "$EVENTS" >"$WORK_DIR/order.out" || fail "$(cat "$WORK_DIR/order.out")"
}

# Nobody takes a lock that another one holds. The start holds reload.lock
# around its backend (init.d); the retry holds subscription-update.lock until
# it releases it or the start stops it.
exclusive() {
  awk -v label="$1" '
    function take(lock, who) {
      if (holder[lock] != "" && holder[lock] != who) bad = who " took " lock ".lock from " holder[lock]
      holder[lock] = who
    }
    function drop(lock, who) { if (holder[lock] == who) holder[lock] = "" }
    /^S start begin$/ { take("reload", "S") }
    /^S start end/ { drop("reload", "S") }
    /^[BFS] acquire-runtime-dir-lock(-wait)? (reload|sub) rc=0$/ { take($3, $1) }
    /^[BFS] call release-runtime-dir-lock (reload|sub)$/ { drop($4, $1) }
    /^W sub acquired$/ { take("sub", "W") }
    /^W sub released$/ { drop("sub", "W") }
    /^S subscription\/cache stop-deferred-bootstrap-worker$/ { drop("sub", "W") }
    END { if (bad != "") { print label ": " bad; exit 1 } }
  ' "$EVENTS" >"$WORK_DIR/exclusive.out" || fail "$(cat "$WORK_DIR/exclusive.out")"
}

# 1. The retry downloads under subscription-update.lock when a forced update
#    comes. The update waits for it without reload.lock: a DNS failover
#    switch applies meanwhile. Once the retry is done, the update takes
#    reload.lock and then subscription-update.lock and completes. The retry
#    holds its lock until worker.gate opens after these checks; the update
#    waits for it in a single call, so a longer download would add nothing
#    but time.
reset_case
launch_worker 0
launch_update
printf '{}\n' >"$WORK_DIR/candidate.json"
status=0
env ACTOR=F timeout -s KILL 60 "$PROKOP_RUST_CORE" router-v1 service/lifecycle "$REAL_LIB" dns-failover-apply \
  "$WORK_DIR/candidate.json" >"$WORK_DIR/failover.out" 2>&1 || status=$?
[ "$status" = 0 ] ||
  fail "a DNS failover switch was refused (status $status) while a forced update waited for the retry's subscription-update.lock"
has_event '^F singbox/dns_failover commit-state$' || fail "the DNS failover switch was not committed"
no_event '^W sub released$' || fail "the retry released its lock before the DNS failover check"
process_running "$UPDATE_PID" || fail "the forced update gave up waiting for the retry: $(cat "$WORK_DIR/update.out")"
no_event '^B subscription/cache update-request$' || fail "the forced update ran next to the retry's download"
: >"$WORK_DIR/worker.gate"
finish "forced update after the retry" "$UPDATE_PID" "$WORK_DIR/update.out"
has_event '^B subscription/cache update-request$' || fail "the forced update did not update the subscription cache"
before "W sub released" "B subscription/cache update-request" || fail "the forced update ran before the retry released its lock"
no_event '^B service/state mark-pending-reload$' || fail "the forced update gave up and queued a reload"
update_lock_order "forced update behind the retry"
exclusive "forced update behind the retry"
locks_released "forced update behind the retry"

# 2. A start while the retry downloads: the start prepares the subscription
#    caches and retries the deferred rules itself, so it stops the retry by
#    its identity rather than wait for its download inside reload.lock.
reset_case
launch_worker 0
start_actor env ACTOR=S "$PROKOP_RUST_CORE" router-v1 service/lifecycle "$REAL_LIB" start >"$WORK_DIR/lifecycle.out" 2>&1
START_PID="$LAST_ACTOR"
wait_until 20 has_event '^S subscription/cache prepare-caches$' ||
  fail "the start waited for the retry's download instead of stopping the retry"
wait_until 10 process_gone "$WORKER" || fail "the start did not stop the retry"
no_event '^W sub released$' || fail "the retry finished its download before the start went on"
before "S subscription/cache stop-deferred-bootstrap-worker" "S acquire-runtime-dir-lock-wait sub rc=0" ||
  fail "the start took subscription-update.lock without stopping the retry first"
finish "start during the retry" "$START_PID" "$WORK_DIR/lifecycle.out"
[ ! -e "$WORKER_PID_FILE" ] || fail "the stopped retry is still recorded"
exclusive "start during the retry"
locks_released "start during the retry"

# 3. The retry downloads, a forced update waits for it, and a start comes
#    through init.d. The start takes reload.lock, stops the retry and runs;
#    the update runs after it. Nobody waits on anybody for good.
reset_case
launch_worker 0
launch_update
start_actor env PROKOP_BIN="$WORK_DIR/bin/prokop" PROKOP_START_RUNTIME_LOCK_WAIT_SECONDS=20 \
  PROKOP_START_RETRY_DELAY_SECONDS=300 sh "$WORK_DIR/rc" start manual >"$WORK_DIR/start.out" 2>&1
START_PID="$LAST_ACTOR"
finish "start during the update's wait" "$START_PID" "$WORK_DIR/start.out"
has_event '^S start end 0$' || fail "the start did not run its backend: $(cat "$WORK_DIR/start.out") $(cat "$WORK_DIR/lifecycle.out")"
finish "forced update during the start" "$UPDATE_PID" "$WORK_DIR/update.out"
process_gone "$WORKER" || fail "the start did not stop the retry"
no_event '^W sub released$' || fail "the retry finished its download before the start went on"
before "S start end 0" "B subscription/cache update-request" || fail "the forced update did not run after the start"
no_event '^B service/state mark-pending-reload$' || fail "the forced update gave up and queued a reload"
update_lock_order "start and forced update behind the retry"
exclusive "start and forced update behind the retry"
locks_released "start and forced update behind the retry"

# 4. The retry holds its lock until the forced update's wait for it has run
#    out (a 3 s budget here) and only then lets go of it. The update got
#    subscription-update.lock within its wait and reload.lock is free: it
#    tries reload.lock once more and completes, rather than giving up as if a
#    reload held it and queueing a reload that brings no new subscription.
reset_case
launch_worker 0
launch_update SUB_FREED_AT_DEADLINE=1 PROKOP_SUBSCRIPTION_LOCK_WAIT_SECONDS=3
wait_until 60 process_gone "$UPDATE_PID" || fail "the forced update did not finish (deadlock on reload.lock/subscription-update.lock)"
status=0
wait "$UPDATE_PID" || status=$?
has_event '^W sub released$' || fail "the retry did not let go of its lock at the end of the update's wait"
no_event '^B service/state mark-pending-reload$' ||
  fail "the forced update gave up with reload.lock free and queued a reload after it got subscription-update.lock at the end of its wait"
[ "$status" = 0 ] || fail "the forced update failed with status $status: $(cat "$WORK_DIR/update.out")"
has_event '^B subscription/cache update-request$' || fail "the forced update did not update the subscription cache"
before "W sub released" "B subscription/cache update-request" || fail "the forced update ran before the retry released its lock"
update_lock_order "forced update freed at the end of its wait"
exclusive "forced update freed at the end of its wait"
locks_released "forced update freed at the end of its wait"

printf 'subscription bootstrap lock wait checks passed\n'
