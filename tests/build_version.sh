#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BUILD="$ROOT_DIR/build.sh"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

[ "$(bash "$BUILD" --check-version 1.3.9)" = "1.3.9" ] ||
  fail "plain release version was rejected"

# x.y.z-N was accepted here but refused by the updater, the installer and the
# release catalog (UPD-8): a package that could never be installed.
for version in 1.3.9-7 1.3.9-qa.urltest 1.3.9-rc1 1.3.9- 1.3 1.3.9.1; do
  if bash "$BUILD" --check-version "$version" >"/dev/null" 2>"$WORK_DIR/error"; then
    fail "invalid version '$version' was accepted"
  fi
  grep -Fq 'in the form x.y.z' "$WORK_DIR/error" || {
    fail "invalid version '$version' did not receive the early validation error"
  }
done

# Preview builds must never clean a previous (potentially stable) output.
mkdir "$WORK_DIR/stable"
echo "keep" >"$WORK_DIR/stable/prokop_2.37.0.ipk"
for version in 3.0.0 3.0.0-dev.0 3.0.0-dev.01 3.0.0-dev.3suffix; do
  if bash "$BUILD" --dev "$version" "$WORK_DIR/stable" >/dev/null 2>"$WORK_DIR/error"; then
    fail "invalid preview version '$version' was accepted"
  fi
  grep -Fq 'Expected preview version' "$WORK_DIR/error" || fail "late preview validation"
done
if bash "$BUILD" --dev 3.0.0-dev.3 "$WORK_DIR/stable" >/dev/null 2>"$WORK_DIR/error"; then
  fail "existing preview destination accepted"
fi
grep -Fq 'new output directory' "$WORK_DIR/error" || fail "preview reached the SDK setup"
grep -Fxq keep "$WORK_DIR/stable/prokop_2.37.0.ipk" || fail "stable output lost"

printf 'build version checks passed\n'
