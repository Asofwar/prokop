#!/usr/bin/env bash
# Generic environment variables must not intercept libuci edits.
set -euo pipefail
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export UCI_STATE="$work/unrelated" UCI_LOG="$work/log"
export PROKOP_CONFIG_FILE="$work/prokop" PROKOP_UCI_CONFIG_DIR="$work"
export PROKOP_INTERNAL_CONFIG_TRIGGER_GUARD="$work/guard" PROKOP_RUNTIME_STATE_DIR="$work/run"
mkdir -p "$work/bin" "$work/run"
printf '#!/bin/sh\nexit 0\n' >"$work/bin/logger"
chmod +x "$work/bin/logger"
export PATH="$work/bin:$PATH"
printf "config settings 'settings'\n" >"$work/prokop"
printf '%s\n' 'prokop.settings=settings' 'prokop.settings.yacd_secret_key=unexpected' >"$UCI_STATE"
cp "$UCI_STATE" "$work/before"
unset PROKOP_UCI_STATE_FILE PROKOP_UCI_LOG_FILE
worker() { "$PROKOP_RUST_CORE" router-v1 service/lifecycle /usr/lib/prokop ensure-secret-fixture; }
worker
grep -Eq 'yacd_secret_key .[0-9a-f]{64}.' "$work/prokop"
cmp "$UCI_STATE" "$work/before"
[[ ! -e "$UCI_LOG" ]]
cp "$work/prokop" "$work/live"
export PROKOP_UCI_STATE_FILE="$work/flat" PROKOP_UCI_LOG_FILE="$work/events"
echo 'prokop.settings=settings' >"$work/flat"
worker
grep -Eq '^prokop.settings.yacd_secret_key=[0-9a-f]{64}$' "$work/flat"
grep -Fxq 'commit-option prokop.settings.yacd_secret_key' "$work/events"
cmp "$work/live" "$work/prokop"
cmp "$UCI_STATE" "$work/before"
[[ ! -e "$UCI_LOG" ]]
echo "Isolated UCI access: PASS"
