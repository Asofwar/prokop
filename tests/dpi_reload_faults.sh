#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=tests/helpers/reload_fixture.sh
. "$(dirname "${BASH_SOURCE[0]}")/helpers/reload_fixture.sh"

export SNAPSHOT_PATH="$WORK_DIR/snapshot"
base="has_work=1 needs_zapret_restart=1 needs_zapret2_restart=1 needs_byedpi_restart=1"

count() {
  local actual
  actual="$(grep -c "$1" "$EVENTS" || true)"
  [ "$actual" = "$2" ] || fail "$fault: $1 expected $2 got $actual"
}

for fault in after-stop zapret zapret2 byedpi postcommit dns dns-rollback-fail rollback-preflight-fail rollback-stop-fail rollback-restore-fail; do
  reset_case
  : >"$SNAPSHOT_PATH"
  export PLAN="$base" FAIL_PROVIDER='' FAIL_COMMIT=0 DNS_FAULT=''
  restored=3
  owned=3
  case "$fault" in
    after-stop) FAIL_PROVIDER='zapret stop-runtime' ;;
    zapret|zapret2|byedpi) FAIL_PROVIDER="$fault start-runtime" ;;
    postcommit) PLAN+=" needs_nft_rebuild=1"; FAIL_COMMIT=1 ;;
    dns) PLAN+=" needs_dnsmasq_configure=1"; FAIL_COMMIT=1 ;;
    dns-rollback-fail) PLAN+=" needs_dnsmasq_configure=1"; DNS_FAULT=configure; restored=0; owned=0 ;;
    rollback-preflight-fail) FAIL_COMMIT=1; FAIL_PROVIDER='zapret preflight-runtime'; restored=0; owned=0 ;;
    rollback-stop-fail) FAIL_COMMIT=1; FAIL_PROVIDER='zapret stop-owned-runtime'; restored=0; owned=1 ;;
    rollback-restore-fail) FAIL_COMMIT=1; FAIL_PROVIDER='zapret2 restore-runtime'; restored=2; owned=4 ;;
  esac
  if "$WORK_DIR/reload" ""; then fail "$fault: reload succeeded"; fi
  count ' snapshot-runtime$' 3
  count ' stop-owned-runtime$' "$owned"
  count ' restore-runtime$' "$restored"
  case "$fault" in
    after-stop) count ' stop-runtime$' 1; count ' start-runtime$' 0 ;;
    zapret) count ' start-runtime$' 1 ;;
    zapret2) count ' start-runtime$' 2 ;;
    byedpi) count ' start-runtime$' 3 ;;
    postcommit) count '^rollback nft$' 1 ;;
    dns|dns-rollback-fail) count '^dns configure$' 2 ;;
  esac
  guard="$(grep 'dpi-transition-guard$' "$EVENTS" | tail -1)"
  if [ "$restored" = 3 ]; then
    [ "$guard" = 'nft remove-dpi-transition-guard' ] || fail "$fault: obsolete guard"
    [ ! -e "$(cat "$SNAPSHOT_PATH")" ] || fail "$fault: snapshot leak"
  else
    [ "$guard" = 'nft install-dpi-transition-guard' ] || fail "$fault: rollback lost guard"
    [ -e "$(cat "$SNAPSHOT_PATH")" ] || fail "$fault: lost recovery snapshot"
  fi
  has_event 'stop-managed' && fail "$fault: tore down the entire runtime"
done
printf 'dpi_reload_faults: PASS\n'
