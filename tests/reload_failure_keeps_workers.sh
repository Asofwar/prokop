#!/usr/bin/env bash
set -euo pipefail

# A reload that fails before it replaces the live sing-box config leaves the
# old sing-box running, and must leave the Priority and DNS failover workers
# running with it (LC-2). The reload stopped both workers before preparing
# the new config; every early failure (configure-service, the staged config,
# the nft candidate) returned without starting them again, so proxy and DNS
# failover stayed off until the next successful reload.
#
# The reload is the real service/lifecycle under reload.lock (harness of
# tests/reload_overtaken_by_stop.sh); the failing step is chosen by FAIL_AT.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REAL_LIB="$ROOT_DIR/rust/src/router"
REAL_INITD="$ROOT_DIR/prokop/files/etc/init.d/prokop"
WORK_DIR="$(mktemp -d)"
# shellcheck source=tests/helpers/wait.sh
. "$ROOT_DIR/tests/helpers/wait.sh"
# shellcheck source=tests/helpers/owned_processes.sh
. "$ROOT_DIR/tests/helpers/owned_processes.sh"

actors=()
cleanup() {
  owned_kill KILL "${actors[@]}" || true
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

export PROKOP_PEER="$ROOT_DIR/tests/helpers/reload_peer.sh"
mkdir -p "$WORK_DIR/bin" "$WORK_DIR/run/prokop" "$WORK_DIR/tmp" "$WORK_DIR/singbox-tmp/rulesets"
cat >"$WORK_DIR/uci.state" <<'EOF'
prokop.settings=settings
prokop.settings.yacd_secret_key=0123456789abcdef
prokop.settings.dont_touch_dhcp=0
EOF
: >"$WORK_DIR/prokop.config"
printf 'config dnsmasq\n' >"$WORK_DIR/dhcp"

export TMPDIR="$WORK_DIR/tmp"
export PATH="$WORK_DIR/bin:$PATH"
export EVENTS REAL_LIB REAL_INITD
export RELOAD_LOCK="$WORK_DIR/run/prokop.reload.lock"
export SING_BOX_STATE="$WORK_DIR/singbox.state"
export NFT_TABLE_FILE="$WORK_DIR/nft.table"
export STOP_MARKER="$WORK_DIR/run/prokop/stop.requested"
export GATE="$WORK_DIR/gate"
export PROKOP_RELOAD_LOCK_DIR="$RELOAD_LOCK"
export PROKOP_SUBSCRIPTION_UPDATE_LOCK_DIR="$WORK_DIR/run/prokop/subscription-update.lock"
export PROKOP_RUNTIME_STATE_DIR="$WORK_DIR/run/prokop"
export PROKOP_PENDING_RELOAD_FILE="$WORK_DIR/run/prokop/reload.pending"
export PROKOP_SERVICE_INIT="$WORK_DIR/bin/no-init"
export PROKOP_UCI_STATE_FILE="$WORK_DIR/uci.state"
export PROKOP_CONFIG_FILE="$WORK_DIR/prokop.config"
export PROKOP_DNSMASQ_CONFIG_FILE="$WORK_DIR/dhcp"
export DNSMASQ_INIT="$WORK_DIR/bin/no-init"
export PROKOP_INTERNAL_CONFIG_TRIGGER_GUARD="$WORK_DIR/run/internal-config-change"
export PROKOP_MANAGED_UPGRADE_SING_BOX_MARKER="$WORK_DIR/run/managed-upgrade-sing-box"
export PROKOP_UI_ACTION_TRACKED=1
export TMP_SING_BOX_FOLDER="$WORK_DIR/singbox-tmp"
export TMP_RULESET_FOLDER="$WORK_DIR/singbox-tmp/rulesets"
export PROKOP_SING_BOX_RELOAD_PID_TIMEOUT=2

# Nothing here may reach the host's syslog, firewall or init scripts.
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >>"%s"\n' "$WORK_DIR/syslog" >"$WORK_DIR/bin/logger"
printf '#!/bin/sh\nexit 0\n' >"$WORK_DIR/bin/no-init"
printf '#!/bin/sh\nexit 0\n' >"$WORK_DIR/bin/ip"
cat >"$WORK_DIR/bin/nft" <<'SH'
#!/bin/sh
[ "$1" != -t ] || shift
# Only the production table is modelled: no DPI guard of a failed transition
# or of a restore (ProkopTableDpiGuard, ProkopConfigRestoreDpiGuard).
if [ "$1 $2 $3" = "list table inet" ] && [ "$4" != ProkopTable ]; then
  exit 1
fi
if [ "$1 $2 $3" = "list table inet" ]; then
  [ -e "$NFT_TABLE_FILE" ]
  exit $?
fi
if [ "$1 $2 $3" = "delete table inet" ]; then
  rm -f "$NFT_TABLE_FILE"
fi
[ "$1 $2" != "list chain" ]
SH

# `prokop stop` behind initd: tears the modelled runtime down.
cat >"$WORK_DIR/bin/prokop" <<'SH'
#!/bin/sh
case "$1" in
  stop)
    printf 'stopped\n' >"$SING_BOX_STATE"
    rm -f "$NFT_TABLE_FILE"
    printf 'stop end\n' >>"$EVENTS"
    ;;
  get_status) printf '{"running":false}\n' ;;
esac
exit 0
SH

# rc.common stand-in: sources the real init script and runs its handler.
cat >"$WORK_DIR/rc" <<'SH'
#!/bin/sh
action="$1"
shift
initscript="$REAL_INITD"
# shellcheck disable=SC1090
. "$REAL_INITD"
PROKOP_CORE="$PROKOP_RUST_CORE"
case "$action" in
  stop) stop_service "$@" ;;
  *) exit 64 ;;
