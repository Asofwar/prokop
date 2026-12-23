#!/usr/bin/env bash
set -euo pipefail
core=$(realpath "${1:?native core}")
# shellcheck source=rust/versions.sh
source "$(dirname "$0")/../versions.sh"
package_versions 3.0.0-rc.1
[[ $IPK_INTERNAL_VERSION == 3.0.0~rc1-1 && $APK_INTERNAL_VERSION == 3.0.0_rc1-r1 ]]
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
check() { "$core" router-v1 components/updater /usr/lib/prokop "prokop-release-version-$1" "${@:2}"; }
reject() { if "$@" >out 2>&1; then echo "unexpected success: $*" >&2; exit 1; fi; }
check valid 3.0.0-dev.10
check valid 3.0.0-rc.1
check valid 3.1.0
for v in 2.37.0 4.0.0 3.00.0 3.0.0-dev.0 3.0.0-dev.01 3.0.0-rc.0 3.0.0-rc.01 3.0.0-rc.4294967296 3.0.0_pre1-r1 3.1.0-beta.1 3.0.0/.. '3.0.0 '; do
    reject check valid "$v"
done
test "$(check compare 3.0.0-dev.10 3.0.0-dev.9)" = 1
test "$(check compare 3.0.0-dev.10 3.0.0)" = -1
test "$(check compare 3.0.0 3.0.1-dev.1)" = -1
test "$(check compare 3.0.0-rc.1 3.0.0-dev.999)" = 1
test "$(check compare 3.0.0-rc.10 3.0.0)" = -1
verify() { "$core" install --verify-only --bundle "$work/$name" --sha256 "$(sha256sum "$name" | cut -d' ' -f1)"; }
tag=$("$core" --version | awk '{print $NF}')
arch=$(uname -m)
if [[ $arch == aarch64 ]]; then arch=aarch64_cortex-a53; fi
mkdir bin
export PROKOP_OPENWRT_RELEASE="$work/os" PATH="$work/bin:$PATH"
printf "DISTRIB_ARCH='%s'\n" "$arch" >os
for ext in apk ipk; do
    release="$tag"
    if [[ $ext == ipk ]]; then
        rm -f bin/apk
        printf '#!/bin/sh\necho "arch %s 100"\n' "$arch" >bin/opkg
        chmod +x bin/opkg
        package_versions "$release"
        internal=$IPK_INTERNAL_VERSION
    else
        printf '#!/bin/sh\necho "%s"\n' "$arch" >bin/apk
        chmod +x bin/apk
        package_versions "$release"
        internal=$APK_INTERNAL_VERSION
    fi
    name="prokop-$tag-$arch-$ext.tar.gz"
    files=("prokop-core_${internal}_$arch.$ext" "prokop_$tag.$ext" "luci-app-prokop_$tag.$ext" "luci-i18n-prokop-ru_$tag.$ext")
    for p in "${files[@]}"; do printf '%s\n' "$p" >"$p"; done
    sha256sum "${files[@]}" >SHA256SUMS
    tar -czf "$name" SHA256SUMS "${files[@]}"
    verify
    if [[ $ext == apk ]]; then
        export PROKOP_APK_ARCH_FILE="$work/arch"
        printf '%s\n' mips_24kc >arch
        reject verify
        printf '%s\n' "$arch" >arch
        printf '#!/bin/sh\necho aarch64\n' >bin/apk
        verify
    fi
    reject "$core" install --verify-only --bundle "$work/$name" --sha256 "$(printf '%064d' 0)"
    printf "DISTRIB_ARCH='mips_24kc'\n" >os
    reject verify
    printf "DISTRIB_ARCH='%s'\n" "$arch" >os
    tar -czf "$name" SHA256SUMS "${files[@]}" "${files[1]}"
    reject verify
    tar -czf "$name" SHA256SUMS "${files[@]:1}"
    reject verify
    tar -czf "$name" SHA256SUMS "${files[@]}" os
    reject verify
    tar -czf "$name" --transform='s/^luci-app/..\/luci-app/' SHA256SUMS "${files[@]}"
    reject verify
    printf X >>"${files[1]}"
    tar -czf "$name" SHA256SUMS "${files[@]}"
    reject verify
    rm "${files[1]}"
    ln -s os "${files[1]}"
    tar -czf "$name" SHA256SUMS "${files[@]}"
    reject verify
done
echo "native bundle contract passed"
