#!/bin/sh
# Peers for lifecycle reload failure, lock and cancellation scenarios.
set -eu

module="$2"
shift 3
mode="$1"
ev() { printf '%s\n' "$*" >>"$EVENTS"; }
running() { [ "$(cat "$SING_BOX_STATE")" = running ] && [ -e "$NFT_TABLE_FILE" ]; }
hold() {
  [ "${HOLD_AT:-}" = "$1" ] && [ -e "$GATE.armed" ] || return 0
  rm -f "$GATE.armed"
  ev "held at $1"
  n=0
  while [ ! -e "$GATE" ] && [ "$n" -lt 1200 ]; do
    n=$((n + 1))
    sleep 0.05
  done
}

case "$module $mode" in
  'service/state write-captured-reload-state')
    if [ "${6:-}" = 1 ]; then
      if [ -n "${BEFORE_COMMIT:-}" ] && [ -f "$BEFORE_COMMIT" ]; then sh "$BEFORE_COMMIT"; fi
      if [ "${FAIL_COMMIT:-0}" = 1 ]; then ev 'reload state failed'; exit 1; fi
    fi ;;
esac
case "$module" in
  service/state)
    if [ "${TRACE_STATE:-0}" = 1 ]; then ev "state $mode"; fi
    case "$mode" in
      *runtime-dir-lock*|runtime-apply-allowed|stop-requested)
        exec "$PROKOP_RUST_CORE" router-v1 "$module" "$REAL_LIB" "$@" ;;
      prokop-running|prokop-stably-running) [ "${STARTING:-}" != 1 ] && running || exit 1 ;;
      sing-box-process-conflict) [ "${CONFLICT:-0}" = 1 ] || exit 1 ;;
      wait-managed-upgrade-sing-box-exit) [ "${UNRESOLVED:-0}" = 0 ] || exit 1 ;;
      has-nft-list-update-sources) exit 1 ;;
      has-list-update-sources) [ "${LISTS:-}" = 1 ] || exit 1 ;;
      stop-managed-sing-box-runtime) ev stop-managed; echo stopped >"$SING_BOX_STATE" ;;
      start-managed-sing-box-runtime) ev start-managed; echo running >"$SING_BOX_STATE" ;;
      wait-prokop-stable-start)
        hold wait-stable
        if running; then ev 'wait-stable ok'; else ev 'wait-stable failed'; exit 1; fi ;;
      sing-box-service-runtime-pid)
        if [ "$(cat "$SING_BOX_STATE")" = running ]; then echo 4242; fi ;;
      run-pending-reload-if-requested) ev 'pending reload drained' ;;
    esac ;;
  service/reload)
    if [ "$mode" = plan-state-files ]; then
      printf '%s\n' "${PLAN:-}" | tr ' =' '\n\t' | sed '/^$/d'
    fi ;;
  config/validator)
    if [ "$mode" = check-requirements ]; then ev "cold start"; exit "${VALIDATE:-0}"; fi ;;
  service/ui|config/snapshots) ;;
  diagnostics/health) ev "health $*" ;;
  subscription/cache) [ "$mode" != runtime-cache-needs-rebuild ] || exit 1 ;;
  singbox/runtime)
    if [ "${FAIL_AT:-}" = "$mode" ]; then ev "singbox $mode FAILED"; exit 1; fi
    if [ "$mode" = commit-config-stage ]; then
      hold commit-config-stage
      if [ -n "${3:-}" ]; then echo backup >"$3"; fi
      if [ "${FAIL_AT:-}" = commit-after-backup ]; then ev "singbox $mode FAILED"; exit 1; fi
    fi
    ev "singbox $mode" ;;
  nft/apply)
    case "$mode" in
      nft-rebuild-runtime-from-uci) hold nft-rebuild ;;
      remove-dpi-transition-guard) hold dpi-guard-removal ;;
    esac
    if [ "${FAIL_AT:-}" = "$mode" ]; then ev "nft $mode FAILED"; exit 1; fi
    case "$mode" in
      nft-apply-candidate-batch|nft-commit-candidate-batch) echo ProkopTable >"$NFT_TABLE_FILE" ;;
    esac
    ev "nft $mode" ;;
  dns/apply)
    if [ "${DNS_REAL:-0}" = 1 ]; then ev "dns $*"; else ev "dns $mode"; fi
    if [ "${DNS_FAULT:-}" = "$mode" ]; then exit 1; fi
    if [ "${DNS_REAL:-0}" = 1 ]; then
      if [ -n "${DNS_DIR:-}" ]; then
        unset PROKOP_UCI_STATE_FILE PROKOP_UCI_LOG_FILE
        export PROKOP_UCI_CONFIG_DIR="$DNS_DIR"
      fi
      exec "$PROKOP_RUST_CORE" router-v1 "$module" "$REAL_LIB" "$@"
    fi ;;
  killswitch/runtime)
    ev "killswitch $*"
    if [ "${KS_REAL:-}" = 1 ]; then exec "$PROKOP_RUST_CORE" router-v1 "$module" "$REAL_LIB" "$@"; fi ;;
  components/updates)
    ev "components/updates $mode"
    case "$mode" in
      runtime-list-cache-active|list-cache-valid) [ "${LIST_CACHE:-}" != missing ] || exit 1 ;;
    esac ;;
  diagnostics/runtime|singbox/ruleset_cache|core/packages) ev "$module $mode" ;;
  autotune/manager)
    if [ "${CRON_TEST:-0}" = 1 ]; then
      ev "autotune $mode"
      echo 'cron-manager-reply'
      exit 1
    fi ;;
  singbox/priority|singbox/dns_failover|providers/*/runtime)
    name="${module#*/}"
    name="${name%/runtime}"
    if [ "$mode" = snapshot-runtime ]; then hold "$name snapshot-runtime"; fi
    ev "$name $mode"
    if [ "${FAIL_PROVIDER:-}" = "$name $mode" ]; then exit 1; fi
    if [ -n "${SNAPSHOT_PATH:-}" ] && [ "$mode" = snapshot-runtime ]; then
      : >"$2"
      printf '%s\n' "$2" >"$SNAPSHOT_PATH"
    fi ;;
  *) exec "$PROKOP_RUST_CORE" router-v1 "$module" "$REAL_LIB" "$@" ;;
esac
exit 0
