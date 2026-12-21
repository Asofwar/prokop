#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=tests/helpers/reload_fixture.sh
. "$(dirname "${BASH_SOURCE[0]}")/helpers/reload_fixture.sh"


ok() { printf 'OK: %s\n' "$1"; }
reset_case
mkdir -p "$WORK_DIR/etc"
export BEFORE_COMMIT="$WORK_DIR/foreign" DNS_REAL=1
export DNSMASQ_INIT="$WORK_DIR/bin/dnsmasq-init"
export KILLSWITCH_STATE_DIR="$WORK_DIR/killswitch"
export SB_DNS_INBOUND_ADDRESS=127.0.0.42
printf '#!/bin/sh\nprintf "dnsmasq %%s\\n" "$*" >>"%s"\n' "$EVENTS" >"$WORK_DIR/bin/dnsmasq-init"
chmod +x "$DNSMASQ_INIT"
PLAN_CONFIGURE="has_work=1 changed_dnsmasq=1 needs_dnsmasq_configure=1 needs_cron_refresh=1"
PLAN_RESTORE="has_work=1 changed_dnsmasq=1 needs_dnsmasq_restore=1 needs_cron_refresh=1"

# run_reload <plan>: STATUS is the exit status of the reload.
run_reload() {
  : >"$EVENTS"
  : >"$WORK_DIR/syslog"
  STATUS=0
  env PLAN="$1" "$WORK_DIR/reload" "" >"$WORK_DIR/reload.out" 2>&1 || STATUS=$?
  [ ! -e "$RELOAD_LOCK" ] || fail "reload.lock was left behind"
}
restarts() { grep -c '^dnsmasq restart$' "$EVENTS" || true; }

# ---- 1. the UCI fixture --------------------------------------------------------

STATE="$WORK_DIR/uci.state"
export PROKOP_UCI_STATE_FILE="$STATE"
export PROKOP_UCI_LOG_FILE="$WORK_DIR/uci.log"
# The file the reload copied aside before UC-071.
export PROKOP_DNSMASQ_CONFIG_FILE="$WORK_DIR/dhcp.fixture"
printf 'config dnsmasq\n' >"$PROKOP_DNSMASQ_CONFIG_FILE"

prokop_settings() {
  printf '%s\n' prokop.settings=settings prokop.settings.yacd_secret_key=test-only \
    "prokop.settings.dont_touch_dhcp=$1"
}
dhcp_lines() { grep '^dhcp\.' "$STATE" | sort; }
printf '%s\n' "printf '%s\\n' dhcp.lan.leasetime=1h >>'$STATE'" >"$WORK_DIR/foreign"

not_forwarding=(
  'dhcp.@dnsmasq[0].server=1.1.1.1 8.8.8.8'
  'dhcp.@dnsmasq[0].domain=lan'
  'dhcp.lan.interface=lan'
)
forwarding=(
  'dhcp.@dnsmasq[0].server=127.0.0.42'
  'dhcp.@dnsmasq[0].noresolv=1'
  'dhcp.@dnsmasq[0].cachesize=0'
  'dhcp.@dnsmasq[0].prokop_server=1.1.1.1 8.8.8.8'
  'dhcp.@dnsmasq[0].prokop_unset=noresolv cachesize'
  'dhcp.@dnsmasq[0].domain=lan'
  'dhcp.lan.interface=lan'
)

# a. Control: a reload that completes keeps its dnsmasq change.
{ prokop_settings 0; printf '%s\n' "${not_forwarding[@]}"; } >"$STATE"
FAIL_COMMIT=0 run_reload "$PLAN_CONFIGURE"
[ "$STATUS" = 0 ] || fail "a reload that configures dnsmasq failed"
grep -Fxq 'dhcp.@dnsmasq[0].server=127.0.0.42' "$STATE" || fail "the reload did not forward dnsmasq to sing-box"

# b. The reload forwarded dnsmasq to sing-box, someone added a dhcp option,
# recording the reload state failed: the forwarding is taken back, the option stays.
{ prokop_settings 0; printf '%s\n' "${not_forwarding[@]}"; } >"$STATE"
dhcp_lines >"$WORK_DIR/before"
FAIL_COMMIT=1 run_reload "$PLAN_CONFIGURE"
[ "$STATUS" != 0 ] || fail "a reload whose last step failed reported success"
has_event '^reload state failed$' || fail "the reload did not reach recording its state"
printf '%s\n' dhcp.lan.leasetime=1h >>"$WORK_DIR/before"
sort -o "$WORK_DIR/before" "$WORK_DIR/before"
dhcp_lines | cmp -s "$WORK_DIR/before" - ||
  fail "the failed reload did not take back exactly its dnsmasq change: $(dhcp_lines | diff "$WORK_DIR/before" - | tr '\n' ' ')"
