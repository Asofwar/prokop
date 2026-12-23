#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
version="${1:-}"
artifacts="${2:-$root/filtered-bin/release}"
output="${3:-$root/filtered-bin/hosting}"
base="${PROKOP_RELEASE_BASE_URL:-https://asofwar.github.io/prokop}"
[[ $base == https://?* && $version =~ ^3\.[0-9]+\.[0-9]+$ ]] || exit 2

mkdir -p "$output"
stage=$(mktemp -d "$output/.channel.XXXXXX")
trap 'rm -rf "$stage"' EXIT
"${PYTHON_BIN:-python3}" "$root/ops/hosting/build-release-catalog.py" \
    "$version" "$artifacts" "$stage/prokop/updates/releases.json" \
    --copy-to "$stage/prokop/releases/$version" --base-url "$base"

cp "$stage/prokop/releases/$version/install.sh" "$stage/prokop/install.sh"
printf '%s\n' "$version" >"$stage/prokop/LATEST"
archive="prokop-timeweb-$version.tar.gz"
tar -C "$stage" -czf "$stage/$archive" prokop
mv -T "$stage/prokop" "$output/prokop"
mv -T "$stage/$archive" "$output/$archive"
printf 'Static hosting bundle for %s at %s\n' "$base" "$output/$archive"
