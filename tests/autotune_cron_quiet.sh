#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=tests/helpers/reload_fixture.sh
. "$(dirname "${BASH_SOURCE[0]}")/helpers/reload_fixture.sh"

export PLAN='has_work=1 needs_cron_refresh=1' CRON_TEST=1
for mode in reload stop; do
  reset_case
  PROKOP_TEST_DRIVER="$PROKOP_PEER" "$PROKOP_RUST_CORE" router-v1 service/lifecycle "$REAL_LIB" "$mode" >"$WORK_DIR/output" ||
    fail "an optional cron error broke $mode"
  has_event '^autotune cron-' || fail "$mode did not call the scheduler"
  if grep -q 'cron-manager-reply' "$WORK_DIR/output"; then fail "$mode leaked cron output"; fi
done
echo 'quiet cron checks passed'
