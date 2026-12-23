#!/usr/bin/env bash
set -euo pipefail

# The scheduled start retry does not keep procd's service lock (R5).
#
# OpenWrt runs every init.d action with procd's lock on fd 1000. Every
# background process Prokop leaves behind closes it (the Priority and DNS
# failover workers, the start worker, the list worker); the start retry
# (service/initd schedule_start_retry) did not: a retry scheduled from a
# caller that holds the lock slept up to its delay with fd 1000 open, and
# every init.d call of Prokop waited for the timeout. Rust selects
# BusyBox ash on OpenWrt and bash on a Linux test host.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
# shellcheck source=tests/helpers/owned_processes.sh
. "$ROOT_DIR/tests/helpers/owned_processes.sh"
W="$(mktemp -d)"
cleanup() {
  local pid
  pid="$(head -n1 "$W/run/start-retry.pid" 2>/dev/null || true)"
  [ -z "$pid" ] || owned_kill_children KILL "$pid" || true
  [ -z "$pid" ] || owned_kill KILL "$pid" || true
  rm -rf "$W"
}
trap cleanup EXIT HUP INT TERM
fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }

mkdir -p "$W/run" "$W/bin"
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >>"%s/init.log"\n' "$W" >"$W/bin/init"
chmod +x "$W/bin/init"
export PROKOP_RUNTIME_STATE_DIR="$W/run" PROKOP_SERVICE_INIT="$W/bin/init"
initd() { "$PROKOP_RUST_CORE" router-v1 service/initd "$LIB" "$@"; }

# Under procd's lock (fd 1000 held, as rc.common holds it).
(
  exec 1000>"$W/procd.lock"
  flock 1000
  initd schedule-start-retry "$W/run/start-retry.pid" 300
) || fail "the start retry was not scheduled"
pid="$(head -n1 "$W/run/start-retry.pid")"
[ -n "$pid" ] && kill -0 "$pid" 2>/dev/null || fail "the scheduled start retry is not running"
[ ! -e "/proc/$pid/fd/1000" ] || fail "the scheduled start retry keeps procd's lock (fd 1000)"
flock -n "$W/procd.lock" true || fail "procd's lock is still held after the scheduling call returned"
initd cancel-scheduled-start-retry "$W/run/start-retry.pid"
for _ in $(seq 100); do kill -0 "$pid" 2>/dev/null || break; sleep 0.05; done
! kill -0 "$pid" 2>/dev/null || fail "the start retry was not cancelled"

# Without fd 1000 the retry is scheduled as before and still runs.
initd schedule-start-retry "$W/run/start-retry.pid" 1 || fail "the start retry was not scheduled without fd 1000"
for _ in $(seq 100); do [ -s "$W/init.log" ] && break; sleep 0.1; done
grep -Fxq retry_start_on_wan_up "$W/init.log" || fail "the start retry did not run: $(cat "$W/init.log" 2>/dev/null)"

printf 'start_retry_procd_lock: OK\n'
