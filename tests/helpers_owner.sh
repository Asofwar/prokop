#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROKOP_LIB="$ROOT_DIR/rust/src/router"
PACKAGES_MODULE=core/packages
SINGBOX_RUNTIME_MODULE=singbox/runtime
WORK_DIR="$(mktemp -d)"

cleanup() {
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}


if "$PROKOP_RUST_CORE" router-v1 "$PACKAGES_MODULE" "$PROKOP_LIB" installed prokop-definitely-missing >/dev/null 2>&1; then
  fail "missing package must not be reported installed"
fi

version="$(printf 'sing-box version 1.12.4-extended\nEnvironment: test\n' |
  "$PROKOP_RUST_CORE" router-v1 "$SINGBOX_RUNTIME_MODULE" "$PROKOP_LIB" version-from-output)"
[ "$version" = "1.12.4-extended" ] ||
  fail "singbox/runtime version-from-output changed"

"$PROKOP_RUST_CORE" router-v1 "$SINGBOX_RUNTIME_MODULE" "$PROKOP_LIB" is-extended "1.12.4-extended" >/dev/null ||
  fail "extended sing-box version should be detected"
if "$PROKOP_RUST_CORE" router-v1 "$SINGBOX_RUNTIME_MODULE" "$PROKOP_LIB" is-extended "1.12.4" >/dev/null 2>&1; then
  fail "stable sing-box version must not be detected as extended"
fi
"$PROKOP_RUST_CORE" router-v1 "$SINGBOX_RUNTIME_MODULE" "$PROKOP_LIB" supports-tailscale "" "$(printf 'Tags: with_quic,with_tailscale\n')" >/dev/null ||
  fail "with_tailscale build tag should be detected"

SB_VERSION_STATE_FILE="$WORK_DIR/version" \
  "$PROKOP_RUST_CORE" router-v1 "$SINGBOX_RUNTIME_MODULE" "$PROKOP_LIB" write-version-state 1.2.3 >/dev/null ||
  fail "version state write failed"
[ "$(SB_VERSION_STATE_FILE="$WORK_DIR/version" "$PROKOP_RUST_CORE" router-v1 "$SINGBOX_RUNTIME_MODULE" "$PROKOP_LIB" read-version-state)" = "1.2.3" ] ||
  fail "version state read failed"
SB_VERSION_STATE_FILE="$WORK_DIR/version" \
  "$PROKOP_RUST_CORE" router-v1 "$SINGBOX_RUNTIME_MODULE" "$PROKOP_LIB" restore-version-state "" >/dev/null ||
  fail "version state restore-clear failed"
[ ! -e "$WORK_DIR/version" ] ||
  fail "empty version state restore must clear the state file"

SB_VARIANT_STATE_FILE="$WORK_DIR/variant" \
  "$PROKOP_RUST_CORE" router-v1 "$SINGBOX_RUNTIME_MODULE" "$PROKOP_LIB" write-variant-marker extended-compressed >/dev/null ||
  fail "variant marker write failed"
SB_VARIANT_STATE_FILE="$WORK_DIR/variant" \
  "$PROKOP_RUST_CORE" router-v1 "$SINGBOX_RUNTIME_MODULE" "$PROKOP_LIB" marker-is extended-compressed >/dev/null ||
  fail "variant marker check failed"
[ "$(SB_VARIANT_STATE_FILE="$WORK_DIR/variant" "$PROKOP_RUST_CORE" router-v1 "$SINGBOX_RUNTIME_MODULE" "$PROKOP_LIB" read-variant-marker)" = "extended-compressed" ] ||
  fail "variant marker read failed"
SB_VARIANT_STATE_FILE="$WORK_DIR/variant" \
  "$PROKOP_RUST_CORE" router-v1 "$SINGBOX_RUNTIME_MODULE" "$PROKOP_LIB" restore-variant-marker "" >/dev/null ||
  fail "variant marker restore-clear failed"
[ ! -e "$WORK_DIR/variant" ] ||
  fail "empty variant marker restore must clear the marker file"

printf 'helpers ownership checks passed\n'
