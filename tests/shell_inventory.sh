#!/usr/bin/env bash
# Every installed executable has to be an OpenWrt hook or an explicit CLI adapter.
set -euo pipefail
cd "$(dirname "$0")/.."
root=prokop/files
cli=$root/usr/bin/prokop
readonly_cli=$root/usr/libexec/prokop-ro
init=$root/etc/init.d/prokop
luci="luci-app-prokop/root/etc/uci-defaults/50_luci-prokop"

fail() { echo "FAIL: $*" >&2; exit 1; }
diff -u <(printf '%s\n' "$cli" "$readonly_cli" "$init" "$init-dns-failsafe" "$init-fw-watch" \
    "$init-killswitch" "$init-torrserver" "$init-torrserver-direct" \
    "$root/etc/hotplug.d/ntp/60-prokop-time" "$luci" | LC_ALL=C sort) \
    <(find "$root" luci-app-prokop/root -type f -exec grep -l '^#!' {} + | LC_ALL=C sort)
[[ ! -d "$root/usr/lib" || -z $(find "$root/usr/lib" -type f -print -quit) ]] || fail "backend modules returned to the installed tree"
diff -u <(printf '%s\n' '#!/bin/sh' 'exec /usr/libexec/prokop-core cli "$@"') "$cli"
grep -Fxq 'exec /usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin /usr/bin/prokop "$@"' "$readonly_cli"
grep -Fq '/usr/bin/prokop luci_postinst' "$luci"
for service in "$init"* "$root/etc/hotplug.d/ntp/60-prokop-time"; do
    grep -Fq '/usr/libexec/prokop-core' "$service" || fail "$service bypasses the core"
    grep -Fq 'router-v1 ' "$service" || fail "missing worker protocol in $service"
    if grep -nE '(^|[;&|[:space:]])(uci|ip|nft|curl|opkg|apk|wget|config_get|config_load)[[:space:]]' "$service"; then
        fail "business logic leaked into $service"
    fi
done
if grep -nE '1000>&-|/fd/1000|GOMEMLIMIT|--httpauth|\$\{name%\.conf\}' "$init"*; then
    fail "the init adapters must use the core service plans"
fi
if grep -nE 'config_get|config_load|/etc/passwd|grep -q' rust/src/router/schema/sing-box.init; then
    fail "managed sing-box must use the same Rust UCI and account checks"
fi
for command in start-service stop-service reload-service status-service trigger-plan; do
    grep -Fq "$command" "$init" || fail "init.d dropped $command"
done
echo "OpenWrt entry points: PASS"
