#!/usr/bin/env bash
# A service reload from the UI is reported as done only when it ran (UC-061).
#
# service/ui runs `init.d reload` for the job of a UI reload (the URLTest
# settings save on the dashboard asks for one) and for the reload that
# applies a queued request after a service action. While another operation
# holds reload.lock (a list or subscription update, a start, another reload)
# service/initd only queues the request and init.d exits 0: the job said
# "Service reload completed" for a reload that had not run, and, as a
# success, applied the queued request at once in a job of its own, which was
# queued again. After an explicit stop init.d skips the reload: the job said
# "completed" as well.
#
# init.d now tells the UI-tracked caller "queued" or "stopped", as it tells
# a snapshot restore: the job ends as queued (not a success; while the lock
# is still held it applies nothing on its behalf: the lock holder drains the
# request) or as skipped because Prokop is stopped. A reload that ran
# completes as before. A holder that released reload.lock before the queued
# job ended may have drained the queue while the job still ran (init.d then
# leaves the request queued for that job) or not at all: the job applies the
# request itself once the lock is free, or it would wait for an unrelated
# later reload.
#
# service/ui, service/initd, service/state and the init.d script
# are real; init.d runs behind an rc.common stand-in that holds fd 1000 like
# procd.sh, and `prokop reload` only records that it ran.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=tests/helpers/wait.sh
. "$ROOT_DIR/tests/helpers/wait.sh"
# shellcheck source=tests/helpers/owned_processes.sh
. "$ROOT_DIR/tests/helpers/owned_processes.sh"
LIB="$ROOT_DIR/rust/src/router"
REAL_INITD="$ROOT_DIR/prokop/files/etc/init.d/prokop"
WORK_DIR="$(mktemp -d)"

cleanup() {
  pkill -KILL -f "$WORK_DIR" 2>/dev/null || true
  chmod -R u+rwx "$WORK_DIR" 2>/dev/null || true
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
cat >"$WORK_DIR/uci.state" <<'EOF'
prokop.settings=settings
prokop.settings.yacd_secret_key=0123456789abcdef
prokop.settings.dont_touch_dhcp=1
EOF
: >"$WORK_DIR/prokop.config"

STATE_DIR="$WORK_DIR/run/prokop"
export TMPDIR="$WORK_DIR/tmp"
export PATH="$WORK_DIR/bin:$PATH"
export TEST_WORK="$WORK_DIR" EVENTS REAL_INITD
export TEST_LIB="$LIB"
export RC_PROCD_LOCK="$WORK_DIR/procd_prokop.lock"
export STOP_MARKER="$STATE_DIR/stop.requested"
export START_RECORD="$STATE_DIR/start.explicit"
export PROKOP_LIB="$LIB"
export PROKOP_BIN="$WORK_DIR/bin/prokop"
export PROKOP_SERVICE_INIT="$WORK_DIR/bin/init"
export PROKOP_SERVICE_NAME=prokop
export PROKOP_RELOAD_LOCK_DIR="$WORK_DIR/run/prokop.reload.lock"
export PROKOP_RUNTIME_STATE_DIR="$STATE_DIR"
export PROKOP_PENDING_RELOAD_FILE="$STATE_DIR/reload.pending"
export PROKOP_START_IN_PROGRESS_FILE="$STATE_DIR/start.in-progress"
export PROKOP_UCI_STATE_FILE="$WORK_DIR/uci.state"
export PROKOP_CONFIG_FILE="$WORK_DIR/prokop.config"
export PROKOP_INTERNAL_CONFIG_TRIGGER_GUARD="$WORK_DIR/run/internal-config-change"
export PROKOP_MANAGED_UPGRADE_SING_BOX_MARKER="$WORK_DIR/run/managed-upgrade-sing-box"
export PROKOP_HISTORY_FILE="$WORK_DIR/history.jsonl"
export PROKOP_SNAPSHOT_DIR="$WORK_DIR/snapshots"
export PROKOP_SNAPSHOT_HASH_DIR="$STATE_DIR/snapshot-hash"
export PROKOP_SNAPSHOT_LOCK_DIR="$STATE_DIR/config-snapshot.lock"
export PROKOP_OPKG_RECOVERY_DIR="$WORK_DIR/opkg-recovery"
export TMP_SING_BOX_FOLDER="$WORK_DIR/tmp/sing-box"
export PROKOP_UI_STATE_DIR="$WORK_DIR/ui-state"
export PROKOP_UI_SERVICE_ACTION_DIR="$PROKOP_UI_STATE_DIR/service-actions"
export PROKOP_UI_SERVICE_ACTION_LOCK_DIR="$PROKOP_UI_STATE_DIR/service-actions.lock"
export PROKOP_UI_LATENCY_ACTION_DIR="$PROKOP_UI_STATE_DIR/latency-actions"
export PROKOP_UI_COMPONENT_ACTION_DIR="$PROKOP_UI_STATE_DIR/component-actions"
export PROKOP_UI_SUBSCRIPTION_ACTION_DIR="$PROKOP_UI_STATE_DIR/subscription-actions"
export PROKOP_LATENCY_TEST_LOCK_DIR="$STATE_DIR/automatic-latency-test.lock"
export PROKOP_UI_SERVICE_ACTION_SETTLE_SECONDS=1
export PROKOP_UI_SERVICE_ACTION_TIMEOUT_SECONDS=5
unset PROKOP_UI_ACTION_TRACKED

# Nothing here may reach the host's syslog, nftables or routing.
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >>"$TEST_WORK/syslog"\n' >"$WORK_DIR/bin/logger"
printf '#!/bin/sh\nexit 1\n' >"$WORK_DIR/bin/nft"
printf '#!/bin/sh\nexit 0\n' >"$WORK_DIR/bin/ip"
printf '#!/bin/sh\nexit 1\n' >"$WORK_DIR/bin/ubus"

# `prokop`: a reload only records that it ran; get_status reports the
# runtime as running while runtime.up exists.
cat >"$WORK_DIR/bin/prokop" <<'SH'
#!/bin/sh
case "$1" in
  reload) printf 'reload ran %s\n' "${2:-}" >>"$EVENTS" ;;
  get_status)
    if [ -e "$TEST_WORK/runtime.up" ]; then printf '{"running":true}\n'; else printf '{"running":false}\n'; fi
    ;;
