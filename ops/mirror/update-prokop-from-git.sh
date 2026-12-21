#!/usr/bin/env bash
set -euo pipefail

GITHUB_REPOSITORY="${PROKOP_GITHUB_REPOSITORY:-Asofwar/prokop}"
MIRROR_ROOT="${MIRROR_ROOT:-/srv/mirror/public/forkop}"
BUILD_ROOT="${PROKOP_BUILD_ROOT:-/srv/mirror/build/automatic}"
LOCK_FILE="${PROKOP_BUILD_LOCK_FILE:-/run/lock/prokop-git-build.lock}"
PUBLISH_COMMAND="${PROKOP_PUBLISH_COMMAND:-/usr/local/sbin/publish-prokop-feed}"

exec 9>"$LOCK_FILE"
flock -n 9 || {
    echo "Prokop Git release build is already running" >&2
    exit 0
}

release_json="$(curl -fsSL --retry 3 \
    "https://api.github.com/repos/$GITHUB_REPOSITORY/releases/latest")"
tag="$(jq -r '.tag_name // empty' <<< "$release_json")"
version="$tag"

[[ "$version" =~ ^3\.[0-9]+\.[0-9]+$ ]] || {
    echo "Latest GitHub release tag is not a stable 3.x.y version: $tag" >&2
    exit 1
}

current="$(cat "$MIRROR_ROOT/MIRROR_LATEST" 2>/dev/null || true)"
if [[ "$current" == "$version" ]]; then
    echo "Prokop mirror is already current at $version"
    exit 0
fi

mkdir -p "$BUILD_ROOT"
source_dir="$(mktemp -d "$BUILD_ROOT/source.XXXXXX")"
output_dir="$source_dir/rust/target/openwrt-$version"
cleanup() {
    rm -rf "$source_dir"
}
trap cleanup EXIT

git clone --depth 1 --branch "$tag" \
    "https://github.com/$GITHUB_REPOSITORY.git" "$source_dir"

# Keep the optional dependency mirror setting, while Prokop itself follows
# releases from the repository being built (the fork by default), never from
# another one's releases.
grep -Fq 'PROKOP_MIRROR_BASE_URL' "$source_dir/rust/src/router/schema/defaults.rs"
grep -Fq "\"$GITHUB_REPOSITORY\"" "$source_dir/rust/src/router/schema/defaults.rs" || {
    echo "Prokop $tag does not follow releases of $GITHUB_REPOSITORY" >&2
    exit 1
}

(
    cd "$source_dir/rust"
    export CARGO_TARGET_DIR="$PWD/target"
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
    export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
    bash prepare-uci.sh
    cargo build --release --locked --target x86_64-unknown-linux-musl --target aarch64-unknown-linux-musl
)
bash "$source_dir/build.sh" "$version" "$output_dir"
PROKOP_CATALOG_TOOL="$source_dir/ops/hosting/build-release-catalog.py" MIRROR_ROOT="$MIRROR_ROOT" \
    "$PUBLISH_COMMAND" "$output_dir/bundles" "$version"

echo "Prokop GitHub release $version was built, verified, and published"
