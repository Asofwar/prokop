#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=tests/helpers/reload_fixture.sh
. "$(dirname "${BASH_SOURCE[0]}")/helpers/reload_fixture.sh"


reset_case
LISTS_PENDING="$PROKOP_RUNTIME_STATE_DIR/runtime-lists.pending"

reload_with() {
  local plan="$1" reason="$2"
  : >"$EVENTS"
  : >"$WORK_DIR/syslog"
  env PLAN="$plan" "$WORK_DIR/reload" "$reason" >"$WORK_DIR/reload.out" 2>&1 ||
    fail "the reload ($plan, '$reason') failed: $(cat "$WORK_DIR/reload.out")"
}

# 1. A changed list source: the table is not rebuilt now and the kill-switch
#    is not refreshed from it.
reload_with "has_work=1 needs_nft_rebuild=1 needs_sing_box_reload=1 needs_list_update=1 changed_list=1" ""
! has_event '^nft nft-rebuild-runtime-from-uci$' || fail "the control: a changed list source rebuilt the table now"
! has_event '^killswitch sync ' || fail "a reload that left the table to the list worker must not refresh the kill-switch"
[ -e "$LISTS_PENDING" ] || fail "the reload must record that the live table lacks the list generation"
grep -q 'Kill-switch refresh deferred' "$WORK_DIR/syslog" || fail "the deferred refresh must be logged"
printf 'ok - a reload with a changed list source does not refresh the kill-switch\n'

# The same without a sing-box change (the list worker's own final reload is
# not under test here).
rm -f "$LISTS_PENDING" "$PROKOP_RUNTIME_STATE_DIR/list-update.reload"
reload_with "has_work=1 needs_nft_rebuild=1 needs_list_update=1 changed_list=1" ""
! has_event '^killswitch sync ' || fail "a list source change without a sing-box change must not refresh the kill-switch either"
[ -e "$LISTS_PENDING" ] || fail "the list generation must be recorded as pending"

# 2. A reload that rebuilds nothing leaves the record; the kill-switch
#    itself keeps its protection while it is there.
reload_with "has_work=1 needs_dnsmasq_configure=1" ""
[ -e "$LISTS_PENDING" ] || fail "a reload that did not rebuild the table must keep the record"

# 3. The list-content reload rebuilds the table and refreshes the kill-switch.
reload_with "has_work=1 needs_list_update=1 changed_list=1" list-content
has_event '^nft nft-rebuild-runtime-from-uci$' || fail "the list-content reload must rebuild the table"
has_event '^killswitch sync reload list-content reload-lock-held$' || fail "the list-content reload must refresh the kill-switch"
[ ! -e "$LISTS_PENDING" ] || fail "the rebuilt table holds the list generation"
printf 'ok - the list-content reload refreshes the kill-switch\n'

# 4. An ordinary rebuild refreshes it as before.
printf 'reload\n' >"$LISTS_PENDING"
reload_with "has_work=1 needs_nft_rebuild=1" ""
has_event '^killswitch sync reload reload-lock-held$' || fail "a reload that rebuilt the table must refresh the kill-switch"
[ ! -e "$LISTS_PENDING" ] || fail "a table rebuilt from the active list generation is complete"
printf 'ok - a rebuilt table refreshes the kill-switch\n'

