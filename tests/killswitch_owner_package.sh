#!/usr/bin/env bash
# The kill-switch is lifted whenever the package that can lift it goes away
# (UC-191): package removal, an upgrade or downgrade to a release without the
# kill-switch (in-app version picker or the package manager), full uninstall,
# and, when none of those ran, the watcher noticing that its package is gone.
# An upgrade to a release that manages the kill-switch keeps it.
#
# The package scripts are the ones build.sh and prokop/Makefile ship, run
# through the real CLI and service/package; only nft, the init scripts and
# the package managers are stubs.
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROKOP_LIB="$ROOT_DIR/rust/src/router"
KS_MODULE=killswitch/runtime
PROKOP_MAKEFILE="$ROOT_DIR/prokop/Makefile"
WORK_DIR="$(mktemp -d)"
# shellcheck source=tests/helpers/wait.sh
. "$ROOT_DIR/tests/helpers/wait.sh"
# shellcheck source=tests/helpers/owned_processes.sh
. "$ROOT_DIR/tests/helpers/owned_processes.sh"

WATCHER=""
cleanup() {
  [ -z "$WATCHER" ] || owned_kill TERM "$WATCHER" || true
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  printf 'uci state:\n' >&2
  cat "$PROKOP_UCI_STATE_FILE" >&2 2>/dev/null || true
  printf 'logger:\n' >&2
  cat "$WORK_DIR/logger.log" >&2 2>/dev/null || true
  exit 1
}

mkdir -p "$WORK_DIR/bin" "$WORK_DIR/apk-bin" "$WORK_DIR/run" "$WORK_DIR/ks" "$WORK_DIR/ruleset-post"
cat >"$WORK_DIR/bin/nft" <<'NFT'
#!/usr/bin/env bash
printf '%s\n' "$*" >> "$WORK_DIR/nft.log"
[ "$1" != -t ] || shift
case "$1 $2" in
  "list table")
    [ "$4" = "ProkopKillswitch" ] && { [ -e "$WORK_DIR/ks-present" ]; exit $?; }
    exit 1 ;;
  "list chain") exit 1 ;;
  "delete table") [ "$4" = "ProkopKillswitch" ] && rm -f "$WORK_DIR/ks-present"; exit 0 ;;
esac
exit 0
NFT
for name in logger dnsmasq-init killswitch-init ubus conntrack; do
  printf '#!/bin/sh\nprintf "%%s\\n" "$*" >>"%s/%s.log"\n' "$WORK_DIR" "$name" >"$WORK_DIR/bin/$name"
done
cat >"$WORK_DIR/bin/dig" <<'SH'
#!/bin/sh
[ -e "$WORK_DIR/sing-box-alive" ]
SH
# Prokop's own init script: running, and a stop does to dnsmasq what
# `prokop stop` does on a Prokop that is already down (service/lifecycle
# stop_impl): the DNS block list goes back while the kill-switch is armed.
cat >"$WORK_DIR/bin/prokop-init" <<SH
#!/bin/sh
printf '%s\n' "\$*" >>"\$WORK_DIR/prokop-init.log"
[ "\$1" != stop ] || "$PROKOP_RUST_CORE" router-v1 dns/apply "$PROKOP_LIB" restore >/dev/null 2>&1
exit 0
SH
# The installed /usr/bin/prokop the package scripts call: the real CLI.
cat >"$WORK_DIR/bin/prokop" <<SH
#!/bin/sh
printf '%s\\n' "\$*" | sed 's/ *\$//' >>"$WORK_DIR/cli.log"
exec "$PROKOP_RUST_CORE" cli "\$@"
SH
# apk is present only where a test puts this directory on PATH.
printf '#!/bin/sh\nexit 0\n' >"$WORK_DIR/apk-bin/apk"
chmod 0755 "$WORK_DIR/bin/"* "$WORK_DIR/apk-bin/apk"

