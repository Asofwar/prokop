#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export LC_ALL=C
version=$(sed -n 's/^version = "\(.*\)"/\1/p' rust/Cargo.toml)
# shellcheck source=rust/versions.sh
source rust/versions.sh
if [[ ${1-} == --help || ${1-} == -h ]]; then
    cat <<EOF
Usage: ./build.sh [$version [OUTPUT_DIR]]
Package the x86_64 and aarch64 musl release builds for OpenWrt.
Default destination: rust/target/openwrt-$version
Use ./build.sh --check-version TAG to validate a version without building.
EOF
    exit 0
fi
if (( $# > 2 )) || [[ ${1-$version} != "$version" ]] || ! package_versions "$version"; then
    echo "Expected the compiled Prokop tag $version" >&2
    exit 2
fi
if [[ $(cat RELEASE_VERSION) != "$version" ]]; then
    echo "Mismatched RELEASE_VERSION for $version" >&2
    exit 2
fi
if [[ $(sed -n 's/^version=//p' install.sh) != "$version" ]]; then
    echo "Mismatched install.sh for $version" >&2
    exit 2
fi
ipk_version=$IPK_INTERNAL_VERSION
apk_version=$APK_INTERNAL_VERSION
maintainer='Asofwar <7397608+Asofwar@users.noreply.github.com>'
description='Prokop Rust backend for routing, services, diagnostics and configuration'
dest="${2:-$PWD/rust/target/openwrt-$version}"
if [[ -e $dest || -L $dest ]]; then
    echo "Use a new output directory for each build: $dest" >&2
    exit 2
fi
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
out="$tmp/packages"
export SDK_CACHE_DIR="${SDK_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME}/prokop/openwrt-sdk}"
export SDK_DIR="${SDK_DIR:-$SDK_CACHE_DIR/extracted}"
ipkg_build="$SDK_DIR/ipk/scripts/ipkg-build"
apk="$SDK_DIR/apk/staging_dir/host/bin/apk"
binary=usr/libexec/prokop-core

check_worker() {
    local worker=$1 machine=$2
    [[ -x $worker ]] || { echo "Missing static build: $worker" >&2; exit 1; }
    readelf -h -l "$worker" >"$tmp/elf"
    grep -Eq "Machine: +$machine$" "$tmp/elf"
    if grep -q INTERP "$tmp/elf"; then echo "Dynamic worker: $worker" >&2; exit 1; fi
}

make_companion() {
    local worker=$1 arch=$2
    local root="$tmp/$arch" ipk="$out/prokop-core_${ipk_version}_$arch.ipk" package="$out/prokop-core_${apk_version}_$arch.apk"
    install -Dm755 "$worker" "$root/$binary"
    mkdir -p "$root/CONTROL"
    cat >"$root/CONTROL/control" <<EOF
Package: prokop-core
Version: $ipk_version
Architecture: $arch
Maintainer: $maintainer
Section: net
License: GPL-2.0-or-later
Installed-Size: $(stat -c %s "$worker")
Description: $description
EOF
    # shellcheck disable=SC2016 # Positional parameters belong to the child shell.
    local as_root='chown -R 0:0 "$1" && shift && exec "$@"'
    fakeroot sh -c "$as_root" sh "$root" "$ipkg_build" "$root" "$out"
    mv "$root/CONTROL" "$tmp/control-$arch"
    mkdir -p "$root/lib/apk/packages"
    echo "/$binary" >"$root/lib/apk/packages/prokop-core.list"
    unshare -r sh -c "$as_root" sh "$root" \
        "$apk" mkpkg --files "$root" --output "$package" \
        -I "name:prokop-core" -I "version:$apk_version" -I "arch:$arch" \
        -I "description:$description" -I "license:GPL-2.0-or-later" \
        -I "maintainer:$maintainer" -I "origin:prokop" -I "url:https://github.com/Asofwar/prokop"

    mkdir -p "$tmp/ipk-$arch" "$tmp/apk-$arch"
    tar -xOzf "$ipk" ./control.tar.gz | tar -xOzf - ./control >"$tmp/control"
    grep -Fxq "Architecture: $arch" "$tmp/control"
    grep -Fxq "Version: $ipk_version" "$tmp/control"
    grep -Fxq "Package: prokop-core" "$tmp/control"
    tar -xOzf "$ipk" ./data.tar.gz | tar -xzf - -C "$tmp/ipk-$arch"
    "$apk" adbdump "$package" >"$tmp/metadata"
    grep -Fxq "  name: prokop-core" "$tmp/metadata"
    grep -Fxq "  version: $apk_version" "$tmp/metadata"
    grep -Fxq "  arch: $arch" "$tmp/metadata"
    "$apk" extract --allow-untrusted --no-chown --destination "$tmp/apk-$arch" "$package"
    grep -Fxq "/$binary" "$tmp/apk-$arch/lib/apk/packages/prokop-core.list"
    for type in ipk apk; do
        test -x "$tmp/$type-$arch/$binary"
        cmp "$worker" "$tmp/$type-$arch/$binary"
    done
}

x64="$PWD/rust/target/x86_64-unknown-linux-musl/release/prokop-core"
arm="$PWD/rust/target/aarch64-unknown-linux-musl/release/prokop-core"
check_worker "$x64" 'Advanced Micro Devices X86-64'
check_worker "$arm" AArch64
BUILD_DIR="$tmp/build" bash build.sh --common "$version" "$out"
make_companion "$x64" x86_64
make_companion "$arm" aarch64_cortex-a53

# Exercise both extracted backends, without running install hooks or touching /usr.
echo 'socks5://127.0.0.1:1080#Example' >"$tmp/body"
cat >"$tmp/fixture.json" <<'JSON'
{"settings":{"log_level":"error"},"section":[{".name":"example","action":"block","domain":["example.test"]}]}
JSON
mkdir "$tmp/ipk" "$tmp/apk" "$tmp/control-files"
tar -xOzf "$out/prokop_$version.ipk" ./control.tar.gz | tar -xzf - -C "$tmp/control-files"
tar -xOzf "$out/prokop_$version.ipk" ./data.tar.gz | tar -xzf - -C "$tmp/ipk"
"$apk" adbdump "$out/prokop_$version.apk" >"$tmp/apk-info"
"$apk" extract --allow-untrusted --no-chown --destination "$tmp/apk" "$out/prokop_$version.apk"
grep -Fq "prokop-core (= $ipk_version)" "$tmp/control-files/control"
grep -Fq "prokop-core=$apk_version" "$tmp/apk-info"
if grep -En 'ucode|\.uc\b' "$tmp/control-files"/* "$tmp/apk-info"; then
    echo 'Unexpected interpreter dependency or package hook' >&2
    exit 1
fi
for type in ipk apk; do
    root="$tmp/$type"
    lib="$root/usr/lib/prokop"
    worker="$root/$binary"
    test ! -e "$worker"
    if [[ -e $lib || -L $lib ]]; then
        echo "Unexpected legacy directory: $lib" >&2
        exit 1
    fi
    test -z "$(find "$root" -name '*.uc' -print -quit)"
    test "$(stat -c %a "$root/etc/config/prokop")" = 600
    cmp prokop/files/usr/bin/prokop "$root/usr/bin/prokop"
    if grep -En 'ucode|\.uc\b|--supervise|_UC\b' "$root"/etc/init.d/prokop* "$root/usr/bin/prokop"; then
        echo 'Unexpected legacy entry point' >&2
        exit 1
    fi
    for hook in "$root"/etc/init.d/prokop*; do
        test -x "$hook"
        sh -n "$hook"
        grep -Fq 'prokop-core' "$hook"
    done
    install -Dm755 "$tmp/$type-x86_64/$binary" "$worker"
    export PROKOP_LIB="$lib"
    "$worker" cli show_version | grep -Fxq "$version"
    "$worker" router-v1 subscription/parser "$lib" normalize-content-validated "$tmp/body" "$tmp/$type-active"
    test -s "$tmp/$type-active"
    "$worker" router-v1 singbox/generator "$lib" generate-config-fixture \
        "$tmp/fixture.json" "$tmp/$type.json" 127.0.0.1 0 1 '' 1.14.1
    test "$(stat -c %a "$tmp/$type.json")" = 600
    jq -e '.route.rules | length > 0' "$tmp/$type.json" >/dev/null
    bash rust/tests/native.sh "$worker"
done
cmp "$tmp/ipk-active" "$tmp/apk-active"
cmp "$tmp/ipk.json" "$tmp/apk.json"

# A bundle contains exactly one worker. Installing every package from an
# extracted bundle must never try to install the other architecture.
mkdir "$tmp/bundles"
(
    cd "$out"
    for ext in ipk apk; do
        internal=$ipk_version
        if [[ $ext == apk ]]; then internal=$apk_version; fi
        for arch in x86_64 aarch64_cortex-a53; do
            files=("prokop_$version.$ext" "luci-app-prokop_$version.$ext"
                "luci-i18n-prokop-ru_$version.$ext" "prokop-core_${internal}_$arch.$ext")
            sha256sum "${files[@]}" >SHA256SUMS
            tar --owner=0 --group=0 --numeric-owner -czf \
                "$tmp/bundles/prokop-$version-$arch-$ext.tar.gz" SHA256SUMS "${files[@]}"
        done
    done
    sha256sum ./*.ipk ./*.apk >SHA256SUMS
)
# The standalone binary bootstraps a router without a package database entry.
install -m755 "$x64" "$tmp/bundles/prokop-core-$version-x86_64"
install -m755 "$arm" "$tmp/bundles/prokop-core-$version-aarch64_cortex-a53"
sed -e "s/^version=.*/version=$version/" \
    -e "s/@X86_64_SHA256@/$(sha256sum "$x64" | cut -d' ' -f1)/" \
    -e "s/@CORTEX_A53_SHA256@/$(sha256sum "$arm" | cut -d' ' -f1)/" \
    install.sh >"$tmp/bundles/install.sh"
chmod 755 "$tmp/bundles/install.sh"
(cd "$tmp/bundles" && sha256sum prokop-* install.sh >SHA256SUMS)
bash rust/tests/bootstrap.sh "$tmp/bundles" "$version"
mkdir -p "$(dirname "$dest")"
mkdir "$dest"
mkdir "$dest/bundles"
cp "$out"/* "$dest/"
cp "$tmp/bundles"/* "$dest/bundles/"
(cd "$dest" && sha256sum -c SHA256SUMS && cd bundles && sha256sum -c SHA256SUMS)
echo "Verified native packages in $dest"
