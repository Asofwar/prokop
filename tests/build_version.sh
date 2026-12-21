#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
export PATH="$WORK/bin:$PATH" TMPDIR="$WORK" PROKOP_RUNTIME_STATE_DIR="$WORK/runtime"
mkdir -p "$WORK/bin" "$PROKOP_RUNTIME_STATE_DIR"

build="$ROOT/build.sh"
tag="$(cat "$ROOT/RELEASE_VERSION")"
grep -Fqx "version = \"$tag\"" "$ROOT/rust/Cargo.toml"
grep -Fxq "version=$tag" "$ROOT/install.sh"
# Check the tag before reading binaries or contacting package servers.
mkdir "$WORK/rust"
cp "$ROOT"/rust/{Cargo.toml,versions.sh,package.sh} "$WORK/rust/"
cp "$ROOT"/{RELEASE_VERSION,install.sh} "$WORK/"
for name in RELEASE_VERSION install.sh; do
  printf 'version=3.4.99\n' >"$WORK/$name"
  rc=0
  bash "$WORK/rust/package.sh" "$tag" >"$WORK/log" 2>&1 || rc=$?
  if [[ $rc != 2 ]] || ! grep -Fq "Mismatched $name" "$WORK/log"; then
    echo "inconsistent $name accepted or checked too late" >&2
    exit 1
  fi
  cp "$ROOT/$name" "$WORK/"
done
for version in "$tag" 3.0.0 3.1.9 3.1.0-dev.3 3.3.0-dev.4294967295; do
  [ "$(bash "$build" --check-version "$version")" = "$version" ]
done
for version in 2.37.0 3.0.0-7 3.0.0-dev.0 3.0.0-dev.01 3.3.0-dev.4294967296 \
  3.3.0-dev.1suffix 3.0.0-rc1 3.0 3.01.9 3.0.0.1 '3.0.0/..'; do
  if bash "$build" --check-version "$version"; then
    echo "invalid version $version was accepted" >&2
    exit 1
  fi
done
mkdir "$WORK/out"
printf 'keep\n' >"$WORK/out/old.ipk"
if bash "$build" "$tag" "$WORK/out" 2>"$WORK/error"; then exit 1; fi
grep -q 'new output directory' "$WORK/error"
grep -Fxq keep "$WORK/out/old.ipk"
echo 'release and preview versions passed'
