#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PROKOP_LIB="$ROOT_DIR/rust/src/router"
BYEDPI_RUNTIME_MODULE=providers/byedpi/runtime
WORK_DIR="$(mktemp -d)"

cleanup() {
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

cat >"$WORK_DIR/apk" <<'SH'
#!/usr/bin/env sh
set -eu

case "$*" in
  "info -e byedpi") exit 0 ;;
  "list --installed byedpi")
    printf '<byedpi> byedpi-0.17.3-r1 aarch64_cortex-a53 {feeds/base/byedpi} [installed]\n'
    ;;
  "list --installed --manifest byedpi"|"info -v byedpi")
    printf 'byedpi: Local SOCKS proxy server to bypass DPI (Deep Packet Inspection)\n'
    ;;
  *) exit 1 ;;
esac
SH
chmod +x "$WORK_DIR/apk"

version="$(PATH="$WORK_DIR:$PATH" "$PROKOP_RUST_CORE" router-v1 "$BYEDPI_RUNTIME_MODULE" "$PROKOP_LIB" package-version)"
[ "$version" = "0.17.3-r1" ] ||
  fail "ByeDPI APK version was parsed as '$version'"

BYEDPI_BIN="$ROOT_DIR/tests/missing-ciadpi" \
  "$PROKOP_RUST_CORE" router-v1 "$BYEDPI_RUNTIME_MODULE" "$PROKOP_LIB" check |
  node -e '
const fs = require("fs");
const value = JSON.parse(fs.readFileSync(0, "utf8"));
if (value.byedpi_installed !== false || value.byedpi_package_installed !== false) {
  console.error("unexpected ByeDPI check JSON");
  process.exit(1);
}
'

printf 'ByeDPI runtime ownership checks passed\n'
