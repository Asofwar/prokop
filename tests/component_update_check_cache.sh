#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REAL_LIB="$ROOT_DIR/rust/src/router"
UPDATES_MODULE=components/updates
WORK_DIR="$(mktemp -d)"

cleanup() {
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

fake_lib="$WORK_DIR/lib"
cache_dir="$WORK_DIR/cache"
job_dir="$WORK_DIR/jobs"
state_file="$job_dir/manual.json"
output_file="$job_dir/manual.out"
timestamp_file="$WORK_DIR/component-update-check.timestamp"
mkdir -p \
  "$fake_lib/core" \
  "$fake_lib/config" \
  "$fake_lib/components" \
  "$fake_lib/service" \
  "$fake_lib/providers/zapret" \
  "$fake_lib/providers/zapret2" \
  "$fake_lib/providers/byedpi" \
  "$job_dir"

export PROKOP_TEST_MODULES="$fake_lib"
cat >"$fake_lib/components/action" <<'SH'
#!/bin/sh
[ "$1" = component-action ] || exit 1
printf '{"success":true,"component":"%s","action":"%s","message":"Update is available","current_version":"1.0.0","latest_version":"1.1.0","release_url":"https://example.com/release","changed":0,"status":"outdated"}\n' "$2" "$3"
SH
printf '#!/bin/sh\nexit 0\n' >"$fake_lib/service/state"
for provider in zapret zapret2 byedpi; do
  printf '#!/bin/sh\nexit 1\n' >"$fake_lib/providers/$provider/runtime"
done
chmod +x "$fake_lib/components/action" "$fake_lib/service/state" "$fake_lib"/providers/*/runtime
updates_worker() {
  mkdir -p "$WORK_DIR/config"
  printf "config settings 'settings'\n option component_update_check_enabled '%s'\n option component_update_check_interval '%s'\n" \
    "${TEST_COMPONENT_UPDATE_CHECK_ENABLED:-1}" "${TEST_COMPONENT_UPDATE_CHECK_INTERVAL:-1d}" >"$WORK_DIR/config/prokop"
  PROKOP_UCI_CONFIG_DIR="$WORK_DIR/config" \
  TEST_COMPONENT_UPDATE_CHECK_ENABLED="${TEST_COMPONENT_UPDATE_CHECK_ENABLED:-1}" \
    TEST_COMPONENT_UPDATE_CHECK_INTERVAL="${TEST_COMPONENT_UPDATE_CHECK_INTERVAL:-1d}" \
    PROKOP_LIB="$fake_lib" \
    PROKOP_COMPONENT_UPDATE_CHECK_CACHE_DIR="$cache_dir" \
    PROKOP_COMPONENT_UPDATE_CHECK_STATE_FILE="$timestamp_file" \
    UPDATES_JOB_DIR="$job_dir" \
    "$PROKOP_RUST_CORE" router-v1 "$UPDATES_MODULE" "$REAL_LIB" "$@"
}

updates_worker component-action-worker "$state_file" "$output_file" zapret check_update
[ -s "$cache_dir/zapret.json" ] ||
  fail "manual checks must be cached while automatic checks are enabled"

manual_cache="$(updates_worker component-update-check-cache)"
node -e '
const value = JSON.parse(process.argv[1]);
if (!value.enabled || value.results.length !== 1 ||
    value.results[0].component !== "zapret" ||
    value.results[0].status !== "outdated" ||
    value.results[0].latest_version !== "1.1.0") process.exit(1);
' "$manual_cache" || fail "cached manual check response is invalid"

rm -rf "$cache_dir"
TEST_COMPONENT_UPDATE_CHECK_ENABLED=0 updates_worker \
  component-action-worker "$state_file" "$output_file" zapret check_update
[ ! -e "$cache_dir/zapret.json" ] ||
  fail "manual checks must not be cached while automatic checks are disabled"

rm -f "$state_file" "$timestamp_file"
updates_worker component-updates-if-due
[ -s "$cache_dir/prokop.json" ] ||
  fail "automatic checks must cache the Prokop result"
[ -s "$timestamp_file" ] ||
  fail "automatic checks must record their last run"

printf 'component update check cache checks passed\n'
