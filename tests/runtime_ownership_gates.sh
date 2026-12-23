#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=tests/helpers/reload_fixture.sh
. "$(dirname "${BASH_SOURCE[0]}")/helpers/reload_fixture.sh"

export PLAN="has_work=1 needs_nft_rebuild=1 needs_dnsmasq_configure=1"
export PROKOP_TEST_DRIVER="$PROKOP_PEER" CONFLICT=1 TRACE_STATE=1 PROKOP_STOP_SOURCE=component
for mode in stop reload restart; do
  reset_case
  rc=0
  "$PROKOP_RUST_CORE" router-v1 service/lifecycle "$REAL_LIB" "$mode" || rc=$?
  [ "$rc" != 0 ] || fail "$mode took over an ambiguous runtime"
  [ "$mode" != stop ] || [ "$rc" = 2 ] || fail "refusal was reported as a normal stop failure"
  has_event 'state sing-box-process-conflict' || fail "$mode did not check ownership"
  if has_event '^dns \|^nft \|^stop-managed\|^start-managed\|^state capture-reload-state\|^singbox commit'; then
    fail "$mode changed the runtime before the ownership gate"
  fi
  [ -e "$NFT_TABLE_FILE" ] && [ "$(cat "$SING_BOX_STATE")" = running ] || fail "$mode disturbed the existing service"
done
echo "runtime ownership gates passed"
