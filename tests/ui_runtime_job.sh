#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
UI_MODULE=service/ui
PROKOP_FILES="$ROOT_DIR/prokop/files"
WORK_DIR="$(mktemp -d)"

cleanup() {
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

# shellcheck source=tests/helpers/source_checks.sh
source "$ROOT_DIR/tests/helpers/source_checks.sh"

ui_worker() {
  "$PROKOP_RUST_CORE" router-v1 "$UI_MODULE" "$PROKOP_FILES/usr/lib" "$@"
}

# shellcheck source=tests/helpers/wait.sh
source "$ROOT_DIR/tests/helpers/wait.sh"

assert_eq() {
  local expected="$1"
  local actual="$2"
  local label="$3"

  [ "$actual" = "$expected" ] || fail "$label: expected '$expected', got '$actual'"
}

write_state() {
  local name="$1"
  local content="$2"

  printf '%s\n' "$content" >"$WORK_DIR/$name.json"
  printf '%s\n' "$WORK_DIR/$name.json"
}


assert_eq "/tmp/ui/job-1.json" \
  "$(ui_worker job-state-path /tmp/ui job-1)" \
  "valid UI job path"

if ui_worker job-state-path /tmp/ui '../bad' >/dev/null 2>&1; then
  fail "invalid UI job id should be rejected"
fi

ui_worker service-action-valid restart >/dev/null ||
  fail "restart service action should be valid"
if ui_worker service-action-valid invalid >/dev/null 2>&1; then
  fail "invalid service action should be rejected"
fi
assert_eq "1" \
  "$(ui_worker service-action-expected-running start)" \
  "start expects running service"
assert_eq "1" \
  "$(ui_worker service-action-expected-running reload)" \
  "reload expects running service"
assert_eq "0" \
  "$(ui_worker service-action-expected-running stop)" \
  "stop expects stopped service"
if ui_worker service-action-expected-running invalid >/dev/null 2>&1; then
  fail "invalid service action expected state should be rejected"
fi
ui_worker latency-type-valid proxy_list >/dev/null ||
  fail "proxy_list latency type should be valid"
if ui_worker latency-type-valid invalid >/dev/null 2>&1; then
  fail "invalid latency type should be rejected"
fi

latency_action_dir="$WORK_DIR/latency-actions"
mkdir -p "$latency_action_dir"
latency_state="$latency_action_dir/latency-1.json"
printf '%s\n' '{"success":true,"running":true,"kind":"latency","latency_type":"proxy_list","section":"main","tag":"[]","started_at":100}' >"$latency_state"
PROKOP_UI_LATENCY_ACTION_DIR="$latency_action_dir" \
  ui_worker latency-progress-state "$latency_state" 2 5 1 >/dev/null ||
  fail "latency-progress-state should update running latency jobs"
JOB_STATE="$latency_state" node - <<'NODE'
const fs = require("fs");
const value = JSON.parse(fs.readFileSync(process.env.JOB_STATE, "utf8"));
if (!value.progress || value.progress.completed !== 2 || value.progress.total !== 5 || value.progress.failed !== 1) {
  console.error("latency progress state mismatch");
  process.exit(1);
}
NODE

assert_eq "running & enabled" \
  "$(ui_worker service-status-text 1 1)" \
  "running enabled status"
assert_eq "running but disabled" \
  "$(ui_worker service-status-text 1 0)" \
  "running disabled status"
assert_eq "stopped but enabled" \
  "$(ui_worker service-status-text 0 1)" \
  "stopped enabled status"
assert_eq "stopped & disabled" \
  "$(ui_worker service-status-text 0 0)" \
  "stopped disabled status"

running="$(write_state running '{"running":true,"pid":"456","started_at":100}')"
assert_eq "$(printf 'pid\t456\t0')" \
  "$(ui_worker job-refresh-plan "$running" 105 15)" \
  "running UI job within grace"
assert_eq "$(printf 'pid\t456\t1')" \
  "$(ui_worker job-refresh-plan "$running" 120 15)" \
  "running UI job after grace"

invalid_pid="$(write_state invalid-pid '{"running":true,"pid":"","started_at":100}')"
assert_eq "skip" \
  "$(ui_worker job-refresh-plan "$invalid_pid" 105 15)" \
  "invalid UI pid within grace"
assert_eq "stale" \
  "$(ui_worker job-refresh-plan "$invalid_pid" 120 15)" \
  "invalid UI pid after grace"

finished="$(write_state finished '{"running":false,"pid":"456","started_at":100}')"
assert_eq "skip" \
  "$(ui_worker job-refresh-plan "$finished" 120 15)" \
  "finished UI job refresh"

stale_json="$(ui_worker stale-action-state "$invalid_pid" "worker exited" 200)"
JSON_VALUE="$stale_json" node - <<'NODE'
const value = JSON.parse(process.env.JSON_VALUE);
if (value.running !== false || value.success !== false || value.message !== "worker exited") {
  console.error("UI stale state shape mismatch");
  process.exit(1);
}
NODE

acked="$(write_state acked '{"running":false,"acked_at":100}')"
ui_worker action-ack-expired "$acked" 200 90 >/dev/null ||
  fail "acked state should be expired"
if ui_worker action-ack-expired "$acked" 150 90 >/dev/null 2>&1; then
  fail "acked state should not expire before TTL"
fi

bad_ack="$(write_state bad-ack '{"running":false,"acked_at":"invalid"}')"
if ui_worker action-ack-expired "$bad_ack" 200 90 >/dev/null 2>&1; then
  fail "invalid ack timestamp should not expire"
fi

cleanup_dir="$WORK_DIR/cleanup-actions"
mkdir -p "$cleanup_dir"
printf '%s\n' '{"running":false,"acked_at":1}' >"$cleanup_dir/done.json"
printf 'stdout\n' >"$cleanup_dir/done.out"
printf '{}\n' >"$cleanup_dir/done.out.json"
ui_worker cleanup-action-dir-fixture "$cleanup_dir"
[ ! -e "$cleanup_dir/done.json" ] ||
  fail "expired acknowledged action state should be cleaned"
[ ! -e "$cleanup_dir/done.out" ] ||
  fail "expired acknowledged action stdout sidecar should be cleaned"
[ ! -e "$cleanup_dir/done.out.json" ] ||
  fail "expired acknowledged action JSON sidecar should be cleaned"

old_state="$cleanup_dir/old.json"
printf '%s\n' '{"running":false}' >"$old_state"
touch -d '2 hours ago' "$old_state"
PROKOP_UI_ACTION_FINISHED_TTL_MINUTES=60 ui_worker cleanup-action-dir-fixture "$cleanup_dir"
[ ! -e "$old_state" ] ||
  fail "old finished action state should be cleaned without find"

export PROKOP_UI_STATE_DIR="$WORK_DIR/ui-state"
export PROKOP_UI_SERVICE_ACTION_DIR="$PROKOP_UI_STATE_DIR/service-actions"
export PROKOP_UI_SERVICE_ACTION_LOCK_DIR="$PROKOP_UI_STATE_DIR/service-actions.lock"
export PROKOP_UI_LATENCY_ACTION_DIR="$PROKOP_UI_STATE_DIR/latency-actions"
export PROKOP_UI_COMPONENT_ACTION_DIR="$PROKOP_UI_STATE_DIR/component-actions"
export PROKOP_UI_SUBSCRIPTION_ACTION_DIR="$PROKOP_UI_STATE_DIR/subscription-actions"

export PROKOP_LATENCY_TEST_LOCK_DIR="$WORK_DIR/latency.lock"
mkdir -p "$PROKOP_LATENCY_TEST_LOCK_DIR"
printf '%s\n' "$$" >"$PROKOP_LATENCY_TEST_LOCK_DIR/pid"
if ui_worker latency-test-async proxy main test 5000 >"$WORK_DIR/busy.json"; then
  fail "latency check must reject a live lock owner"
fi
grep -Fq 'Another latency test is already running' "$WORK_DIR/busy.json" ||
  fail "latency busy error must be explicit"
printf '%s\n' 99999999 >"$PROKOP_LATENCY_TEST_LOCK_DIR/pid"
# Exercise stale-owner recovery before starting the asynchronous worker.
"$PROKOP_RUST_CORE" router-v1 "service/state" "$PROKOP_FILES/usr/lib" \
  acquire-runtime-dir-lock "$PROKOP_LATENCY_TEST_LOCK_DIR" "$$" ||
  fail "dead latency owner must be recoverable"
"$PROKOP_RUST_CORE" router-v1 "service/state" "$PROKOP_FILES/usr/lib" \
  release-runtime-dir-lock "$PROKOP_LATENCY_TEST_LOCK_DIR"
mkdir -p "$PROKOP_LATENCY_TEST_LOCK_DIR"
printf '%s\n' 99999999 >"$PROKOP_LATENCY_TEST_LOCK_DIR/pid"
latency_start="$(
  PROKOP_BIN=/bin/true \
  PROKOP_LIB="$PROKOP_FILES/usr/lib" \
    ui_worker latency-test-async proxy_list main '["proxy-a","proxy-b"]' 5000
)"
latency_job_id="$(printf '%s' "$latency_start" | sed -n 's/.*"job_id"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')"
[ -n "$latency_job_id" ] || fail "latency-test-async should return a job id"
latency_async_state="$PROKOP_UI_LATENCY_ACTION_DIR/$latency_job_id.json"
[ -f "$latency_async_state" ] || fail "latency-test-async should create a state file"
JOB_STATE="$latency_async_state" node - <<'NODE'
const fs = require("fs");
const value = JSON.parse(fs.readFileSync(process.env.JOB_STATE, "utf8"));
if (!value.progress || value.progress.completed !== 0 || value.progress.total !== 2 || value.progress.failed !== 0) {
  console.error("initial latency progress state mismatch");
  process.exit(1);
}
NODE