[ "$(restarts)" -ge 2 ] || fail "dnsmasq was not restarted with the restored settings"
ok "a failed reload takes back the dnsmasq forwarding it set, and only that"

# c. The reload took the forwarding back (dont_touch_dhcp was set),
# recording the reload state failed: the forwarding is set again, as it was.
{ prokop_settings 1; printf '%s\n' "${forwarding[@]}"; } >"$STATE"
dhcp_lines >"$WORK_DIR/before"
FAIL_COMMIT=1 run_reload "$PLAN_RESTORE"
[ "$STATUS" != 0 ] || fail "a reload whose last step failed reported success"
has_event '^dns restore force$' || fail "the reload did not restore dnsmasq"
printf '%s\n' dhcp.lan.leasetime=1h >>"$WORK_DIR/before"
sort -o "$WORK_DIR/before" "$WORK_DIR/before"
dhcp_lines | cmp -s "$WORK_DIR/before" - ||
  fail "the failed reload did not put the dnsmasq forwarding back: $(dhcp_lines | diff "$WORK_DIR/before" - | tr '\n' ' ')"
ok "a failed reload sets the dnsmasq forwarding it took back again"

# d. A reload that configures a dnsmasq which already forwards to sing-box
# and fails keeps the forwarding.
{ prokop_settings 0; printf '%s\n' "${forwarding[@]}"; } >"$STATE"
dhcp_lines >"$WORK_DIR/before"
rm -f "$WORK_DIR/foreign"
FAIL_COMMIT=1 run_reload "$PLAN_CONFIGURE"
[ "$STATUS" != 0 ] || fail "a reload whose last step failed reported success"
dhcp_lines | cmp -s "$WORK_DIR/before" - ||
  fail "a failed reload changed a dnsmasq that already forwarded to sing-box: $(dhcp_lines | diff "$WORK_DIR/before" - | tr '\n' ' ')"
ok "a failed reload keeps a forwarding that was there before it"

unset PROKOP_UCI_LOG_FILE

# ---- 2. a dhcp file through the uci CLI ---------------------------------------

UCI_REAL="$(command -v uci 2>/dev/null || true)"
if [ -z "$UCI_REAL" ]; then
  printf 'NOTE: no OpenWrt uci CLI on PATH; the dhcp file checks are skipped\n'
  printf 'dnsmasq reload rollback checks passed\n'
  exit 0
fi

DHCP="$WORK_DIR/etc/dhcp"
export PROKOP_DNSMASQ_CONFIG_FILE="$DHCP"
export DNS_DIR="$WORK_DIR/etc"
options() { "$UCI_REAL" -q -c "$WORK_DIR/etc" show dhcp | sort; }
cat >"$DHCP" <<'EOF'
config dnsmasq
	option domain 'lan'
	list server '1.1.1.1'
	option cachesize '1000'

config dhcp 'lan'
	option interface 'lan'
	option leasetime '12h'
EOF
{ prokop_settings 0; } >"$STATE"
# LuCI (another uci CLI) adds a static lease while the reload runs.
mkdir -p "$WORK_DIR/foreign-uci"
cat >"$WORK_DIR/foreign" <<SH
"$UCI_REAL" -q -c "$WORK_DIR/etc" -t "$WORK_DIR/foreign-uci" set dhcp.printer=host &&
"$UCI_REAL" -q -c "$WORK_DIR/etc" -t "$WORK_DIR/foreign-uci" set dhcp.printer.mac=00:11:22:33:44:55 &&
"$UCI_REAL" -q -c "$WORK_DIR/etc" -t "$WORK_DIR/foreign-uci" commit dhcp
SH
options >"$WORK_DIR/options.before"
FAIL_COMMIT=1 run_reload "$PLAN_CONFIGURE"
[ "$STATUS" != 0 ] || fail "a reload whose last step failed reported success"
has_event '^dns configure force$' || fail "the reload did not configure dnsmasq"
[ "$("$UCI_REAL" -q -c "$WORK_DIR/etc" get dhcp.printer.mac || true)" = 00:11:22:33:44:55 ] ||
  fail "the failed reload lost the static lease committed during it: $(cat "$DHCP")"
options | grep -v '^dhcp\.printer' | cmp -s "$WORK_DIR/options.before" - ||
  fail "the failed reload did not put back the dnsmasq settings: $(options | diff "$WORK_DIR/options.before" - | tr '\n' ' ')"
for file in "$WORK_DIR"/etc/.dhcp.* "$WORK_DIR"/etc/dhcp.*; do
  [ ! -e "$file" ] || fail "temporary file $file left behind"
done
ok "a dhcp commit made during a failed reload survives its rollback"

printf 'dnsmasq reload rollback checks passed\n'
