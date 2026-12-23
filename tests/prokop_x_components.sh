#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
UPDATES_TS="$ROOT_DIR/fe-app-prokop/src/prokop/tabs/updates/initController.ts"
DIAGNOSTICS_TS="$ROOT_DIR/fe-app-prokop/src/prokop/tabs/diagnostic/initController.ts"

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

# shellcheck source=tests/helpers/source_checks.sh
source "$ROOT_DIR/tests/helpers/source_checks.sh"

LIB="$ROOT_DIR/rust/src/router"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
unset PROKOP_MIRROR_BASE_URL PROKOP_RELEASE_BASE_URL PROKOP_RELEASE_REPO PROKOP_UCI_STATE_FILE
export PROKOP_RUNTIME_STATE_DIR="$work" PROKOP_UCI_CONFIG_DIR="$work"
export PROKOP_SYSTEM_INFO_CACHE_FILE="$work/info" PROKOP_PACKET_STEERING_INIT="$work/restart"
export PROKOP_BIN="$work/missing" PROKOP_SERVICE_INIT="$work/missing" TMPDIR="$work"
export PROKOP_COMPONENT_ACTION_LOCK_DIR="$work/lock"
constant() { "$PROKOP_RUST_CORE" router-v1 core/constants "$LIB" get "$1"; }
[ "$(constant PROKOP_RELEASE_REPO)" = Asofwar/prokop ] || fail "wrong default release channel"
[ -z "$(constant PROKOP_RELEASE_BASE_URL)" ] || fail "a release mirror was forced"
[ -z "$(constant PROKOP_MIRROR_BASE_URL)" ] || fail "a dependency mirror was forced"
source_refute "runtime errors must send reports to the fork" -F 'github.com/slayer326/forkop' "$LIB"

printf "config settings 'settings'\n" >"$work/prokop"
cat >"$work/network" <<'EOF'
config globals 'first'
    option packet_steering '1'
config globals 'second'
    option packet_steering '9'
EOF
printf '#!/bin/sh\n[ "$1" = restart ] && [ ! -e "$TMPDIR/fail" ]\n' >"$PROKOP_PACKET_STEERING_INIT"
chmod +x "$PROKOP_PACKET_STEERING_INIT"
steer() {
  "$PROKOP_RUST_CORE" cli component_action packet_steering "$1" >"$work/out"
}
first() { uci -c "$work" get network.first.packet_steering; }
touch "$work/info"
steer enable || fail "enable failed: $(cat "$work/out")"
[ "$(first)" = 2 ] && [ ! -e "$work/info" ] || fail "enable did not invalidate the cache"
touch "$work/fail"
if steer restore; then fail "a failed restart reported success"; fi
[ "$(first)" = 2 ] || fail "failure did not leave the old settings in place"
rm "$work/fail"
steer restore || fail "restore failed: $(cat "$work/out")"
[ "$(first)" = 1 ] && [ "$(uci -c "$work" get network.second.packet_steering)" = 9 ] || fail "wrong globals section changed"
source_refute "LuCI must link to the fork, not upstream" \
  -F 'github.com/slayer326/forkop' "$ROOT_DIR/fe-app-prokop/src"

grep -Fq "text: _('Install Tiny build')" "$UPDATES_TS" || fail "Tiny switch is missing"
grep -Fq "text: _('Install Extended build')" "$UPDATES_TS" || fail "Extended switch is missing"
if grep -Fq "text: 'Stable'" "$UPDATES_TS"; then
  fail "Stable sing-box must not be offered in LuCI"
fi
if grep -Fq "text: 'Extended compressed'" "$UPDATES_TS"; then
  fail "Extended compressed must not be offered in LuCI"
fi

grep -Fq "title: 'Zapret-Manager-Stressozz'" "$UPDATES_TS" ||
  fail "Zapret-Manager-Stressozz branding is missing"
grep -Fq 'zapret_manager_installed' "$UPDATES_TS" ||
  fail "Zapret-Manager installed-state check is missing"
grep -Fq "key: 'zapretManagerRemove'" "$UPDATES_TS" ||
  fail "Zapret-Manager remove button is missing"
grep -Fq "component: 'packet_steering'" "$UPDATES_TS" ||
  fail "Packet Steering card is missing"
grep -Fq "key: 'packetSteeringEnable'" "$UPDATES_TS" ||
  fail "Packet Steering enable button is missing"
grep -Fq "key: 'packetSteeringRestore'" "$UPDATES_TS" ||
  fail "Packet Steering restore button is missing"
grep -Fq 'grid-template-columns: repeat(3, minmax(0, 1fr))' \
  "$ROOT_DIR/fe-app-prokop/src/prokop/tabs/updates/styles.ts" ||
  fail "component columns must have equal fixed widths"
grep -Fq "key: 'Prokop'" "$DIAGNOSTICS_TS" ||
  fail "Prokop diagnostics branding is missing"

printf 'Prokop component checks passed\n'
