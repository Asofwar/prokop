#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT/rust/src/router"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
export PATH="$WORK/bin:$PATH" TMPDIR="$WORK" PROKOP_RUNTIME_STATE_DIR="$WORK/runtime"
mkdir -p "$WORK/bin" "$PROKOP_RUNTIME_STATE_DIR"

export PROKOP_TEST_MODULES="$WORK/modules" CALLED="$WORK/mktemp"
mkdir -p "$PROKOP_TEST_MODULES/diagnostics"
cat >"$PROKOP_TEST_MODULES/diagnostics/runtime" <<'SH'
#!/bin/sh
[ "$1 $2" = 'clash-api get_proxy_latency' ] || exit 1
printf '{"delay":42}\n'
[ "$3" = alive ] || exit 2
SH
printf '#!/bin/sh\ntouch "$CALLED"\nexit 1\n' >"$WORK/bin/mktemp"
chmod +x "$WORK/bin/mktemp" "$PROKOP_TEST_MODULES/diagnostics/runtime"
probe() { "$PROKOP_RUST_CORE" router-v1 tests/fixtures "$LIB" proxy-latency "$1"; }
[ "$(probe alive)" = '{"delay":42}' ]
if probe bad 2>/dev/null; then echo 'latency accepted a failed response' >&2; exit 1; fi
[ ! -e "$CALLED" ]
echo "priority probe pipe passed"
