#!/bin/sh
# The update worker is real. Isolate its provider, service and cache calls.
set -eu
module=$2
shift 3
mode=$1
count() {
  calls=$(cat "$1" 2>/dev/null || echo 0)
  calls=$((calls + 1))
  echo "$calls" >"$1"
}
record() { printf '%s\n' "$*" >>"$FAKE_CALL_LOG"; }
if [ "$mode" = init-config ]; then
  record "$module:$mode:$2:$3:$4"
else
  record "$module:$mode"
fi
case "$module:$mode" in
  subscription/cache:ensure-runtime-dirs|config/validator:validate-runtime) ;;
  subscription/cache:update-request)
    if [ "${FAKE_CURL_RETRY:-}" = 1 ]; then echo 'curl: (7) Failed to connect on first attempt' >&2; fi
    echo "${FAKE_SUBSCRIPTION_UPDATE_SUMMARY:-1 0 0 0}" ;;
  service/state:start-managed-sing-box-runtime)
    if [ -n "${FAKE_START_COUNT_FILE:-}" ]; then
      count "$FAKE_START_COUNT_FILE"
      if [ "${FAKE_FAIL_FIRST_START:-}" = 1 ] && [ "$calls" = 1 ]; then exit 1; fi
    fi ;;
  service/state:wait-single-ready-sing-box-runtime)
    if [ -n "${FAKE_READY_COUNT_FILE:-}" ]; then
      record "service/state:wait-timeout:$2"
      count "$FAKE_READY_COUNT_FILE"
      if [ "${FAKE_FIRST_NOT_READY:-}" = 1 ] && [ "$calls" = 1 ]; then exit 1; fi
    fi ;;
  service/state:write-current-reload-state-clean)
    if [ -n "${FAKE_RELOAD_STATE:-}" ]; then echo current >"$FAKE_RELOAD_STATE"; fi ;;
  service/state:*runtime-dir-lock*|service/state:stop-managed-sing-box-runtime|\
  service/state:run-pending-reload-if-requested|service/state:runtime-apply-allowed) ;;
  singbox/runtime:commit-config-stage)
    if [ -n "${3:-}" ]; then echo backup >"$3"; fi
    if [ "${FAKE_QUEUE_DURING_UPDATE:-}" = 1 ]; then
      printf 'reason=on_config_change\nupdated_at=1\nrequest=2\n' >"$PROKOP_PENDING_RELOAD_FILE"
    fi ;;
  singbox/runtime:configure-service|singbox/runtime:*-config-stage) ;;
  singbox/priority:start-runtime|singbox/priority:stop-runtime|singbox/dns_failover:stop-runtime) ;;
  singbox/dns_failover:start-runtime)
    if [ "${FAKE_FAIL_AUXILIARY_START:-}" = 1 ]; then
      count "$FAKE_AUX_START_COUNT_FILE"
      if [ "$calls" = 1 ]; then exit 1; fi
    fi ;;
  singbox/providers:requested) [ "${FAKE_HOT_REQUESTED:-}" = 1 ] || exit 1 ;;
  singbox/providers:hot-apply) exit "${FAKE_HOT_STATUS:-3}" ;;
  *) exit 64 ;;
esac
exit 0