export WORK_DIR
export PATH="$WORK_DIR/bin:$PATH"
export PROKOP_LIB
export PROKOP_UCI_STATE_FILE="$WORK_DIR/uci.state"
export PROKOP_RUNTIME_STATE_DIR="$WORK_DIR/run"
export PROKOP_RELOAD_LOCK_DIR="$WORK_DIR/run/reload.lock"
export PROKOP_PENDING_RELOAD_FILE="$WORK_DIR/run/reload.pending"
export PROKOP_PACKAGE_UPGRADE_STATE="$WORK_DIR/package-was-running"
export PROKOP_RT_TABLES="$WORK_DIR/rt_tables"
export PROKOP_INIT="$WORK_DIR/bin/prokop-init"
export PROKOP_BIN="$WORK_DIR/missing-prokop-bin"
export PROKOP_DNS_APPLY_MODULE=dns/apply
export PROKOP_SING_BOX_INIT="$WORK_DIR/missing-sing-box-init"
export PROKOP_KILLSWITCH_MODULE="$KS_MODULE"
export KILLSWITCH_STATE_DIR="$WORK_DIR/ks"
export KILLSWITCH_NFT_INCLUDE="$WORK_DIR/ruleset-post/90-prokop-killswitch.nft"
export KILLSWITCH_CACHE_DIR="$WORK_DIR/cache"
export DNSMASQ_INIT="$WORK_DIR/bin/dnsmasq-init"
export PROKOP_KILLSWITCH_INIT="$WORK_DIR/bin/killswitch-init"
export PROKOP_KILLSWITCH_LOCK_ATTEMPTS=2

POLICY="$KILLSWITCH_STATE_DIR/policy.nft"
SERVERS="$KILLSWITCH_STATE_DIR/dnsmasq.servers"
BLOCKED="$KILLSWITCH_STATE_DIR/dns-blocked.servers"
# The resolvers of excluded devices that their sections exempt (D-23).
EXEMPT="$KILLSWITCH_STATE_DIR/dns-exempt.json"
EXEMPT_CONF="$KILLSWITCH_CACHE_DIR/exempt-0.conf"

uci_value() {
  awk -F= -v key="$1" '$1 == key { print substr($0, length($1) + 2) }' "$PROKOP_UCI_STATE_FILE"
}

# Prokop stopped with an armed kill-switch: the policy is live and saved,
# dnsmasq answers protected names with the block list.
arm() {
  cat >"$PROKOP_UCI_STATE_FILE" <<EOF
prokop.settings=settings
prokop.settings.shutdown_correctly=1
prokop.main=section
prokop.main.action=connection
prokop.main.kill_switch=1
dhcp.@dnsmasq[0]=dnsmasq
dhcp.@dnsmasq[0].server=1.1.1.1
dhcp.@dnsmasq[0].serversfile=$SERVERS
EOF
  printf '105 prokop\n' >"$PROKOP_RT_TABLES"
  printf 'add table inet ProkopKillswitch\n' >"$POLICY"
  printf 'server=/example.com/\n' >"$BLOCKED"
  cp "$BLOCKED" "$SERVERS"
  printf '{"format":1,"groups":[{"sources":["192.168.1.50/32"],"removed":["server=/example.com/"],"added":[]}]}\n' >"$EXEMPT"
  mkdir -p "$KILLSWITCH_CACHE_DIR"
  printf 'port=18055\n' >"$EXEMPT_CONF"
  touch "$WORK_DIR/ks-present"
}

assert_kept() {
  [ -s "$POLICY" ] || fail "$1: the saved policy must stay"
  [ -e "$WORK_DIR/ks-present" ] || fail "$1: the live policy must stay"
  [ "$(uci_value 'dhcp.@dnsmasq[0].serversfile')" = "$SERVERS" ] || fail "$1: the DNS block list must stay attached"
  [ -s "$EXEMPT" ] || fail "$1: the groups of excluded devices must stay with the block list"
}

assert_lifted() {
  [ ! -e "$POLICY" ] || fail "$1: the saved policy must be removed"
  [ ! -e "$WORK_DIR/ks-present" ] || fail "$1: the live policy must be removed"
  [ -z "$(uci_value 'dhcp.@dnsmasq[0].serversfile')" ] || fail "$1: dnsmasq must not read the block list any more"
  [ ! -e "$SERVERS" ] || fail "$1: the DNS servers file must be removed"
  [ ! -e "$BLOCKED" ] || fail "$1: the saved block list must be removed"
  [ ! -e "$EXEMPT" ] || fail "$1: the groups of excluded devices must be removed"
  [ ! -e "$EXEMPT_CONF" ] || fail "$1: the configuration of their resolvers must be removed"
}

