#!/usr/bin/env bash
# Publish complete stable bundles. Optional per-architecture feeds are
# independently signed and are never added to routers by the installer.
set -euo pipefail
[[ $# == 2 && $2 =~ ^3\.[0-9]+\.[0-9]+$ ]] || {
    echo "Usage: $0 BUNDLE_DIR 3.x.y" >&2
    exit 2
}
src=$1 version=$2
root="${MIRROR_ROOT:-/srv/mirror/public/forkop}"
key="${PROKOP_APK_PRIVATE_KEY:-/srv/mirror/keys/forkop-apk.pem}"
apk="${APK_BIN:-/root/.cache/prokop/openwrt-sdk/extracted/apk/staging_dir/host/bin/apk}"
here=$(cd "$(dirname "$0")" && pwd)
catalog="${PROKOP_CATALOG_TOOL:-$here/../hosting/build-release-catalog.py}"
if [[ ! -f $catalog && -z ${PROKOP_CATALOG_TOOL:-} ]]; then
    catalog=/usr/local/lib/prokop/build-release-catalog.py
fi
mkdir -p "$root/releases" "$root/updates"
exec 8>"$root/.publish.lock"
flock -x 8
stage=$(mktemp -d "$root/.publish.XXXXXX")
trap 'rm -rf "$stage"' EXIT

args=(--offline --copy-to "$stage/files" --local-releases "$root/releases")
if [[ ${PROKOP_STATIC_ONLY:-0} != 1 ]]; then
    mkdir "$stage/feed"
    args+=(--unpack "$stage/feed")
fi
python3 -B "$catalog" "$version" "$src" "$stage/updates/releases.json" "${args[@]}"

if [[ -d $stage/feed ]]; then
    [[ -x $apk ]] || { echo "Missing OpenWrt apk tool" >&2; exit 1; }
    if [[ ! -s $key ]]; then
        mkdir -p "$(dirname "$key")"
        (umask 077; openssl ecparam -name prime256v1 -genkey -noout -out "$key")
    fi
    openssl pkey -in "$key" -pubout -out "$stage/forkop-apk.pem"
    for target in "$stage/feed"/*; do
        [[ -d $target && ! -L $target ]] || exit 1
        arch=${target##*/}
        (
            cd "$stage/feed/$arch"
            "$apk" mkndx --allow-untrusted --sign-key "$key" \
                --description "Prokop $version $arch" --output packages.adb ./*.apk
            "$apk" verify --keys-dir "$stage" packages.adb
            sha256sum ./*.apk ./*.ipk packages.adb >SHA256SUMS
        )
    done
fi

# Never modify an exported archive in place. Refuse a second build under
# the same tag if any of its files differ.
publish_once() {
    local path
    if [[ -e $2 ]]; then
        for path in "$1"/*; do
            if [[ -d $path ]]; then
                (cd "$2/${path##*/}" && sha256sum --quiet -c SHA256SUMS)
                for pkg in "$path"/*.apk "$path"/*.ipk; do
                    cmp "$pkg" "$2/${path##*/}/${pkg##*/}"
                done
                "$apk" verify --keys-dir "$stage" "$2/${path##*/}/packages.adb"
            else
                cmp "$path" "$2/${path##*/}"
            fi
        done
    else
        mv -T "$1" "$2"
    fi
}
publish_once "$stage/files" "$root/releases/$version"
if [[ -d $stage/feed ]]; then
    mkdir -p "$root/mirror/releases"
    publish_once "$stage/feed" "$root/mirror/releases/$version"
    mv -T "$stage/forkop-apk.pem" "$root/forkop-apk.pem"
    ln -s "releases/$version" "$stage/current"
    mv -Tf "$stage/current" "$root/mirror/current"
    printf '%s\n' "$version" >"$stage/MIRROR_LATEST"
    mv -T "$stage/MIRROR_LATEST" "$root/MIRROR_LATEST"
fi

cp "$root/releases/$version/install.sh" "$stage/install.sh"
ln -s "releases/$version" "$stage/latest"
printf '%s\n' "$version" >"$stage/LATEST"
for name in latest updates/releases.json updates/latest.json install.sh LATEST; do
    mv -Tf "$stage/$name" "$root/$name"
done
echo "Published Prokop $version"