esac
exit 0
SH

# /etc/init.d/prokop as procd runs it: rc.common with fd 1000 open and
# flocked (procd.sh procd_lock); bash stands in for busybox ash. While
# init.hold exists, the next UI-tracked call is held after init.d returned
# (the procd lock is free again) and before its job records the outcome,
# until init.go appears.
cat >"$WORK_DIR/bin/init" <<'SH'
#!/bin/sh
status=0
bash "$TEST_WORK/rc" "$@" || status=$?
if [ "${PROKOP_UI_ACTION_TRACKED:-}" = 1 ] && rm "$TEST_WORK/init.hold" 2>/dev/null; then
  : >"$TEST_WORK/init.held"
  n=0
  while [ ! -e "$TEST_WORK/init.go" ] && [ "$n" -lt 1200 ]; do
    sleep 0.05
    n=$((n + 1))
  done
fi
exit "$status"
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
PROKOP_CORE="$PROKOP_RUST_CORE"
case "$action" in
  reload) reload_service "$@" ;;
  *) exit 64 ;;
esac
SH
chmod +x "$WORK_DIR/bin/"* "$WORK_DIR/rc"

ui() { "$PROKOP_RUST_CORE" router-v1 service/ui "$LIB" "$@"; }

# job_state JOB: "running=<bool> success=<bool> outcome=<token> message=<text>"
job_state() {
  node -e '
let s = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
process.stdout.write([require("node:util").format("running=%s success=%s outcome=%s message=%s\n", s.running, s.success, s.outcome ?? "", s.message)].join(""));
' -- \
    "$PROKOP_UI_SERVICE_ACTION_DIR/$1.json"
}

# A live lifecycle action owns reload.lock (the legacy pid record).
hold_lock() {
  mkdir "$PROKOP_RELOAD_LOCK_DIR"
  sleep 300 >/dev/null 2>&1 &
  printf '%s\n' "$!" >"$PROKOP_RELOAD_LOCK_DIR/pid"
  printf '%s\n' "$!" >"$WORK_DIR/holder"
}
release_lock() {
  owned_kill TERM "$(cat "$WORK_DIR/holder")" || true
  rm -f "$WORK_DIR/holder" "$PROKOP_RELOAD_LOCK_DIR/pid"
  rmdir "$PROKOP_RELOAD_LOCK_DIR"
}