# The text of a package script as shipped, its /usr/bin/prokop being the
# real CLI above.
for hook in prerm pre-upgrade pre-deinstall; do
  out=apk-$hook
  if [ "$hook" = prerm ]; then out=ipk-prerm; fi
  sed "s#/usr/bin/prokop#$WORK_DIR/bin/prokop#g" "$ROOT_DIR/rust/openwrt/$hook" >"$WORK_DIR/$out"
done
# make expands $$ to $ in a define.
make_script() {
  awk -v start="$2" '$0 == start { copy = 1; next } copy && $0 == "endef" { exit } copy { print }' "$1" |
    sed -e 's/[$][$]/$/g' -e "s#/usr/bin/prokop#$WORK_DIR/bin/prokop#g" >"$3"
}
make_script "$PROKOP_MAKEFILE" "define Package/prokop/prerm" "$WORK_DIR/sdk-prerm"
for script in ipk-prerm apk-pre-upgrade apk-pre-deinstall sdk-prerm; do
  grep -Fq "$WORK_DIR/bin/prokop package_prerm" "$WORK_DIR/$script" || fail "could not read the $script package script"
done

# An SDK package never runs Package/prokop/prerm itself
# (include/package-pack.mk): the ipk's prerm is "default_prerm $0 $@", which
# sources it as prerm-pkg in a subshell (package/base-files/files/lib/
# functions.sh), and the apk's pre-deinstall runs default_prerm and then the
# same text without its #! line. Both run under /bin/sh. default_prerm then
# stops every init script of the package, and disables it unless opkg
# upgrades it (PKG_UPGRADE): the kill-switch watcher is gone after that, so
# nothing lifts a protection left behind. Here the init scripts are the
# stubs under $INIT_ROOT.
mkdir -p "$WORK_DIR/opkg-info" "$WORK_DIR/initroot/etc/init.d"
cp "$WORK_DIR/sdk-prerm" "$WORK_DIR/opkg-info/prokop.prerm-pkg"
grep -o "\$(1)/etc/init\.d/[A-Za-z0-9_.-]*" "$PROKOP_MAKEFILE" | sed "s/^\$(1)//" >"$WORK_DIR/opkg-info/prokop.list"
grep -Fqx /etc/init.d/prokop-killswitch "$WORK_DIR/opkg-info/prokop.list" ||
  fail "the SDK package must ship the kill-switch init script: $(cat "$WORK_DIR/opkg-info/prokop.list")"
cat >"$WORK_DIR/initroot/etc/init.d/prokop" <<SH
#!/bin/sh
exec "$WORK_DIR/bin/prokop-init" "\$@"
SH
cat >"$WORK_DIR/initroot/etc/init.d/prokop-killswitch" <<SH
#!/bin/sh
exec "$WORK_DIR/bin/killswitch-init" "\$@"
SH
# The package's other init scripts (prokop-torrserver-direct) do nothing.
for name in $(sed -n 's#^/etc/init\.d/##p' "$WORK_DIR/opkg-info/prokop.list"); do
  [ -e "$WORK_DIR/initroot/etc/init.d/$name" ] ||
    printf '#!/bin/sh\nexit 0\n' >"$WORK_DIR/initroot/etc/init.d/$name"
done
chmod 0755 "$WORK_DIR/initroot/etc/init.d/"*
export INIT_ROOT="$WORK_DIR/initroot"
cat >"$WORK_DIR/functions.sh" <<'SH'
default_prerm() {
	[ -z "$pkgname" ] && local pkgname="$(basename ${1%.*})"
	local ret=0
	if [ -f "$OPKG_INFO/${pkgname}.prerm-pkg" ]; then
		( . "$OPKG_INFO/${pkgname}.prerm-pkg" )
		ret=$?
	fi
	for i in $(grep -s "^/etc/init.d/" "$OPKG_INFO/${pkgname}.list"); do
		if [ "$PKG_UPGRADE" != "1" ]; then
			"$INIT_ROOT$i" disable
		fi
		"$INIT_ROOT$i" stop
	done
	return $ret
}
SH
cat >"$WORK_DIR/opkg-info/prokop.prerm" <<'SH'
#!/bin/sh
. "$WORK_DIR/functions.sh"
default_prerm $0 $@
SH
{
  cat <<'SH'
#!/bin/sh
. "$WORK_DIR/functions.sh"
export pkgname="prokop"
default_prerm
SH
  sed '/^\s*#!/d' "$WORK_DIR/sdk-prerm"
} >"$WORK_DIR/sdk-pre-deinstall"
export OPKG_INFO="$WORK_DIR/opkg-info"

