#!/usr/bin/env bash
set -euo pipefail

# Which `ip` sets the TPROXY route and fwmark rule (core/ip_command.uc, #28).
# An update of BusyBox can point /sbin/ip at BusyBox's applet
# (openwrt/openwrt#6431), which cannot set Prokop's rules. Three cases:
#  1. `ip` in PATH is iproute2: it is used, as before;
#  2. `ip` in PATH is BusyBox and ip-full is at its own path: ip-full sets
#     and checks every rule, IPv4 and IPv6, also when applied again;
#  3. no usable program: the start is refused before rt_tables or any route
#     changes, and stop leaves the running rule in place.
# The environment diagnostics row names the program and the reason.
#
# nft/apply.uc runs for real; every `ip` is a double with the kernel's answers.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/prokop/files/usr/lib"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
UCODE="$(command -v ucode)"
NODE="$(command -v node || true)"

fail() {
  printf 'FAIL: %s: %s\n' "$CASE" "$1" >&2
  [ ! -s "$WORK/ip.log" ] || sed 's/^/  ip: /' "$WORK/ip.log" >&2
  [ ! -s "$WORK/logger.log" ] || sed 's/^/  log: /' "$WORK/logger.log" >&2
  exit 1
}

# PATH holds only the tools the doubles need, never the host's ip.
mkdir -p "$WORK/tools" "$WORK/ipv6"
for tool in sh awk grep mv cat printf; do
  target="$(command -v "$tool" || true)"
  [ -z "$target" ] || [ "${target#/}" = "$target" ] || ln -s "$target" "$WORK/tools/$tool"
done

# The double: an iproute2 that keeps routes and rules in files and logs its
# program name and arguments.
write_iproute2() {
  cat >"$1" <<'SH'
#!/bin/sh
printf '%s %s\n' "${0##*/}" "$*" >>"$WORK/ip.log"
[ "$1" = -V ] && { echo 'ip utility, iproute2-6.11.0, libbpf 1.4.5'; exit 0; }
family=4
case "$1" in -4) shift ;; -6) family=6; shift ;; esac
routes="$WORK/routes$family" rules="$WORK/rules$family"
case "$*" in
  'route list table '*) [ ! -s "$routes" ] || cat "$routes" ;;
  'route add local '*) echo 'local default dev lo scope host' >"$routes" ;;
  'route flush table '*) : >"$routes" ;;
  'rule list'|'rule show')
    [ ! -s "$rules" ] || while read -r mark; do echo "105:	from all fwmark $mark/$mark lookup prokop"; done <"$rules" ;;
  'rule add fwmark '*)
    set -- $*
    if grep -qx "${4%/*}" "$rules" 2>/dev/null; then echo 'RTNETLINK answers: File exists' >&2; exit 2; fi
    echo "${4%/*}" >>"$rules" ;;
  'rule del fwmark '*)
    set -- $*
    grep -vx "${4%/*}" "$rules" >"$rules.new" || true
    mv "$rules.new" "$rules" ;;
esac
exit 0
SH
  chmod 0755 "$1"
}

# BusyBox: /sbin/ip is a link to the multi-call binary, which knows no -V and
# would choke on `fwmark M/M`.
mkdir -p "$WORK/busybox"
cat >"$WORK/busybox/busybox" <<'SH'
#!/bin/sh
printf 'busybox %s\n' "$*" >>"$WORK/ip.log"
echo 'BusyBox v1.37.0 (2026-11-02 10:00:00 UTC) multi-call binary.' >&2
exit 1
SH
chmod 0755 "$WORK/busybox/busybox"

reset_case() {
  CASE="$1"
  rm -rf "${WORK:?}/bin" "${WORK:?}/libexec"
  mkdir -p "$WORK/bin" "$WORK/libexec"
  cat >"$WORK/bin/logger" <<'SH'
#!/bin/sh
printf '%s\n' "$*" >>"$WORK/logger.log"
SH
  chmod 0755 "$WORK/bin/logger"
  : >"$WORK/ip.log"; : >"$WORK/logger.log"
  : >"$WORK/routes4"; : >"$WORK/routes6"; : >"$WORK/rules4"; : >"$WORK/rules6"
  printf '%s\n' '105 prokop' >"$WORK/rt_tables"
}

