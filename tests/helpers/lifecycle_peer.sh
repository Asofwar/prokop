#!/bin/sh
# Peer operations used by the native lifecycle transaction scenarios.
set -eu
module=$2
shift 3
mode=$1
real() { exec "$PROKOP_RUST_CORE" router-v1 "$module" "$TEST_LIB" "$@"; }

case "$module $mode" in
  'service/state '*runtime-dir-lock*) real "$@" ;;
  'service/state runtime-apply-allowed'|'service/state stop-requested')
    if [ -n "${RUNNING:-}" ]; then real "$@"; fi ;;
  'service/initd '*|'service/lifecycle start') real "$@" ;;
esac
if [ -n "${FAKE_GATE+x}" ]; then
  if [ "$module" = diagnostics/health ]; then mode=$*; fi
  printf '%s\n' "$module $mode" >>"$EVENTS"
  if [ "$FAKE_GATE" = "$module $mode" ]; then
    printf 'held %s\n' "$FAKE_GATE" >>"$EVENTS"
    n=0
    while [ ! -e "$TEST_WORK/fake.gate" ] && [ "$n" -lt 1200 ]; do
      n=$((n + 1))
      sleep 0.05
    done
  fi
  [ "${FAKE_FAIL:-}" != "$module $mode" ] || exit 1
else
  printf '%s\n' "$module $*" >>"$EVENTS"
fi
if [ "${EDIT_DURING:-}" = "$module $mode" ]; then
  printf "\toption dns_rewrite_ttl '30'\n" >>"$PROKOP_CONFIG_FILE"
fi
if [ "${REAL_RELOAD_STATE:-}" = 1 ]; then
  case "$module $mode" in
    'service/state capture-reload-state'|'service/state mark-reload-state-cron-unapplied') real "$@" ;;
    'service/state write-current-reload-state-clean') real write-current-reload-state "$2" "$3" ;;
    'service/state write-captured-reload-state') real "$mode" "$2" "$3" "$4" '' 0 "${7:-}" ;;
    'service/reload plan-state-files') if [ -z "${PLAN+x}" ]; then real "$@"; fi ;;
  esac
fi
case "$module $mode" in
  'service/state sing-box-process-conflict') [ "${FAKE_CONFLICT:-}" = 1 ] || exit 1 ;;
  'service/state has-list-update-sources') exit 1 ;;
  'service/state prokop-stably-running') [ "${RUNNING:-${FAKE_STABLE:-}}" = 1 ] || exit 1 ;;
  'service/state prokop-running') [ "${RUNNING:-${FAKE_RUNNING:-}}" = 1 ] || exit 1 ;;
  'service/state stop-managed-sing-box-runtime') [ "${FAKE_STOP_FAILS:-}" != 1 ] || exit 1 ;;
  'config/validator validate-runtime') [ "${FAKE_INVALID:-}" != 1 ] || exit 1 ;;
  'singbox/runtime prepare-config-stage') [ "${FAKE_STAGE_FAILS:-}" != 1 ] || exit 1 ;;
  'singbox/ruleset_cache refresh-if-due') [ -n "${RUNNING:-}${FAKE_GATE:-}" ] || exit 1 ;;
  'nft/apply remove-dpi-transition-guard')
    if [ -n "${TABLES:-}" ]; then rm -f "$TABLES/${2}DpiGuard"; fi ;;
  'nft/apply nft-rebuild-runtime-from-uci')
    if [ -n "${TABLES:-}" ]; then rm -f "$TABLES/ProkopTable" "$TABLES"/ProkopTable.*; fi ;;
esac
if [ -n "${RUNNING:-}" ]; then
  case "$module $mode" in
    'service/state has-nft-list-update-sources'|*' runtime-cache-needs-rebuild') exit 1 ;;
    'service/state sing-box-service-runtime-pid') echo 4242 ;;
    'service/reload plan-state-files') printf '%s\n' "${PLAN:-}" | tr ' =' '\n\t' | sed '/^$/d' ;;
    'components/updates refresh-cron-from-uci') exit "${CRON_FAILS:-0}" ;;
  esac
fi
exit 0