# opkg runs the installed prerm as "prerm upgrade <new version>"; apk runs
# the incoming package's pre-upgrade as "pre-upgrade <new> <old>".
run_script() {
  local script="$1"
  shift
  : >"$WORK_DIR/cli.log"
  sh "$WORK_DIR/$script" "$@" || fail "$script $* failed"
}

run_sh_script() {
  local script="$1"
  shift
  : >"$WORK_DIR/cli.log"
  sh "$script" "$@" || fail "$script $* failed"
}

# ---- opkg ----------------------------------------------------------------------

arm
run_script ipk-prerm upgrade 1.0.40
grep -Fqx 'package_prerm upgrade 1.0.40' "$WORK_DIR/cli.log" || fail "prerm must pass the new version on: $(cat "$WORK_DIR/cli.log")"
assert_kept "upgrade to a release with the kill-switch (opkg)"

run_script ipk-prerm upgrade 1.0.31
assert_lifted "downgrade to a release without the kill-switch (opkg)"

arm
: >"$WORK_DIR/killswitch-init.log"
PKG_UPGRADE=1 run_sh_script "$WORK_DIR/opkg-info/prokop.prerm" upgrade 1.0.40
grep -Fqx 'package_prerm upgrade 1.0.40' "$WORK_DIR/cli.log" ||
  fail "the SDK prerm must pass the new version on: $(cat "$WORK_DIR/cli.log")"
grep -Fqx stop "$WORK_DIR/killswitch-init.log" || fail "default_prerm must stop the kill-switch service"
assert_kept "upgrade to a release with the kill-switch (SDK package, opkg)"

# Old development packages used version 0.0.0 and cannot release the guard.
PKG_UPGRADE=1 run_sh_script "$WORK_DIR/opkg-info/prokop.prerm" upgrade 0.0.0
grep -Fqx 'package_prerm upgrade 0.0.0' "$WORK_DIR/cli.log" ||
  fail "the SDK prerm must pass the development version on: $(cat "$WORK_DIR/cli.log")"
[ -z "$(uci_value 'dhcp.@dnsmasq[0].serversfile')" ] ||
  fail "downgrade to an SDK build that may predate the kill-switch: no DNS block list may stay attached to dnsmasq"
assert_lifted "downgrade to an SDK build without a release version (opkg)"

arm
PKG_UPGRADE=1 run_sh_script "$WORK_DIR/opkg-info/prokop.prerm" upgrade 1.0.30
assert_lifted "downgrade to a release without the kill-switch (SDK package, opkg)"

arm
run_sh_script "$WORK_DIR/opkg-info/prokop.prerm" remove
grep -Fqx 'package_prerm remove' "$WORK_DIR/cli.log" || fail "the SDK prerm must reach package_prerm: $(cat "$WORK_DIR/cli.log")"
assert_lifted "package removal (SDK package, opkg)"

# apk passes the removed version; a pre-deinstall only ever removes.
arm
run_sh_script "$WORK_DIR/sdk-pre-deinstall" 1.0.40
grep -Fqx 'package_prerm remove' "$WORK_DIR/cli.log" || fail "the SDK pre-deinstall must reach package_prerm: $(cat "$WORK_DIR/cli.log")"
assert_lifted "package removal (SDK package, apk)"

