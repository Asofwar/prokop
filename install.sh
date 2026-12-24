#!/bin/sh
# The channel installer resolves the stable version on each run. Release
# builds pin both the version and all worker digests in this same script.
set -eu
umask 077
version=
repo=${PROKOP_RELEASE_REPO:-Asofwar/prokop}
case "$repo" in
    */*/*|/*|*/|*[!a-zA-Z0-9/_-]*) echo "Invalid repository" >&2; exit 2 ;;
    */*) ;;
    *) echo "Invalid repository" >&2; exit 2 ;;
esac
channel=${PROKOP_RELEASE_BASE_URL:-}
if [ -z "$version" ] && [ -z "$channel" ] && [ "$repo" = Asofwar/prokop ]; then
    channel=https://asofwar.github.io/prokop
fi
base="https://github.com/$repo/releases/download"
if [ -n "$channel" ]; then
    channel=${channel%/}
    case "$channel" in https://?*) ;; *) echo "HTTPS is required" >&2; exit 2 ;; esac
    export PROKOP_RELEASE_BASE_URL="$channel"
    base="$channel/releases"
fi
arch=$(sed -n "s/^DISTRIB_ARCH='\\([^']*\\)'$/\\1/p" "${PROKOP_OPENWRT_RELEASE:-/etc/openwrt_release}")
case "$arch" in
    ''|*[!a-zA-Z0-9_-]*) echo "Invalid OpenWrt architecture" >&2; exit 2 ;;
    *) hash=@CORE_SHA256@ ;;
esac
work=$(mktemp -d /tmp/prokop-bootstrap.XXXXXX)
trap 'rm -f "$work/core" "$work/sums" "$work/tag"; rmdir "$work"' EXIT
trap 'exit 1' HUP INT TERM
fetch() {
    if command -v curl >/dev/null 2>&1; then
        curl -q -fsSL --proto '=https' --proto-redir '=https' --connect-timeout 10 --max-time 180 -o "$2" "$1"
    else
        wget -T 180 -O "$2" "$1"
    fi
}
if [ -z "$version" ]; then
    if [ -n "$channel" ]; then
        # Refresh only the moving pointer. All files below it are versioned.
        fetch "$channel/LATEST?t=$(date +%s)" "$work/tag"
    else
        fetch "https://github.com/$repo/releases/latest/download/SHA256SUMS" "$work/sums"
        sed -n "s/^[0-9a-f]*  prokop-core-\\([0-9.]*\\)-$arch\$/\\1/p" "$work/sums" >"$work/tag"
    fi
    version=$(awk -F '[.]' '
        NR == 1 && /^3[.](0|[1-9][0-9]*)[.](0|[1-9][0-9]*)$/ && $2 <= 4294967295 && $3 <= 4294967295 { tag = $0 }
        END { if (NR != 1 || !tag) exit 1; print tag }
    ' "$work/tag") || { echo 'Invalid stable Prokop version' >&2; exit 1; }
    if [ -n "$channel" ]; then
        fetch "$base/$version/SHA256SUMS" "$work/sums"
    fi
    hash=$(awk -v n="prokop-core-$version-$arch" '
        $2 == n { if (NF != 2 || seen++) exit 1; print $1 }
    ' "$work/sums") || { echo "Invalid installer manifest for $arch" >&2; exit 1; }
fi
case "$hash" in
    "") echo "No installer for OpenWrt architecture $arch in Prokop $version" >&2; exit 2 ;;
    *[!0-9a-f]*) echo 'Invalid installer digest' >&2; exit 1 ;;
esac
[ "${#hash}" -eq 64 ] || { echo 'Invalid installer digest' >&2; exit 1; }
echo "Prokop $version ($arch)" >&2
fetch "$base/$version/prokop-core-$version-$arch" "$work/core"
printf '%s  %s\n' "$hash" "$work/core" | sha256sum -c - >/dev/null
chmod 700 "$work/core"
"$work/core" install "$@"
