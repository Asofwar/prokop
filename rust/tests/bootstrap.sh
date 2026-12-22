#!/usr/bin/env bash
set -euo pipefail
export ASSETS
ASSETS=$(realpath "${1:?release directory}")
tag=${2:?tag}
targets=$(realpath "$(dirname "$0")/../targets.txt")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
export PROKOP_OPENWRT_RELEASE="$work/os" PATH="$work:$PATH"
cat >curl <<'SH'
#!/bin/sh
set -eu
while [ "$#" -gt 0 ]; do
    case "$1" in -o) shift; dest=$1 ;; https://*) url=$1 ;; esac
    shift
done
echo "$url" >>requests
cp "$ASSETS/${url##*/}" "$dest"
if [ -e corrupt ]; then echo altered >>"$dest"; fi
SH
chmod +x curl
printf "DISTRIB_ARCH='x86_64'\n" >os
printf '#!/bin/sh\necho "arch x86_64 100"\n' >opkg
chmod +x opkg
for ext in ipk apk; do
    if [[ $ext == apk ]]; then
        printf '#!/bin/sh\necho x86_64\n' >apk
        chmod +x apk
    fi
    file="$ASSETS/prokop-$tag-x86_64-$ext.tar.gz"
    sh "$ASSETS/install.sh" --verify-only --bundle "$file" --sha256 "$(sha256sum "$file" | cut -d' ' -f1)"
done
test "$(wc -l <requests)" -eq 2
grep -Fxq "https://github.com/Asofwar/prokop/releases/download/$tag/prokop-core-$tag-x86_64" requests
touch corrupt
if sh "$ASSETS/install.sh" --help >out 2>&1; then echo 'executed corrupt installer' >&2; exit 1; fi
while read -r arch _; do
    printf "DISTRIB_ARCH='%s'\n" "$arch" >os
    name="prokop-core-$tag-$arch"
    grep -Fqx "    $arch) hash=$(sha256sum "$ASSETS/$name" | cut -d' ' -f1) ;;" "$ASSETS/install.sh"
    if sh "$ASSETS/install.sh" --help >out 2>&1; then echo "accepted corrupt $arch" >&2; exit 1; fi
    grep -Fq "sha256sum" out
    grep -Fxq "https://github.com/Asofwar/prokop/releases/download/$tag/$name" requests
done <"$targets"
before=$(wc -l <requests)
printf "DISTRIB_ARCH='unsupported_arch'\n" >os
if sh "$ASSETS/install.sh" --help >out 2>&1; then echo 'accepted unsupported platform' >&2; exit 1; fi
test "$(wc -l <requests)" -eq "$before"
echo 'Verified native bootstrap and both package formats'
