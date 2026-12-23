#!/bin/sh
# service/state for automatic-latency workers. Record contention and PID drift.
set -eu
path=${2:-}
event() {
  if [ -n "${TEST_EVENTS:-}" ]; then printf '%s\n' "$*" >>"$TEST_EVENTS"; fi
}
case "$path" in
  "$PROKOP_AUTOMATIC_LATENCY_TEST_LOCK_DIR") name=latency ;;
  "${PROKOP_RELOAD_LOCK_DIR:-}") name=reload ;;
  *) name=$path ;;
esac
case "$1" in
  acquire-runtime-dir-lock|acquire-runtime-dir-lock-wait)
    if [ "$name" = reload ] && [ -e "${TEST_RELOAD_FAIL_FLAG:-}" ]; then
      count=$(cat "$TEST_RELOAD_COUNT_FILE" 2>/dev/null || echo 0)
      count=$((count + 1))
      echo "$count" >"$TEST_RELOAD_COUNT_FILE"
      [ "$count" -le 1 ] || exit 1
    fi
    if [ "$1" = acquire-runtime-dir-lock ]; then op=try; else op="wait"; fi
    if mkdir "$path" 2>/dev/null; then event "$op $name ok"; else event "$op $name busy"; exit 1; fi ;;
  release-runtime-dir-lock) rmdir "$path" 2>/dev/null || :; event "release $name" ;;
  single-ready-sing-box-runtime)
    if [ -e "${TEST_NOT_READY_FLAG:-}" ]; then event "ready no"; exit 1; fi
    event "ready yes" ;;
  run-pending-reload-if-requested)
    event handoff
    if [ -e "${TEST_KEEP_PENDING_FLAG:-}" ]; then echo 1 >"$PROKOP_PENDING_RELOAD_FILE"; fi ;;
  sing-box-service-runtime-pid)
    if [ -s "${TEST_PID_FILE:-}" ]; then cat "$TEST_PID_FILE"; else echo 123; fi ;;
esac
exit 0