esac
SH

# init.d holds reload.lock around `prokop reload`; what init.d then finds
# (service/initd reload_service) is recorded before the lock is released.
cat >"$WORK_DIR/reload" <<'SH'
#!/bin/sh
state() { "$PROKOP_RUST_CORE" router-v1 service/state "$REAL_LIB" "$@"; }
state acquire-runtime-dir-lock "$PROKOP_RELOAD_LOCK_DIR" "$$" || exit 99
env PROKOP_TEST_DRIVER="$PROKOP_PEER" "$PROKOP_RUST_CORE" router-v1 service/lifecycle "$REAL_LIB" reload "$1"
status=$?
printf 'reload returned, sing-box %s\n' "$(cat "$SING_BOX_STATE")" >>"$EVENTS"
state release-runtime-dir-lock "$PROKOP_RELOAD_LOCK_DIR" "$$"
exit "$status"
SH

chmod +x "$WORK_DIR/bin/"* "$WORK_DIR/rc" "$WORK_DIR/reload"

has_event() { grep -q "$1" "$EVENTS" 2>/dev/null; }

# Whether an event matching $1 follows the event $2.
event_after() {
  awk -v pattern="$1" -v anchor="$2" '
    $0 == anchor { seen = 1; next }
    seen && $0 ~ pattern { found = 1 }
    END { exit found ? 0 : 1 }
  ' "$EVENTS"
}

reset_case() {
  : >"$EVENTS"
  : >"$WORK_DIR/syslog"
  rm -f "$GATE" "$GATE.armed" "$STOP_MARKER" "$PROKOP_PENDING_RELOAD_FILE"
  [ ! -e "$RELOAD_LOCK" ] || fail "reload.lock leaked from the previous case"
  printf 'running\n' >"$SING_BOX_STATE"
  printf 'ProkopTable\n' >"$NFT_TABLE_FILE"
  : >"$GATE"
}

failed_reload() {
  local plan="$1" fail_at="$2" status=0
  env PLAN="$plan" FAIL_AT="$fail_at" "$WORK_DIR/reload" "" >"$WORK_DIR/reload.out" 2>&1 || status=$?
  [ "$status" != 0 ] || fail "a reload failing at $fail_at reported success"
  has_event "FAILED\$" || fail "the reload never reached $fail_at"
  has_event '^reload returned, sing-box running$' || fail "$fail_at: the old sing-box is not running after the failed reload"
}

workers_resumed() {
  local label="$1" anchor="$2"
  event_after '^priority start-runtime$' "$anchor" || fail "$label: Priority was left stopped after the failed reload"
  event_after '^dns_failover start-runtime$' "$anchor" || fail "$label: DNS failover was left stopped after the failed reload"
}

SINGBOX_PLAN="has_work=1 needs_sing_box_reload=1 changed_sing_box=1"
SINGBOX_NFT_PLAN="has_work=1 needs_sing_box_reload=1 changed_sing_box=1 needs_nft_rebuild=1"

# 1. The staged sing-box config cannot be built.
reset_case
failed_reload "$SINGBOX_PLAN" prepare-config-stage
has_event '^priority stop-runtime$' || fail "the reload did not stop Priority before the transition"
workers_resumed "staged config failure" "singbox prepare-config-stage FAILED"

# 2. configure-service fails right after the workers were stopped.
reset_case
failed_reload "$SINGBOX_PLAN" configure-service
workers_resumed "configure-service failure" "singbox configure-service FAILED"

# 3. The nft candidate fails after the sing-box config was staged.
reset_case
failed_reload "$SINGBOX_NFT_PLAN" nft-rebuild-runtime-from-uci
workers_resumed "nft candidate failure" "nft nft-rebuild-runtime-from-uci FAILED"
! has_event '^singbox commit-config-stage$' || fail "the live sing-box config was replaced after the nft failure"

# 4. The commit fails before it copied the live config: sing-box, already
#    stopped for the commit, comes back on its unchanged config behind the
#    guard, and the workers come back with it.
reset_case
failed_reload "$SINGBOX_PLAN" commit-config-stage
event_after '^start-managed$' "singbox commit-config-stage FAILED" ||
  fail "the previous sing-box was not started again after a failed commit"
event_after '^nft remove-transition-guard$' "start-managed" ||
  fail "the transition guard was lifted before the previous sing-box was back"
workers_resumed "commit failure before the backup" "singbox commit-config-stage FAILED"

# 5. Once the live config was being replaced, section-cache belongs to the
#    new generation: the old config is restored, but the workers are not
#    started against it, and the log says why.
reset_case
failed_reload "$SINGBOX_PLAN" commit-after-backup
! event_after '^priority start-runtime$' "singbox commit-config-stage FAILED" ||
  fail "Priority was started over a half-replaced sing-box config"
grep -q 'stay stopped: the failed reload had already replaced' "$WORK_DIR/syslog" ||
  fail "the log does not say why the workers stay stopped"

# 6. Control: a successful reload starts each worker once.
reset_case
env PLAN="$SINGBOX_PLAN" "$WORK_DIR/reload" "" >"$WORK_DIR/reload.out" 2>&1 || fail "the control reload failed: $(cat "$WORK_DIR/reload.out")"
[ "$(grep -c '^priority start-runtime$' "$EVENTS")" = 1 ] || fail "a successful reload did not start Priority exactly once"

printf 'reload failure keeps workers checks passed\n'
