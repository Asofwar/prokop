#!/usr/bin/env bash
# Saving one small state file must not flush every attached drive.
set -euo pipefail
repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
work="$(mktemp -d)"
trap 'test ! -e "$TRIGGER" || echo "observed global sync"' ERR
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin"
cat >"$work/bin/sync" <<'SH'
#!/bin/sh
echo sync >"$TRIGGER"
exit 1
SH
chmod +x "$work/bin/sync"
export PATH="$work/bin:$PATH" TRIGGER="$work/global-sync"
export PROKOP_AUTOTUNE_STATE_FILE="$work/settings/state.json" PROKOP_AUTOTUNE_STATE_DIR="$work/run"
printf '%s\n' '{"id":"main","result":{"status":"selected","selected":"fake"}}' >"$work/input"
"$PROKOP_RUST_CORE" router-v1 tests/fixtures "$repo/rust/src/router" autotune-state record "$work/input" >/dev/null
test ! -e "$TRIGGER"
grep -q '"main"' "$PROKOP_AUTOTUNE_STATE_FILE"
echo "durable state uses local flushes"
