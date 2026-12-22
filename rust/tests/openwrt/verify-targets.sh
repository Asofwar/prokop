#!/usr/bin/env bash
# Exercise the published static files, not the host's test build. No binfmt
# registration, package installation or system configuration is needed.
set -euo pipefail
ulimit -c 0
assets=$(realpath "${1:?bundle directory}")
version=${2:?release tag}
root=$(cd "$(dirname "$0")/../../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin"
cd "$tmp"
export PROKOP_OPENWRT_RELEASE="$tmp/os" PROKOP_APK_ARCH_FILE="$tmp/arch"
export PATH="$tmp/bin:$PATH" PROKOP_RUNTIME_STATE_DIR="$tmp/state"
cat >core <<'SH'
#!/bin/sh
if [ "$CPU" = native ]; then exec "$WORKER" "$@"; fi
exec "$EMU" -cpu "$CPU" "$WORKER" "$@"
SH
chmod 755 core
cat >bin/opkg <<'SH'
#!/bin/sh
echo "arch $ARCH 100"
SH
chmod 755 bin/opkg
cat >fixture.json <<'JSON'
{"settings":{"log_level":"error"},"section":[{".name":"example","action":"block","domain":["example.test"]}]}
JSON
export WORKER CPU EMU ARCH
while read -r -u 3 ARCH target CPU; do
    case ${target%%-*} in
        x86_64) EMU=native ;;
        i586) EMU=qemu-i386 ;;
        arm*) EMU=qemu-arm ;;
        riscv64gc) EMU=qemu-riscv64 ;;
        *) EMU=qemu-${target%%-*} ;;
    esac
    WORKER="$assets/prokop-core-$version-$ARCH"
    test "$(./core cli show_version)" = "$version"
    printf "DISTRIB_ARCH='%s'\n" "$ARCH" >os
    printf '%s\n' "$ARCH" >arch
    ./core router-v1 singbox/generator /usr/lib/prokop generate-config-fixture \
        fixture.json "$ARCH.json" 127.0.0.1 0 1 '' 1.14.1
    jq -e '.route.rules | length > 0' "$ARCH.json" >/dev/null
    cmp x86_64.json "$ARCH.json"
    bash "$root/rust/tests/native_uci.sh" "$tmp/core" >/dev/null
    for ext in ipk apk; do
        if [[ $ext == apk ]]; then
            printf '#!/bin/sh\necho "%s"\n' "$ARCH" >bin/apk
            chmod 755 bin/apk
        else
            rm -f bin/apk
        fi
        file="$assets/prokop-$version-$ARCH-$ext.tar.gz"
        ./core install --verify-only --bundle "$file" --sha256 "$(sha256sum "$file" | cut -d' ' -f1)" >/dev/null
    done
    printf 'PASS %s %s %s version config uci ipk apk\n' "$ARCH" "$target" "$CPU"
done 3<"$root/rust/targets.txt"