# opkg sets PKG_ROOT and PKG_UPGRADE for every script it runs (libopkg
# pkg_run_script). A prerm without an action (service/package
# remember_upgrade_state) is a removal unless PKG_UPGRADE=1, as
# default_prerm takes it: it disables and stops the kill-switch watcher
# right after the SDK prerm, so only the prerm can lift the protection, and
# no restart may be handed to a later install.
for recipe in sdk ipk; do
  arm
  printf '1\n' >"$PROKOP_PACKAGE_UPGRADE_STATE"
  : >"$WORK_DIR/killswitch-init.log"
  if [ "$recipe" = sdk ]; then
    PKG_ROOT=/ PKG_UPGRADE=0 run_sh_script "$WORK_DIR/opkg-info/prokop.prerm"
    grep -Fqx disable "$WORK_DIR/killswitch-init.log" || fail "default_prerm must disable the kill-switch service on a removal"
  else
    PKG_ROOT=/ PKG_UPGRADE=0 run_script ipk-prerm
  fi
  grep -Fqx 'package_prerm remove' "$WORK_DIR/cli.log" ||
    fail "the $recipe prerm without an action must remove the package under PKG_UPGRADE=0: $(cat "$WORK_DIR/cli.log")"
  [ ! -e "$PROKOP_PACKAGE_UPGRADE_STATE" ] ||
    fail "the $recipe prerm without an action must not hand a restart to the next install of a removed package"
  assert_lifted "package removal without an action ($recipe package, opkg)"

  arm
  if [ "$recipe" = sdk ]; then
    PKG_ROOT=/ PKG_UPGRADE=1 run_sh_script "$WORK_DIR/opkg-info/prokop.prerm"
  else
    PKG_ROOT=/ PKG_UPGRADE=1 run_script ipk-prerm
  fi
  grep -Fqx 'package_prerm' "$WORK_DIR/cli.log" ||
    fail "the $recipe prerm without an action must leave an upgrade to the service's state: $(cat "$WORK_DIR/cli.log")"
  assert_kept "upgrade without an action ($recipe package, opkg)"
done

arm
run_script ipk-prerm upgrade
assert_kept "upgrade without a version (opkg)"

arm
run_script ipk-prerm remove
assert_lifted "package removal (opkg)"

# ---- apk -----------------------------------------------------------------------

PATH="$WORK_DIR/apk-bin:$PATH"
arm
run_script apk-pre-upgrade 1.0.40 1.0.32
grep -Fqx 'package_prerm upgrade 1.0.40' "$WORK_DIR/cli.log" || fail "pre-upgrade must pass the new version on: $(cat "$WORK_DIR/cli.log")"
assert_kept "upgrade to a release with the kill-switch (apk)"

# Every release up to 1.0.31 ships a pre-upgrade script that passes no
# version: such an incoming package knows nothing of the kill-switch.
printf '#!/bin/sh\nexec "%s" package_prerm upgrade\n' "$WORK_DIR/bin/prokop" >"$WORK_DIR/old-pre-upgrade"
run_script old-pre-upgrade 1.0.31 1.0.32
assert_lifted "downgrade through the pre-upgrade script of an old release (apk)"

arm
run_script apk-pre-upgrade 1.0.29 1.0.32
assert_lifted "downgrade to a release without the kill-switch (apk)"

arm
mkdir -p "$PROKOP_RUNTIME_STATE_DIR/killswitch.lock"
sleep 300 &
holder=$!
printf '%s\n' "$holder" >"$PROKOP_RUNTIME_STATE_DIR/killswitch.lock/pid"
run_script apk-pre-deinstall 1.0.32
owned_kill TERM "$holder" || true
wait "$holder" 2>/dev/null || true
assert_lifted "package removal with killswitch.lock held (apk)"
rm -rf "$PROKOP_RUNTIME_STATE_DIR/killswitch.lock"
PATH="${PATH#"$WORK_DIR/apk-bin:"}"
# ---- the package went away and nothing lifted the protection -------------------

# The watcher releases the policy when the package that owns the CLI disappears.
export PROKOP_BIN="$WORK_DIR/package/prokop"
mkdir -p "$WORK_DIR/package"
cp "$WORK_DIR/bin/prokop" "$PROKOP_BIN"
arm
PROKOP_KILLSWITCH_WATCH_ITERATIONS=20000 PROKOP_KILLSWITCH_WATCH_INTERVAL_MS=1 \
  "$PROKOP_RUST_CORE" router-v1 "$KS_MODULE" "$PROKOP_LIB" watch &
WATCHER=$!
sleep 0.5
process_running "$WATCHER" || fail "the watcher must keep running while its package is installed"
assert_kept "watcher with its package installed"
rm -f "$PROKOP_BIN"
wait_until 15 sh -c "! kill -0 $WATCHER 2>/dev/null" || fail "the watcher must stop once its package is gone"
wait "$WATCHER" 2>/dev/null || true
WATCHER=""
assert_lifted "watcher whose package is gone"
grep -Fqx restart "$WORK_DIR/dnsmasq-init.log" || fail "dnsmasq must be restarted without the block list"
grep -Fq 'service delete' "$WORK_DIR/ubus.log" || fail "the orphaned kill-switch service must be removed from procd"

printf 'killswitch_owner_package: PASS\n'