# True once no job of a case still runs. A job that applies a queued request
# (case 5) runs on in the background after the case checked its effect; its
# init.d is not matched by the pkill in reset_case (only the worker's command
# line names the job directory). Left running, it took the init.hold of the
# next variant (it is UI-tracked as well) and wrote into the state directory
# reset_case or the cleanup was removing.
jobs_settled() {
  local f
  for f in "$PROKOP_UI_SERVICE_ACTION_DIR"/*.json; do
    [ -e "$f" ] || continue
    ! grep -q '"running": *true' "$f" || return 1
  done
  ! pgrep -f "$WORK_DIR/bin/init" >/dev/null 2>&1
}

reset_case() {
  wait_until 30 jobs_settled || fail "a job of the previous case did not end"
  pkill -KILL -f "$PROKOP_UI_SERVICE_ACTION_DIR/" 2>/dev/null || true
  [ ! -e "$WORK_DIR/holder" ] || release_lock
  rm -rf "$PROKOP_UI_STATE_DIR" "$STATE_DIR/health-events.json" "$PROKOP_PENDING_RELOAD_FILE" "$STOP_MARKER" \
    "$WORK_DIR/init.hold" "$WORK_DIR/init.held" "$WORK_DIR/init.go"
  : >"$START_RECORD"
  : >"$WORK_DIR/runtime.up"
  : >"$EVENTS"
  : >"$WORK_DIR/syslog"
}

# ui_reload REASON: runs the job of a UI reload to its end; prints the job id.
ui_reload() {
  local job
  job="$(ui service-action-begin-if-idle reload "${2:-ui}")" || fail "the reload job was not opened"
  timeout -s KILL 60 "$PROKOP_RUST_CORE" router-v1 service/ui "$LIB" service-action-worker \
    "$PROKOP_UI_SERVICE_ACTION_DIR/$job.json" reload "$job" "$1" >/dev/null 2>&1 ||
    fail "the reload job worker did not finish in time"
  printf '%s\n' "$job"
}
only_job() {
  local count
  count="$(find "$PROKOP_UI_SERVICE_ACTION_DIR" -name '*.json' | wc -l)"
  [ "$count" = 1 ] || fail "$1: $count service action jobs, expected only its own"
}

# 1. Control: with reload.lock free the reload runs and completes.
reset_case
job="$(ui_reload "")"
grep -q '^reload ran' "$EVENTS" || fail "control: the UI reload did not run"
state="$(job_state "$job")"
[ "$state" = "running=false success=true outcome= message=Service reload completed" ] ||
  fail "control: the UI reload that ran did not complete: $state"

# 2. A list update holds reload.lock: the UI reload is only queued. The job
#    says so and is no success; it does not apply the queued request itself
#    (the lock holder drains it), so no second job churns behind it.
reset_case
hold_lock
job="$(ui_reload "")"
! grep -q '^reload ran' "$EVENTS" || fail "queued: the reload ran although another operation held reload.lock"
state="$(job_state "$job")"
case "$state" in
  "running=false success=false outcome=queued message=Service reload queued"*) ;;
  *) fail "queued: the UI job did not report the queued reload: $state" ;;
esac
only_job "queued"
[ -e "$PROKOP_PENDING_RELOAD_FILE" ] || fail "queued: the queued request was consumed by the UI job"

# 3. The job that applies a queued request after a service action
#    ("pending") while the lock is still held: queued again, no churn.
job="$(ui_reload pending initd)"
state="$(job_state "$job")"
case "$state" in
  "running=false success=false outcome=queued message=Service reload queued"*) ;;
  *) fail "pending: the job of a queued request did not report it queued again: $state" ;;
esac
[ -e "$PROKOP_PENDING_RELOAD_FILE" ] || fail "pending: the queued request was lost"

# 4. After an explicit stop the reload is skipped: the job says so instead
#    of "completed"; skipping it is no failure.
reset_case
printf 'stop\n' >"$STOP_MARKER"
rm -f "$WORK_DIR/runtime.up"
job="$(ui_reload "")"
! grep -q '^reload ran' "$EVENTS" || fail "stopped: the reload ran after an explicit stop"
state="$(job_state "$job")"
case "$state" in
  "running=false success=true outcome=stopped message=Service reload skipped"*) ;;
  *) fail "stopped: the UI job did not report the skipped reload: $state" ;;
esac

# 5. The holder releases reload.lock after init.d queued the UI reload and
#    before its job ended: it drained the queue while the job still ran
#    ("drain": init.d leaves the request queued for the running job) or it
#    drains nothing on release ("release"). The job, queued, then applies the
#    request itself: nobody else is left to (UC-061).
reload_ran_pending() { grep -q '^reload ran pending$' "$EVENTS"; }
for variant in drain release; do
  reset_case
  hold_lock
  : >"$WORK_DIR/init.hold"
  job="$(ui service-action-begin-if-idle reload ui)" || fail "$variant: the reload job was not opened"
  timeout -s KILL 60 "$PROKOP_RUST_CORE" router-v1 service/ui "$LIB" service-action-worker \
    "$PROKOP_UI_SERVICE_ACTION_DIR/$job.json" reload "$job" "" >/dev/null 2>&1 &
  worker=$!
  wait_until 20 test -e "$WORK_DIR/init.held" || fail "$variant: init.d of the UI reload did not return"
  [ -e "$PROKOP_PENDING_RELOAD_FILE" ] || fail "$variant: init.d did not queue the UI reload"
  release_lock
  if [ "$variant" = drain ]; then
    "$PROKOP_RUST_CORE" router-v1 service/state "$LIB" run-pending-reload-if-requested \
      "$PROKOP_PENDING_RELOAD_FILE" "$PROKOP_SERVICE_INIT" || fail "drain: the holder's drain failed"
    [ -e "$PROKOP_PENDING_RELOAD_FILE" ] ||
      fail "drain: the holder's drain did not leave the request to the running UI job"
  fi
  : >"$WORK_DIR/init.go"
  wait "$worker" || fail "$variant: the reload job worker failed"
  state="$(job_state "$job")"
  case "$state" in
    "running=false success=false outcome=queued message=Service reload queued"*) ;;
    *) fail "$variant: the UI job did not report the queued reload: $state" ;;
  esac
  wait_until 20 reload_ran_pending || fail "$variant: the queued UI reload never ran"
  wait_until 20 test ! -e "$PROKOP_PENDING_RELOAD_FILE" || fail "$variant: the queued request was left behind"
done
wait_until 30 jobs_settled || fail "the job that applied the queued request did not end"

printf 'ui reload queued job checks passed\n'
