#!/usr/bin/env bash
# Preflight failure, stale owners and successful handoff use the public CLI.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
core=$(realpath "${PROKOP_RUST_CORE:-$repo/rust/target/release/prokop-core}")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# shellcheck source=tests/helpers/wait.sh
. "$repo/tests/helpers/wait.sh"
mkdir -p "$work/bin"
for tool in apk opkg nft ip sleep; do printf '#!/bin/sh\nexit 1\n' >"$work/bin/$tool"; done
chmod +x "$work/bin/"*
fixture() {
    root="$work/$1"
    export PROKOP_UNINSTALL_ROOT="$root" PROKOP_UCI_CONFIG_DIR="$root/etc/config"
    state="$root/var/run/prokop"
    lock="$state/full-uninstall.lock"
    manager="$state/component-action.lock"
    file="$root/etc/opkg/distfeeds.conf"
    mkdir -p "$root/etc/opkg" "$root/etc/config" "$state"
    printf "config settings 'settings'\n\toption mirror_base_url 'https://my.test'\n" >"$root/etc/config/prokop"
    printf 'src/gz openwrt %s\n' "$2" >"$file"
}
done_removing() {
    [ ! -e "$lock" ] && [ ! -e "$manager" ] && grep -Eq '"state":"(failed|complete)"' "$root"/www/prokop-uninstall.*.json
}
start() {
    PATH="$work/bin:$PATH" "$core" cli "$1" >"$root/response"
    grep -Eq '"status_url":"/prokop-uninstall\.[a-zA-Z0-9]{6}\.json"' "$root/response"
    wait_until 10 done_removing
}
unset PROKOP_MIRROR_BASE_URL
for domain in mirror.51343.ru mirror.infotechtg.ru my.test; do
    fixture "$domain" "https://$domain/openwrt/releases/test"
    start full_uninstall
    grep -Fq 'Cannot restore original repositories' "$root"/tmp/prokop-uninstall.*/output.log
    grep -Fq '"state":"failed","phase":"preflight"' "$root"/www/prokop-uninstall.*.json
    grep -Fq my.test "$root/etc/config/prokop"
done
fixture gate 'https://packages.vendor.example/24.10/base'
mkdir "$manager"
printf '%s\n' "$$" >"$manager/pid"
if PATH="$work/bin:$PATH" "$core" cli uninstall >"$root/again"; then exit 1; fi
grep -Fq 'Another component action' "$root/again"
test ! -d "$lock"
test "$(cat "$manager/pid")" = "$$"
rm "$manager/pid"
rmdir "$manager"
mkdir "$lock"
printf '%s\n' "$$" >"$lock/pid"
export PROKOP_MIRROR_BASE_URL=''
start uninstall
grep -Fq '"state":"complete"' "$root"/www/prokop-uninstall.*.json
grep -Fxq 'src/gz openwrt https://packages.vendor.example/24.10/base' "$file"
printf 'full uninstall preflight and locks passed\n'
