#!/usr/bin/env bash
# Build the parser + file/delta backend of OpenWrt libuci (LGPL-2.1).
# No ubus/blob extension, Lua, target SDK or target executables.
# Fetch only here, never in cargo build. An offline cache works as well.
set -euo pipefail
cd "$(dirname "$0")"
root="$PWD/target/libuci"
cache="${PROKOP_UCI_CACHE:-$root/downloads}"
mkdir -p "$root" "$cache"
tmp=$(mktemp -d "$root/build.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
unpack() {
    local archive="$cache/$1.tar.gz" hash=$2
    shift 2
    if ! echo "$hash  $archive" | sha256sum -c --quiet - 2>/dev/null; then
        for url in "$@"; do
            if curl -fsSL --connect-timeout 15 --max-time 90 --retry 2 "$url" -o "$tmp/source" &&
                echo "$hash  $tmp/source" | sha256sum -c --quiet -; then
                mv "$tmp/source" "$archive"
                break
            fi
        done
    fi
    echo "$hash  $archive" | sha256sum -c -
    tar -xzf "$archive" -C "$tmp"
}
revision=74f6277aabffc943d026f406df57c22595134c42
unpack "uci-$revision" cb6d18d21b23f9416e8ebbfb5ee1f598ca8ff3f127da8f4ca2008b4e06b77ed5 \
    "https://codeload.github.com/openwrt/uci/tar.gz/$revision"
src="$tmp/uci-$revision"
# The default CMake configuration disables both debug macros.
touch "$src/uci_config.h"
compile() {
    local target=$1
    shift
    mkdir -p "$root/$target"
    (
        cd "$tmp"
        "$@" -std=gnu99 -Os -fPIC -ffunction-sections -fdata-sections \
            -c "$src"/{libuci,file,util,delta,parse}.c
        ar crs libuci.a libuci.o file.o util.o delta.o parse.o
        mv libuci.a "$root/$target/"
    )
}
host="$(rustc -vV | sed -n 's/^host: //p')"
compile "$host" "${CC:-cc}"
# The host tests compare transactions with the CLI from the very same sources.
"${CC:-cc}" -std=gnu99 -Os "$src/cli.c" "$root/$host/libuci.a" -o "$tmp/uci"
mkdir -p "$root/bin"
mv "$tmp/uci" "$root/bin/uci"
if [[ ${1-} == --host-only ]]; then exit 0; fi
# Only the headers are needed. rust-lld supplies musl from the Rust sysroot.
unpack musl-1.2.5 a9a118bbe84d8764da0ea0d28b3ab3fae8477fc7e4085d90102b8596fc7c75e4 \
    https://sources.openwrt.org/musl-1.2.5.tar.gz \
    https://deb.debian.org/debian/pool/main/m/musl/musl_1.2.5.orig.tar.gz \
    https://musl.libc.org/releases/musl-1.2.5.tar.gz
if (($#)); then
    targets=("$@")
else
    mapfile -t targets < <(awk '!seen[$2]++ {print $2}' targets.txt)
fi
for target in "${targets[@]}"; do
    awk -v t="$target" '$2 == t {found=1} END {exit !found}' targets.txt || exit 2
    cpu=${target%%-*}
    flags=()
    case "$cpu" in
        arm) arch=arm; flags=(-march=armv6 -mfpu=vfp) ;;
        armv*) arch=arm ;;
        i586) arch=i386; flags=(-march=i586) ;;
        riscv64gc) arch=riscv64; flags=(-march=rv64gc -mabi=lp64d) ;;
        mips*) arch=mips; flags=(-march=mips32r2 -msoft-float) ;;
        *) arch=$cpu ;;
    esac
    if [[ ! -d $tmp/$arch ]]; then
        mkdir "$tmp/$arch"
        make -s -C "$tmp/$arch" -f "$tmp/musl-1.2.5/Makefile" srcdir="$tmp/musl-1.2.5" \
            ARCH="$arch" prefix="$tmp/$arch" install-headers
    fi
    compile "$target" "${CLANG:-clang}" --target="${target/riscv64gc/riscv64}" "${flags[@]}" \
        -nostdinc -isystem "$tmp/$arch/include"
done