# Native forwarding owns a guard, a device default and a policy rule per
# family. Use the same iproute2 as TPROXY, including when removing them.
(
  bin="$WORK_DIR/native-bin"
  mkdir -p "$bin" "$WORK_DIR/ipv6"
  export PATH="$bin:$PATH" PROKOP_IP_FULL_PATH="$bin/ip-full" PROKOP_IPV6_SYSCTL_DIR="$WORK_DIR/ipv6"
  export PROKOP_UCI_STATE_FILE="$WORK_DIR/native.state"
  cp "$WORK_DIR/uci.state" "$PROKOP_UCI_STATE_FILE"
  cat >>"$PROKOP_UCI_STATE_FILE" <<'EOF'
prokop.ai=section
prokop.ai.action=connection
prokop.ai.dns_mode=native
prokop.ai.interface=wgtest
EOF
  cat >"$bin/busybox" <<'SH'
#!/bin/sh
echo "busybox $*" >>"$EVENTS"
echo 'BusyBox v1.37.0' >&2
exit 1
SH
  ln -s busybox "$bin/ip"
  cat >"$bin/ip-full" <<'SH'
#!/bin/sh
if [ "$1" = -V ]; then
  echo 'ip utility, iproute2-6.11.0'
else
  echo "ip-full $*" >>"$EVENTS"
fi
SH
  cat >"$bin/dnsmasq" <<'SH'
#!/bin/sh
echo 'options: no-ipset nftset dnssec'
SH
  cat >"$bin/ubus" <<'SH'
#!/bin/sh
if [ "$3" = list ]; then
  echo '{"prokop-native-dns":{"instances":{"dns_23112":{"running":true}}}}'
fi
SH
  chmod +x "$bin/"*
  manifest="$PROKOP_RUNTIME_STATE_DIR/native-routes.json"
  reload_with "has_work=1 needs_nft_rebuild=1" ""
  [ -s "$manifest" ] || fail "the Native tables were not recorded"
  ! has_event '^busybox ' || fail "BusyBox was used instead of ip-full for Native"
  for family in 4 6; do
    has_event "^ip-full -$family route add unreachable default metric 42760 " || fail "no IPv$family guard"
    has_event "^ip-full -$family route add default dev wgtest " || fail "no IPv$family tunnel"
    has_event "^ip-full -$family rule add pref 104 fwmark " || fail "no IPv$family policy"
  done

  # An interrupted upgrade may leave no suitable ip. Do not lose ownership
  # of the old routes, so a later reload can remove them.
  cp "$manifest" "$WORK_DIR/before.json"
  cp "$WORK_DIR/uci.state" "$PROKOP_UCI_STATE_FILE"
  : >"$EVENTS"
  if env PROKOP_IP_FULL_PATH="$bin/missing" PLAN="has_work=1 needs_nft_rebuild=1" "$WORK_DIR/reload" "" >"$WORK_DIR/refusal" 2>&1; then
    fail "reload without ip-full succeeded despite pending Native routes"
  fi
  cmp -s "$WORK_DIR/before.json" "$manifest" || fail "reload lost the Native manifest"
  ! has_event '^busybox ' || fail "a rule was handed to BusyBox"
  reload_with "has_work=1 needs_nft_rebuild=1" ""
  [ ! -e "$manifest" ] || fail "Native manifest survived a successful cleanup"
  for family in 4 6; do
    has_event "^ip-full -$family rule del pref 104 fwmark " || fail "IPv$family policy was not removed"
    has_event "^ip-full -$family route del default dev wgtest " || fail "IPv$family tunnel was not removed"
    has_event "^ip-full -$family route del unreachable default metric 42760 " || fail "IPv$family guard was not removed"
  done
)
printf 'ok - Native uses ip-full and keeps its routes recorded when ip-full disappears\n'

# 5. A start without its list generation runs with empty list sets until the
#    list update's list-content reload; one with it holds the generation.
start_with() {
  : >"$EVENTS"
  : >"$WORK_DIR/syslog"
  env STARTING=1 LISTS=1 LIST_CACHE="$1" PROKOP_TEST_DRIVER="$PROKOP_PEER" \
    "$PROKOP_RUST_CORE" router-v1 service/lifecycle "$REAL_LIB" start >"$WORK_DIR/start.out" 2>&1 ||
    fail "the start ($1) failed: $(cat "$WORK_DIR/start.out")"
  has_event '^nft nft-commit-candidate-batch$\|^nft nft-apply-candidate-batch$' ||
    fail "the start ($1) did not publish its nft table"
}
rm -f "$LISTS_PENDING"
start_with missing
! has_event '^killswitch sync ' || fail "a start without its list generation must not refresh the kill-switch"
[ -e "$LISTS_PENDING" ] || fail "a start without its list generation must record it as pending"
start_with present
has_event '^killswitch sync start reload-lock-held$' || fail "a start with its list generation must refresh the kill-switch"
[ ! -e "$LISTS_PENDING" ] || fail "a start with its list generation holds it"
printf 'ok - a start records whether its table holds the list generation\n'