job_id="$(ui_worker service-action-begin-if-idle reload test)"
[ -n "$job_id" ] || fail "service-action-begin-if-idle should create a job"
service_state="$PROKOP_UI_SERVICE_ACTION_DIR/$job_id.json"
[ -f "$service_state" ] || fail "service action state file should be created"
assert_eq "reload" \
  "$(ui_worker active-service-action)" \
  "active-service-action should use the default service action dir"

if ui_worker service-action-begin-if-idle restart test >/dev/null 2>&1; then
  fail "second service action should be rejected while first is running"
fi

ui_worker service-action-update-pid "$job_id" "$$" >/dev/null ||
  fail "service-action-update-pid should update running job"

PROKOP_UI_SERVICE_ACTION_TIMEOUT_SECONDS=1 \
PROKOP_UI_SERVICE_ACTION_SETTLE_SECONDS=0 \
PROKOP_SERVICE_INIT=/bin/true \
PROKOP_BIN=/bin/true \
PROKOP_LIB="$PROKOP_FILES/usr/lib" \
  ui_worker service-action-finish-after-command reload "$job_id" 0 >/dev/null ||
  fail "service-action-finish-after-command should spawn waiter without Rust declaration-order failure"

service_action_settled() { ! grep -q '"running"[[:space:]]*:[[:space:]]*true' "$service_state"; }
wait_until 30 service_action_settled ||
  fail "service-action-finish-after-command waiter should finish the running service action"

ui_worker service-action-finish "$job_id" true 'done' 0 >/dev/null ||
  fail "service-action-finish should finish running job"

JOB_STATE="$service_state" node - <<'NODE'
const fs = require("fs");
const value = JSON.parse(fs.readFileSync(process.env.JOB_STATE, "utf8"));
if (value.running !== false || value.success !== true || value.message !== "done" || value.exit_code !== 0) {
  console.error("finished service action state mismatch");
  process.exit(1);
}
NODE

component_job="$PROKOP_UI_COMPONENT_ACTION_DIR/component-1.json"
mkdir -p "$PROKOP_UI_COMPONENT_ACTION_DIR"
printf '%s\n' '{"running":true,"component":"sing_box","started_at":100}' >"$component_job"
ui_worker component-action-running-for sing_box >/dev/null ||
  fail "component-action-running-for should detect running sing-box component action"
if ui_worker component-action-running-for zapret >/dev/null 2>&1; then
  fail "component-action-running-for should ignore other components"
fi

ui_worker action-ack service "$job_id" >/dev/null ||
  fail "action-ack should acknowledge finished service action"

printf 'UI runtime job checks passed\n'
