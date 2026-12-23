#!/usr/bin/env bash
set -euo pipefail

# `prokop main` is a compatibility alias of the protected start (UC-015).
#
# The command once ran start_main() directly: it rebuilt the working nftables
# table, rewrote the sing-box configuration and cron, and started sing-box
# without the gates of start_inner() (managed-upgrade provenance, ambiguous
# sing-box ownership, the retained failed-transition guard), without cleanup
# on failure and without a health record. The command name and its arity stay,
# but it has to be the very same path as `prokop start`.
#
# The real /usr/bin/prokop and service/lifecycle run against a library
# where every module the start calls is a double that records its call.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
WORK_DIR="$(mktemp -d)"

cleanup() {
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

STATE_DIR="$WORK_DIR/run/prokop"
mkdir -p "$WORK_DIR/bin" "$STATE_DIR" "$WORK_DIR/tmp"
: >"$WORK_DIR/prokop.conf"

export TMPDIR="$WORK_DIR/tmp"
export PATH="$WORK_DIR/bin:$PATH"
export TEST_WORK="$WORK_DIR" TEST_LIB="$LIB" EVENTS
export PROKOP_TEST_DRIVER="$ROOT_DIR/tests/helpers/lifecycle_peer.sh" FAKE_GATE=""
export PROKOP_BIN="$WORK_DIR/bin/prokop"
export PROKOP_SERVICE_INIT="$WORK_DIR/bin/init"
export PROKOP_CONFIG_FILE="$WORK_DIR/prokop.conf"
export PROKOP_RUNTIME_STATE_DIR="$STATE_DIR"
export PROKOP_RELOAD_LOCK_DIR="$WORK_DIR/run/prokop.reload.lock"
export PROKOP_PENDING_RELOAD_FILE="$STATE_DIR/reload.pending"
export PROKOP_INTERNAL_CONFIG_TRIGGER_GUARD="$WORK_DIR/run/prokop.internal-config-change"
export PROKOP_MANAGED_UPGRADE_SING_BOX_MARKER="$WORK_DIR/run/managed-upgrade-sing-box"
export PROKOP_UCI_STATE_FILE="$WORK_DIR/uci.state"
export TMP_SING_BOX_FOLDER="$WORK_DIR/tmp/sing-box"

# Nothing here may reach the host's syslog, nftables or init scripts.
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >>"$TEST_WORK/syslog"\n' >"$WORK_DIR/bin/logger"
printf '#!/bin/sh\nprintf "%%s\\n" "nft $*" >>"$EVENTS"\nexit 1\n' >"$WORK_DIR/bin/nft"
printf '#!/bin/sh\nexit 0\n' >"$WORK_DIR/bin/ip"
printf '#!/bin/sh\nprintf "%%s\\n" "init $*" >>"$EVENTS"\nexit 0\n' >"$WORK_DIR/bin/init"
printf '#!/bin/sh\nprintf "%%s\\n" "prokop $*" >>"$EVENTS"\nexit 0\n' >"$WORK_DIR/bin/prokop"
chmod +x "$WORK_DIR/bin/"*

reset_case() {
  : >"$EVENTS"
  : >"$WORK_DIR/syslog"
  rm -rf "${STATE_DIR:?}"/* "$PROKOP_RELOAD_LOCK_DIR"
  printf 'prokop.settings=settings\nprokop.settings.yacd_secret_key=0123456789abcdef\nprokop.settings.dont_touch_dhcp=1\n' \
    >"$WORK_DIR/uci.state"
}

has_event() { grep -qx "$1" "$EVENTS" 2>/dev/null; }
no_event() { ! grep -q "$1" "$EVENTS" 2>/dev/null; }

# run_cli COMMAND [CONFLICT [STABLE]]: runs the real CLI with an ambiguous
# sing-box (CONFLICT=1) and/or a stably running runtime (STABLE=1); prints
# its exit status.
run_cli() {
  local status=0
  FAKE_CONFLICT="${2:-0}" FAKE_STABLE="${3:-0}" timeout -s KILL 60 "$PROKOP_RUST_CORE" cli "$1" >/dev/null 2>&1 ||
    status=$?
  printf '%s\n' "$status"
}

# 2a. An ambiguous sing-box: `prokop main` refuses like `prokop start`,
#     before any mutation, and records the failed start.
reset_case
status="$(run_cli main 1)"
[ "$status" != 0 ] || fail "prokop main succeeded while sing-box ownership is ambiguous"
has_event "service/state sing-box-process-conflict" || fail "prokop main skipped the sing-box ownership gate"
no_event '^nft/apply' || fail "prokop main touched the nftables policy while sing-box ownership is ambiguous"
no_event '^nft ' || fail "prokop main ran nft while sing-box ownership is ambiguous"
no_event '^singbox/runtime' || fail "prokop main rewrote the sing-box configuration while ownership is ambiguous"
no_event '^components/updates' || fail "prokop main refreshed cron while sing-box ownership is ambiguous"
no_event '^providers/byedpi/runtime' || fail "prokop main started ByeDPI while sing-box ownership is ambiguous"
no_event '^service/state start-managed-sing-box-runtime' || fail "prokop main started sing-box while ownership is ambiguous"
grep -q 'Refusing Prokop start: sing-box process ownership is ambiguous' "$WORK_DIR/syslog" ||
  fail "prokop main did not log the ownership refusal"
has_event "diagnostics/health record start failure" || fail "the refused prokop main was not recorded as a failed start"
[ ! -e "$STATE_DIR/start.in-progress" ] || fail "the refused prokop main left its start marker"
main_refused="$(cat "$EVENTS")"
reset_case
start_status="$(run_cli start 1)"
[ "$start_status" = "$status" ] || fail "prokop main exited $status where prokop start exited $start_status"
[ "$(cat "$EVENTS")" = "$main_refused" ] || fail "prokop main did not take the same path as prokop start"

# 2b. The failed-transition guard of a coordinated rollback is still in
#     place: a stably running runtime is not rebuilt under it.
reset_case
cat >"$WORK_DIR/bin/nft" <<'SH'
#!/bin/sh
printf '%s\n' "nft $*" >>"$EVENTS"
[ "$*" = "list chain inet ProkopTable prokop_transition_guard" ]
SH
status="$(run_cli main 0 1)"
[ "$status" != 0 ] || fail "prokop main succeeded under the failed-transition guard"
has_event "nft list chain inet ProkopTable prokop_transition_guard" || fail "prokop main did not look for the failed-transition guard"
no_event '^nft/apply' || fail "prokop main rebuilt the nftables policy under the failed-transition guard"
grep -q 'failed-transition guard is still active' "$WORK_DIR/syslog" ||
  fail "prokop main did not log the failed-transition guard refusal"
printf '#!/bin/sh\nprintf "%%s\\n" "nft $*" >>"$EVENTS"\nexit 1\n' >"$WORK_DIR/bin/nft"

# 2c. Control: a clean runtime starts through the full start, with its health
#     record and the working-config confirmation.
reset_case
status="$(run_cli main 0)"
[ "$status" = 0 ] || fail "prokop main failed on a clean runtime (status $status)"
has_event "service/state sing-box-process-conflict" || fail "prokop main did not check sing-box ownership"
has_event "nft/apply nft-rebuild-runtime-from-uci" || fail "prokop main did not build the nftables policy"
has_event "service/state start-managed-sing-box-runtime" || fail "prokop main did not start sing-box"
has_event "diagnostics/health record start success" || fail "prokop main was not recorded as a successful start"
has_event "config/snapshots confirm-working" || fail "prokop main did not confirm the working configuration"

printf 'prokop main alias checks passed\n'