export WORK PROKOP_RT_TABLES="$WORK/rt_tables" PROKOP_IPV6_SYSCTL_DIR="$WORK/ipv6"
export PROKOP_RUNTIME_STATE_DIR="$WORK/run" PROKOP_LEGACY_FORKOP_ROOT="$WORK/legacy"
export PROKOP_IP_FULL_PATH="$WORK/libexec/ip-full"
MARK=0x00100000

nft() { PATH="$WORK/bin:$WORK/tools" "$UCODE" -L "$LIB" "$LIB/nft/apply.uc" "$@"; }
environment() { PATH="$WORK/bin:$WORK/tools" PROKOP_IF_INET6_FILE="$WORK/none" PROKOP_ENV_SING_BOX_PID=0 \
  "$UCODE" -L "$LIB" "$LIB/diagnostics/environment.uc" check; }
row() {
  [ -n "$NODE" ] || return 0
  local got
  got="$(environment | "$NODE" -e 'const d = JSON.parse(require("fs").readFileSync(0, "utf8")).ip_command || {};
    console.log(String(d[process.argv[1]]));' "$1")"
  [ "$got" = "$2" ] || fail "environment row ip_command.$1 = $got, expected $2"
}
both_families_set() {
  grep -qx "$MARK" "$WORK/rules4" && grep -qx "$MARK" "$WORK/rules6" &&
    grep -q '^local default' "$WORK/routes4" && grep -q '^local default' "$WORK/routes6"
}

# 1. iproute2 in PATH.
reset_case "iproute2 in PATH"
write_iproute2 "$WORK/bin/ip"
nft ensure-tproxy-route-rule prokop "$MARK" "$WORK/rt_tables" || fail "start failed"
both_families_set || fail "IPv4 and IPv6 route and rule were not all set"
! grep -q '^ip-full ' "$WORK/ip.log" || fail "ip-full was run although ip is iproute2"
! grep -q 'warn' "$WORK/logger.log" || fail "a warning was logged for a healthy ip"
row state ok
row source path
row kind iproute2
row version 6.11.0

# 2. BusyBox in PATH, ip-full at its own path: ip-full does everything, and
#    applying again adds nothing.
reset_case "BusyBox ip, ip-full present"
ln -s "$WORK/busybox/busybox" "$WORK/bin/ip"
write_iproute2 "$WORK/libexec/ip-full"
nft ensure-tproxy-route-rule prokop "$MARK" "$WORK/rt_tables" || fail "start failed"
both_families_set || fail "IPv4 and IPv6 route and rule were not all set through ip-full"
! grep -q '^busybox ' "$WORK/ip.log" || fail "BusyBox's ip was run"
grep -q "is BusyBox; Prokop uses $WORK/libexec/ip-full" "$WORK/logger.log" || fail "the fallback was not logged"
: >"$WORK/ip.log"
nft ensure-tproxy-route-rule prokop "$MARK" "$WORK/rt_tables" || fail "applying again failed"
! grep -q ' add ' "$WORK/ip.log" || fail "applying again added a route or rule a second time"
[[ $(wc -l <"$WORK/rules4") == 1 && $(wc -l <"$WORK/rules6") == 1 ]] || fail "a rule was duplicated"
nft tproxy-route-rule-present prokop "$MARK" || fail "the rule set through ip-full was not found"
nft remove-tproxy-route-rule prokop "$MARK" || fail "stop failed"
[[ ! -s "$WORK/rules4" && ! -s "$WORK/rules6" ]] || fail "stop left a rule in place"
! grep -q '^busybox ' "$WORK/ip.log" || fail "BusyBox's ip was run"
row state warning
row source ip_full
row reason path_ip_busybox
row path "$WORK/libexec/ip-full"

