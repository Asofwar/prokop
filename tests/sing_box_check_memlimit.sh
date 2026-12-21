#!/usr/bin/env bash
set -euo pipefail
# B1: `sing-box check` runs with a soft Go heap limit and an eager GC, so the
# check of a candidate config does not push a small router into the OOM
# killer while the working sing-box still runs.
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }
mkdir -p "$WORK/bin"
cat >"$WORK/bin/sing-box" <<SH
#!/bin/sh
printf '%s|%s|%s\n' "\$GOMEMLIMIT" "\$GOGC" "\$*" >"$WORK/seen"
SH
chmod +x "$WORK/bin/sing-box"

PATH="$WORK/bin:$PATH" "$PROKOP_RUST_CORE" router-v1 singbox/runtime "$LIB" check-config-fixture "/tmp/x y.json" "$WORK/check" || fail "the check did not run"
[ "$(cat "$WORK/seen")" = '32MiB|25|-c /tmp/x y.json check' ] || fail "check environment: $(cat "$WORK/seen")"
PATH="$WORK/bin:$PATH" PROKOP_SING_BOX_CHECK_GOMEMLIMIT=18MiB PROKOP_SING_BOX_CHECK_GOGC=22 \
  "$PROKOP_RUST_CORE" router-v1 singbox/runtime "$LIB" check-config-fixture "/tmp/a.json" "$WORK/check" || fail "custom limit"
[ "$(cat "$WORK/seen")" = '18MiB|22|-c /tmp/a.json check' ] || fail "custom GC ignored"
echo "sing-box check limits: OK"