# 6. Lifting renders nothing from the table: such a reload or start still
#    lifts a kill-switch that no section has any more (the kill-switch turned
#    off and a list source changed in one apply), and keeps a protected
#    section's saved policy as it is. Use the real kill-switch worker below.
export KS_REAL=1
export KILLSWITCH_STATE_DIR="$WORK_DIR/ks"
export KILLSWITCH_NFT_INCLUDE="$WORK_DIR/nftables.d/90-prokop-killswitch.nft"
export KILLSWITCH_NFT_LOADER="$WORK_DIR/nftables.d/90-prokop-killswitch-loader.nft"
export KILLSWITCH_CACHE_DIR="$WORK_DIR/kscache"
export PROKOP_KILLSWITCH_INIT="$WORK_DIR/bin/no-init"
POLICY="$KILLSWITCH_STATE_DIR/policy.nft"
BLOCKED="$KILLSWITCH_STATE_DIR/dns-blocked.servers"
save_protection() {
  mkdir -p "$KILLSWITCH_STATE_DIR"
  printf 'table inet ProkopKillswitch {}\n' >"$POLICY"
  printf 'server=/vpn.example/\n' >"$BLOCKED"
  printf '{ "active": true, "sections": [ "vpn" ] }\n' >"$KILLSWITCH_STATE_DIR/state.json"
}
protect_vpn() {
  cat >>"$WORK_DIR/uci.state" <<'EOF'
prokop.vpn=section
prokop.vpn.action=connection
prokop.vpn.kill_switch=1
prokop.vpn.domain_suffix=vpn.example
EOF
}
protection_lifted() {
  [ ! -e "$POLICY" ] && [ ! -e "$BLOCKED" ]
}
saved_protection_kept() {
  [ "$(cat "$POLICY" 2>/dev/null)" = 'table inet ProkopKillswitch {}' ] &&
    [ "$(cat "$BLOCKED" 2>/dev/null)" = 'server=/vpn.example/' ]
}

save_protection
rm -f "$LISTS_PENDING" "$PROKOP_RUNTIME_STATE_DIR/list-update.reload"
reload_with "has_work=1 needs_nft_rebuild=1 needs_sing_box_reload=1 needs_list_update=1 changed_list=1" ""
! has_event '^killswitch sync ' || fail "a reload that left the table to the list worker must not refresh the kill-switch"
[ -e "$LISTS_PENDING" ] || fail "the list generation must be recorded as pending"
protection_lifted ||
  fail "a reload with a changed list source must lift the kill-switch that no section has any more"
printf 'ok - a reload with a changed list source lifts a kill-switch no section has any more\n'

save_protection
start_with missing
! has_event '^killswitch sync ' || fail "a start without its list generation must not refresh the kill-switch"
protection_lifted ||
  fail "a start without its list generation must lift the kill-switch that no section has any more"
printf 'ok - a start without its list generation lifts a kill-switch no section has any more\n'

protect_vpn
save_protection
rm -f "$PROKOP_RUNTIME_STATE_DIR/list-update.reload"
reload_with "has_work=1 needs_nft_rebuild=1 needs_sing_box_reload=1 needs_list_update=1 changed_list=1" ""
! has_event '^killswitch sync ' || fail "a protected section: the reload must not refresh the kill-switch"
saved_protection_kept || fail "a reload with a changed list source must keep the saved protection of a protected section"
save_protection
start_with missing
! has_event '^killswitch sync ' || fail "a protected section: the start must not refresh the kill-switch"
saved_protection_kept || fail "a start without its list generation must keep the saved protection of a protected section"
printf 'ok - a protected section keeps its saved protection\n'

[ ! -e "$PROKOP_RELOAD_LOCK_DIR" ] || fail "reload.lock was left behind"
printf 'killswitch_reload_lists: PASS\n'
