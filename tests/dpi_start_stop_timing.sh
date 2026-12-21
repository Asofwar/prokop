#!/usr/bin/env bash
set -euo pipefail

# Start and stop of the DPI providers poll for their processes instead of
# sleeping whole seconds (opt. 11, 12), the bounded `sing-box version` probe
# polls every 0.1 s (opt. 13), and the compressed sing-box is not unpacked to
# answer it (opt. 14). The whole-second sleeps are counted through a `sleep`
# stand-in, not timed, so a loaded machine cannot make the test flaky.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
RUNTIME=providers/byedpi/runtime
WORK_DIR="$(mktemp -d)"

# shellcheck source=tests/helpers/owned_processes.sh
. "$ROOT_DIR/tests/helpers/owned_processes.sh"

groups=()
cleanup() {
  if [ "${#groups[@]}" -gt 0 ]; then
    owned_kill KILL "${groups[@]}" || :
  fi
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

real_sleep="$(command -v sleep)"
mkdir -p "$WORK_DIR/bin"
cat >"$WORK_DIR/bin/sleep" <<SH
#!/bin/sh
printf '%s\n' "\$*" >>"$WORK_DIR/sleeps"
exec "$real_sleep" "\$@"
SH
cat >"$WORK_DIR/bin/logger" <<SH
#!/bin/sh
printf '%s\n' "\$*" >>"$WORK_DIR/log"
SH
chmod +x "$WORK_DIR/bin/sleep" "$WORK_DIR/bin/logger"

# A ciadpi that keeps running, and one that exits at once.
cat >"$WORK_DIR/ciadpi" <<SH
#!/bin/sh
exec "$real_sleep" 30
SH
cat >"$WORK_DIR/ciadpi-dies" <<'SH'
#!/bin/sh
exit 1
SH
chmod +x "$WORK_DIR/ciadpi" "$WORK_DIR/ciadpi-dies"

{
  printf 'prokop.settings=settings\n'
  for rule in r1 r2 r3 r4; do
    printf 'prokop.%s=section\nprokop.%s.action=byedpi\n' "$rule" "$rule"
  done
} >"$WORK_DIR/state"
printf 'prokop.settings=settings\n' >"$WORK_DIR/empty-state"

# run_runtime STATE BIN MODE: the runtime in its own process group, so that
# everything it starts is cleaned up with it.
run_runtime() {
  local rc=0
  : >"$WORK_DIR/sleeps"
  PATH="$WORK_DIR/bin:$PATH" PROKOP_UCI_STATE_FILE="$1" BYEDPI_BIN="$2" \
    BYEDPI_STATE_DIR="$WORK_DIR/byedpi" BYEDPI_SERVICE_INIT="$WORK_DIR/none" \
    PROKOP_LIB="$LIB" POSIXLY_CORRECT=1 \
    setsid "$PROKOP_RUST_CORE" router-v1 "$RUNTIME" "$LIB" "$3" >"$WORK_DIR/out" 2>&1 &
  local pid=$!
  groups+=("$pid")
  wait "$pid" || rc=$?
  return "$rc"
}

whole_second_sleeps() {
  grep -c -x '1' "$WORK_DIR/sleeps" || :
}

# A start used to sleep a whole second per rule. The supervisor's pidfile
# record may still sleep once when it reads /proc too early; that is not
# per rule.
per_rule_sleeps() {
  [ "$(whole_second_sleeps)" -ge "$1" ]
}

# Opt. 11: a stop without rules waits for nothing.
run_runtime "$WORK_DIR/empty-state" "$WORK_DIR/ciadpi" stop-runtime || fail "an empty stop failed"
[ ! -s "$WORK_DIR/sleeps" ] || fail "a stop without rules still sleeps: $(tr '\n' ' ' <"$WORK_DIR/sleeps")"

# Opt. 12: four rules start together, with no whole-second sleep per rule.
run_runtime "$WORK_DIR/state" "$WORK_DIR/ciadpi" start-runtime || {
  cat "$WORK_DIR/out" >&2
  fail "four ByeDPI rules did not start"
}
if per_rule_sleeps 4; then
  fail "the start still sleeps a whole second per rule: $(tr '\n' ' ' <"$WORK_DIR/sleeps")"
fi
for rule in r1 r2 r3 r4; do
  pid="$(head -n 1 "$WORK_DIR/byedpi/child-pid/$rule.pid" 2>/dev/null || :)"
  if [ -z "$pid" ] || ! kill -0 "$pid" 2>/dev/null; then
    fail "ciadpi of rule $rule is not running after the start"
  fi
done
run_runtime "$WORK_DIR/empty-state" "$WORK_DIR/ciadpi" stop-runtime || fail "the stop failed"
[ "$(whole_second_sleeps)" = 0 ] || fail "the stop still sleeps whole seconds: $(tr '\n' ' ' <"$WORK_DIR/sleeps")"

# A ciadpi that exits at once still fails the start (fail closed).
if run_runtime "$WORK_DIR/state" "$WORK_DIR/ciadpi-dies" start-runtime; then
  fail "a start whose ciadpi exits at once succeeded"
fi
grep -q "but ciadpi is not running" "$WORK_DIR/log" || {
  cat "$WORK_DIR/out" "$WORK_DIR/log" >&2
  fail "a ciadpi that exits at once was not named"
}
run_runtime "$WORK_DIR/empty-state" "$WORK_DIR/ciadpi" stop-runtime || :

# The same for zapret, through the shared NFQUEUE runtime.
{
  printf 'prokop.settings=settings\n'
  for rule in z1 z2 z3; do
    printf 'prokop.%s=section\nprokop.%s.action=zapret\n' "$rule" "$rule"
  done
} >"$WORK_DIR/zapret-state"
run_zapret() {
  local rc=0
  : >"$WORK_DIR/sleeps"
  PATH="$WORK_DIR/bin:$PATH" PROKOP_UCI_STATE_FILE="$1" ZAPRET_NFQWS_BIN="$WORK_DIR/ciadpi" \
    ZAPRET_PROVIDER_NFQWS_BIN="$WORK_DIR/ciadpi" ZAPRET_STATE_DIR="$WORK_DIR/zapret" \
    ZAPRET_PID_DIR="$WORK_DIR/zapret/pid" ZAPRET_CHILD_PID_DIR="$WORK_DIR/zapret/child-pid" \
    ZAPRET_LOG_DIR="$WORK_DIR/zapret/log" PROKOP_LIB="$LIB" POSIXLY_CORRECT=1 \
    setsid "$PROKOP_RUST_CORE" router-v1 providers/zapret/runtime "$LIB" "$2" >"$WORK_DIR/out" 2>&1 &
  local pid=$!
  groups+=("$pid")
  wait "$pid" || rc=$?
  return "$rc"
}
run_zapret "$WORK_DIR/empty-state" stop-runtime || fail "an empty zapret stop failed"
[ ! -s "$WORK_DIR/sleeps" ] || fail "a zapret stop without rules still sleeps: $(tr '\n' ' ' <"$WORK_DIR/sleeps")"
run_zapret "$WORK_DIR/zapret-state" start-runtime || {
  cat "$WORK_DIR/out" "$WORK_DIR/log" >&2
  fail "three zapret rules did not start"
}
if per_rule_sleeps 3; then
  fail "the zapret start still sleeps a whole second per rule: $(tr '\n' ' ' <"$WORK_DIR/sleeps")"
fi
[ "$(find "$WORK_DIR/zapret/child-pid" -name '*.pid' | wc -l)" = 3 ] || fail "not every zapret rule started"
run_zapret "$WORK_DIR/empty-state" stop-runtime || fail "the zapret stop failed"

cat >"$WORK_DIR/bin/sing-box" <<'SH'
#!/bin/sh
echo invoked >>"$CALLS"
[ "$1" = version ] || exit 1
if [ "${HANG:-0}" = 1 ]; then exec "$REAL_SLEEP" 30; fi
echo 'sing-box version 1.13.21'
SH
printf '#!/bin/sh\nexit 1\n' >"$WORK_DIR/bin/apk"
cp "$WORK_DIR/bin/apk" "$WORK_DIR/bin/opkg"
chmod +x "$WORK_DIR/bin/"*
export CALLS="$WORK_DIR/calls" REAL_SLEEP="$real_sleep"
probe() {
  PATH="$WORK_DIR/bin:$PATH" "$PROKOP_RUST_CORE" router-v1 tests/fixtures "$LIB" version "$WORK_DIR/variant" "$WORK_DIR/version"
}
start=$SECONDS
[ "$(probe)" = 1.13.21 ] || fail "version not detected"
[ $((SECONDS - start)) -le 1 ] || fail "instant version probe was slow"
start=$SECONDS
[ -z "$(HANG=1 probe)" ] || fail "timed out command gave output"
[ $((SECONDS - start)) -le 10 ] || fail "deadline missed"
printf 'extended-compressed\n' >"$WORK_DIR/variant"
printf '1.12.19\n' >"$WORK_DIR/version"
: >"$CALLS"
[ "$(probe)" = 1.12.19 ] || fail "version marker ignored"
[ ! -s "$CALLS" ] || fail "compressed sing-box was executed"
echo 'DPI provider timing and version probe passed'
