#!/bin/sh
# First boot on a router without Prokop. The release build embeds the
# SHA-256 of each standalone installer. Rust owns all installation decisions.
set -eu
umask 077
version=3.0.0-dev.8
repo=${PROKOP_RELEASE_REPO:-Asofwar/prokop}
case "$repo" in */*/*|/*|*/|*..*|*[!a-zA-Z0-9/_-]*) echo "Invalid repository" >&2; exit 2 ;; esac
base="https://github.com/$repo/releases/download/$version"
if [ -n "${PROKOP_RELEASE_BASE_URL:-}" ]; then
    base="${PROKOP_RELEASE_BASE_URL%/}/releases/$version"
fi
case "$base" in https://?*) ;; *) echo "HTTPS is required" >&2; exit 2 ;; esac
arch=$(sed -n "s/^DISTRIB_ARCH='\\([^']*\\)'$/\\1/p" "${PROKOP_OPENWRT_RELEASE:-/etc/openwrt_release}")
case "$arch" in
    x86_64) hash=@X86_64_SHA256@ ;;
    aarch64_cortex-a53) hash=@CORTEX_A53_SHA256@ ;;
    *) echo "Unsupported OpenWrt architecture: $arch" >&2; exit 2 ;;
esac
name="prokop-core-$version-$arch"
work=$(mktemp -d /tmp/prokop-bootstrap.XXXXXX)
trap 'rm -f "$work/core" "$work/sums"; rmdir "$work"' EXIT
trap 'exit 1' HUP INT TERM
fetch() {
    if command -v curl >/dev/null 2>&1; then
        curl -q -fsSL --proto '=https' --proto-redir '=https' --connect-timeout 10 --max-time 180 -o "$2" "$base/$1"
    else
        wget -q -T 180 -O "$2" "$base/$1"
    fi
}
# A raw checkout has no machine binaries. Use the same tag's manifest.
case "$hash" in
    @*) fetch SHA256SUMS "$work/sums"
        hash=$(awk -v n="$name" '$2 == n {print $1}' "$work/sums") ;;
esac
case "$hash" in *[!0-9a-f]*|"") echo 'Missing installer digest' >&2; exit 1 ;; esac
[ "${#hash}" -eq 64 ] || exit 1
fetch "$name" "$work/core"
printf '%s  %s\n' "$hash" "$work/core" | sha256sum -c - >/dev/null
chmod 700 "$work/core"
"$work/core" install "$@"