# 2b. IPv6 disabled: IPv4 only, through ip-full as well.
reset_case "BusyBox ip, ip-full present, IPv6 disabled"
ln -s "$WORK/busybox/busybox" "$WORK/bin/ip"
write_iproute2 "$WORK/libexec/ip-full"
mkdir -p "$WORK/ipv6/conf/all" && echo 1 >"$WORK/ipv6/conf/all/disable_ipv6"
nft ensure-tproxy-route-rule prokop "$MARK" "$WORK/rt_tables" || fail "start failed"
grep -qx "$MARK" "$WORK/rules4" || fail "the IPv4 rule was not set"
[ ! -s "$WORK/rules6" ] || fail "an IPv6 rule was set with IPv6 disabled"
rm -rf "$WORK/ipv6/conf"

# 3. BusyBox in PATH and no ip-full: refused before anything changes; stop
#    leaves the running rule alone.
reset_case "BusyBox ip, no ip-full"
ln -s "$WORK/busybox/busybox" "$WORK/bin/ip"
printf '%s\n' '105 other' >"$WORK/rt_tables"
cp "$WORK/rt_tables" "$WORK/rt_tables.before"
if nft ensure-tproxy-route-rule prokop "$MARK" "$WORK/rt_tables"; then fail "start went ahead without iproute2"; fi
cmp -s "$WORK/rt_tables" "$WORK/rt_tables.before" || fail "rt_tables changed before the refusal"
! grep -q '^busybox [^-]' "$WORK/ip.log" || fail "BusyBox's ip was asked to change a route or rule"
grep -q "\[fatal\] 'ip' ($WORK/bin/ip) is BusyBox.*Install package 'ip-full'" "$WORK/logger.log" ||
  fail "the refusal does not say why"
if nft remove-tproxy-route-rule prokop "$MARK"; then fail "stop reported success without iproute2"; fi
row state warning
row reason path_ip_busybox
row path null

# An immediate rebuild must not delete a live table before the refusal.
cat >"$WORK/bin/nft" <<'SH'
#!/bin/sh
printf '%s\n' "$*" >>"$WORK/nft.log"
SH
chmod +x "$WORK/bin/nft"
: >"$WORK/nft.log"
: >"$WORK/logger.log"
if nft nft-rebuild-runtime-from-uci prokop ProkopTable localv4 common ports ipports ifaces "$MARK" \
    0x00008000 198.18.0.0/15 1602 zapret 1 2 3 4 zapret2 5 6 7 8; then
  fail "a rebuild went ahead without a routing program"
fi
grep -q 'is BusyBox.*Aborted' "$WORK/logger.log" || fail "the rebuild was refused for the wrong reason"
if grep -qE '(^| )(delete|flush|add) ' "$WORK/nft.log"; then fail "the active table was changed"; fi

# A binary with no identifying symlink still has a BusyBox banner on stderr.
reset_case "BusyBox banner only, ip-full points to BusyBox too"
cp "$WORK/busybox/busybox" "$WORK/bin/ip"
ln -s "$WORK/busybox/busybox" "$WORK/libexec/ip-full"
if nft ensure-tproxy-route-rule prokop "$MARK" "$WORK/rt_tables"; then fail "a second BusyBox was selected"; fi
row reason path_ip_busybox
row path null

# 3b. No ip at all and no ip-full.
reset_case "no ip"
if nft ensure-tproxy-route-rule prokop "$MARK" "$WORK/rt_tables"; then fail "start went ahead without any ip"; fi
grep -q "No 'ip' command is found" "$WORK/logger.log" || fail "the refusal does not say why"
row reason path_ip_missing

reset_case "no ip in PATH, ip-full available"
write_iproute2 "$WORK/libexec/ip-full"
nft ensure-tproxy-route-rule prokop "$MARK" "$WORK/rt_tables" || fail "standalone ip-full failed"
both_families_set || fail "standalone ip-full did not create all routes and rules"
row source ip_full
row reason path_ip_missing
row version 6.11.0

printf 'ip command resolution checks passed\n'
