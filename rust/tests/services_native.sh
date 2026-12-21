#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
core=$(realpath "${1:-rust/target/release/prokop-core}")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export PROKOP_LIB="$tmp/lib" PROKOP_UCI_CONFIG_DIR="$tmp/config" PROKOP_CLOCK_MARKER="$tmp/clock"
export PROKOP_TORRSERVER_DIR="$tmp/server" PROKOP_TORRSERVER_OPTIONS="$tmp/options"
export PROKOP_PASSWD_FILE="$tmp/passwd" PROKOP_GROUP_FILE="$tmp/group" PROKOP_FUNCTIONS_SH="$tmp/no-functions"
export PROKOP_RUNTIME_STATE_DIR="$tmp/run" PROKOP_UJAIL="$tmp/no-jail"
unset PROKOP_UCI_STATE_FILE
mkdir "$tmp"/{lib,server,config,run}
service_cmd() { "$core" router-v1 service/initd "$tmp/lib" "$@"; }
manager() { "$core" router-v1 torrserver/manager "$tmp/lib" "$@"; }
service_cmd clock-marker step 16
service_cmd clock-marker unsync 2
test ! -e "$tmp/clock"
service_cmd clock-marker periodic 3
grep -qx stratum=3 "$tmp/clock"
grep -qx action=periodic "$tmp/clock"
service_cmd clock-marker step -1
grep -qx stratum=3 "$tmp/clock"
export PROKOP_RC_D_DIR="$tmp/rc"
mkdir "$tmp/rc"
service_cmd links enable
test "$(readlink "$tmp/rc/S99prokop")" = ../init.d/prokop
test "$(readlink "$tmp/rc/K01prokop")" = ../init.d/prokop
touch "$tmp/rc/K01other"
service_cmd links disable
test ! -L "$tmp/rc/S99prokop" && test ! -L "$tmp/rc/K01prokop"
test -f "$tmp/rc/K01other"
APK_SCRIPT=post-install service_cmd links enable
test ! -L "$tmp/rc/S99prokop"
printf "config settings 'settings'\n" >"$tmp/config/prokop"
test -z "$(manager service-plan)"
printf '#!/bin/sh\nexit 0\n' >"$tmp/server/torrserver"
chmod +x "$tmp/server/torrserver"
manager write-marker 1.2.3 "$(sha256sum "$tmp/server/torrserver" | cut -d' ' -f1)"
if manager service-plan; then exit 1; fi
uid=$(id -u); gid=$(id -g)
if [[ $uid == 0 ]]; then uid=65536; gid=65536; fi
printf 'torrserver:x:%s:%s::/nonexistent:/bin/false\n' "$uid" "$gid" >"$tmp/passwd"
printf 'torrserver:x:%s:\n' "$gid" >"$tmp/group"
touch "$tmp/server/config.db"
ln -s "$tmp" "$tmp/server/data"
if manager service-plan; then exit 1; fi
unlink "$tmp/server/data"
manager service-plan >"$tmp/plan"
grep -q '^off 0 ' "$tmp/plan"
test -f "$tmp/server/data/config.db"
if manager service-changed;then exit 1;fi
printf "\toption torrserver_jail '1'\n" >>"$tmp/config/prokop"
manager service-changed
if manager service-plan; then exit 1; fi
export PROKOP_UJAIL=/bin/true
printf "\toption torrserver_auth_enabled '1'\n" >>"$tmp/config/prokop"
if manager service-plan; then exit 1; fi
printf "\toption torrserver_auth_user 'guest'\n\toption torrserver_auth_password 'private-test-value'\n" >>"$tmp/config/prokop"
manager service-plan >"$tmp/plan"
grep -q '^on 1 ' "$tmp/plan"
if grep -q 'private-test-value' "$tmp/plan" "$tmp/options"; then exit 1; fi
test -s "$tmp/server/data/accs.db"
echo 'Native service policy and clock: PASS'
