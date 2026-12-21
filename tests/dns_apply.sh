#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APPLY=dns/apply
LIB="$ROOT_DIR/rust/src/router"
WORK_DIR="$(mktemp -d)"
STATE="$WORK_DIR/uci.state"
LOG="$WORK_DIR/uci.log"
DNSMASQ_LOG="$WORK_DIR/dnsmasq.log"

cleanup() {
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  printf 'UCI state:\n' >&2
  cat "$STATE" >&2 2>/dev/null || true
  printf 'UCI log:\n' >&2
  cat "$LOG" >&2 2>/dev/null || true
  exit 1
}

# The fixture state is read back through core.uci itself, so the test and
# production share one implementation of the state file format (UC-155).

cat >"$WORK_DIR/dnsmasq-init" <<'DNSMASQ'
#!/usr/bin/env bash
set -eo pipefail
printf '%s\n' "$*" >> "${DNSMASQ_LOG:?}"
DNSMASQ
chmod 0755 "$WORK_DIR/dnsmasq-init"

# No message reaches the host's syslog; the runtime record of the lifecycle
# (shutdown_correctly, UC-160) is the test's own.
mkdir -p "$WORK_DIR/bin" "$WORK_DIR/run"
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >>"%s"\n' "$WORK_DIR/syslog" >"$WORK_DIR/bin/logger"
chmod 0755 "$WORK_DIR/bin/logger"
export PATH="$WORK_DIR/bin:$PATH"
export PROKOP_RUNTIME_STATE_DIR="$WORK_DIR/run"

export PROKOP_UCI_STATE_FILE="$STATE"
export PROKOP_UCI_LOG_FILE="$LOG"
export DNSMASQ_LOG
export DNSMASQ_INIT="$WORK_DIR/dnsmasq-init"
export PROKOP_CONFIG_NAME="prokop"
export SB_DNS_INBOUND_ADDRESS="127.0.0.42"


run_restore() {
  : > "$LOG"
  "$PROKOP_RUST_CORE" router-v1 "$APPLY" "$LIB" failsafe-restore
}

uci_get() {
  "$PROKOP_RUST_CORE" router-v1 tests/fixtures "$LIB" uci-get "$1"
}

assert_value() {
  local path="$1"
  local expected="$2"
  local actual

  actual="$(uci_get "$path" 2>/dev/null || true)"
  [ "$actual" = "$expected" ] || fail "$path: expected '$expected', got '$actual'"
}

assert_absent() {
  local path="$1"

  if uci_get "$path" >/dev/null 2>&1; then
    fail "$path: expected option to be absent"
  fi
}

assert_log_contains() {
  local expected="$1"

  grep -Fxq "$expected" "$LOG" || fail "expected log entry '$expected'"
}

assert_log_empty() {
  [ ! -s "$LOG" ] || fail "expected empty log"
}

assert_dnsmasq_restarted() {
  grep -Fxq 'restart' "$DNSMASQ_LOG" || fail "expected dnsmasq restart"
}

cat >"$STATE" <<'EOF_STATE'
dhcp.@dnsmasq[0].server=1.1.1.1 8.8.8.8
dhcp.@dnsmasq[0].noresolv=0
dhcp.@dnsmasq[0].cachesize=150
prokop.settings.shutdown_correctly=1
EOF_STATE

: > "$DNSMASQ_LOG"
: > "$LOG"
"$PROKOP_RUST_CORE" router-v1 "$APPLY" "$LIB" configure force
assert_value 'dhcp.@dnsmasq[0].server' '127.0.0.42'
assert_value 'dhcp.@dnsmasq[0].prokop_server' '1.1.1.1 8.8.8.8'
assert_value 'dhcp.@dnsmasq[0].noresolv' '1'
assert_value 'dhcp.@dnsmasq[0].prokop_noresolv' '0'
assert_value 'dhcp.@dnsmasq[0].cachesize' '0'
assert_value 'dhcp.@dnsmasq[0].prokop_cachesize' '150'
assert_log_contains 'commit dhcp'
assert_dnsmasq_restarted

: > "$DNSMASQ_LOG"
: > "$LOG"
"$PROKOP_RUST_CORE" router-v1 "$APPLY" "$LIB" restore force
assert_value 'dhcp.@dnsmasq[0].server' '1.1.1.1 8.8.8.8'
assert_value 'dhcp.@dnsmasq[0].noresolv' '0'
assert_value 'dhcp.@dnsmasq[0].cachesize' '150'
assert_absent 'dhcp.@dnsmasq[0].prokop_server'
assert_absent 'dhcp.@dnsmasq[0].prokop_noresolv'
assert_absent 'dhcp.@dnsmasq[0].prokop_cachesize'
assert_log_contains 'commit dhcp'
assert_dnsmasq_restarted

cat >"$STATE" <<'EOF_STATE'
dhcp.@dnsmasq[0].server=127.0.0.42
dhcp.@dnsmasq[0].notinterface=br-lan guest
dhcp.@dnsmasq[0].prokop_server=1.1.1.1 8.8.8.8
dhcp.@dnsmasq[0].prokop_notinterface=wan docker
dhcp.@dnsmasq[0].prokop_noresolv=1
dhcp.@dnsmasq[0].prokop_cachesize=0
dhcp.prokop.interface=br-lan guest
prokop.settings.dont_touch_dhcp=1
EOF_STATE

run_restore
assert_value 'dhcp.@dnsmasq[0].server' '1.1.1.1 8.8.8.8'
assert_value 'dhcp.@dnsmasq[0].notinterface' 'wan docker'
assert_value 'dhcp.@dnsmasq[0].noresolv' '1'
assert_value 'dhcp.@dnsmasq[0].cachesize' '0'
assert_absent 'dhcp.@dnsmasq[0].prokop_server'
assert_absent 'dhcp.@dnsmasq[0].prokop_notinterface'
assert_absent 'dhcp.@dnsmasq[0].prokop_noresolv'
assert_absent 'dhcp.@dnsmasq[0].prokop_cachesize'
assert_absent 'dhcp.prokop.interface'
assert_log_contains 'commit dhcp'

cat >"$STATE" <<'EOF_STATE'
dhcp.@dnsmasq[0].server=9.9.9.9
prokop.settings.dont_touch_dhcp=1
EOF_STATE

run_restore
assert_value 'dhcp.@dnsmasq[0].server' '9.9.9.9'
assert_log_empty

cat >"$STATE" <<'EOF_STATE'
dhcp.@dnsmasq[0].server=127.0.0.42
dhcp.@dnsmasq[0].prokop_noresolv=1
dhcp.@dnsmasq[0].prokop_cachesize=0
prokop.settings.dont_touch_dhcp=0
EOF_STATE

run_restore
assert_absent 'dhcp.@dnsmasq[0].server'
assert_value 'dhcp.@dnsmasq[0].noresolv' '1'
assert_value 'dhcp.@dnsmasq[0].cachesize' '0'
assert_absent 'dhcp.@dnsmasq[0].prokop_noresolv'
assert_absent 'dhcp.@dnsmasq[0].prokop_cachesize'
assert_log_contains 'commit dhcp'

# A commit that fails (a full or read-only overlay; the fixture fails it when
# its log cannot be written) fails the operation that asked for it, and
# dnsmasq is not restarted with settings that were not saved (UC-024).
commit_fails() {
  : >"$DNSMASQ_LOG"
  : >"$WORK_DIR/syslog"
  rm -f "$LOG"
  mkdir "$LOG"
  local status=0
  "$PROKOP_RUST_CORE" router-v1 "$APPLY" "$LIB" "$@" || status=$?
  rmdir "$LOG"
  [ "$status" != 0 ] || fail "dns/apply $* reported success although the dhcp commit failed"
  grep -Fxq 'restart' "$DNSMASQ_LOG" && fail "dns/apply $* restarted dnsmasq with settings it could not save"
  grep -q 'Could not save the dnsmasq settings' "$WORK_DIR/syslog" ||
    fail "dns/apply $* did not log the failed dhcp commit"
  return 0
}
cat >"$STATE" <<'EOF_STATE'
dhcp.@dnsmasq[0].server=1.1.1.1
EOF_STATE
commit_fails configure force
cat >"$STATE" <<'EOF_STATE'
dhcp.@dnsmasq[0].server=127.0.0.42
dhcp.@dnsmasq[0].prokop_server=1.1.1.1
dhcp.@dnsmasq[0].noresolv=1
dhcp.@dnsmasq[0].prokop_noresolv=0
EOF_STATE
commit_fails restore force
cat >"$STATE" <<'EOF_STATE'
dhcp.@dnsmasq[0].server=127.0.0.42
dhcp.@dnsmasq[0].prokop_server=1.1.1.1
dhcp.@dnsmasq[0].noresolv=1
dhcp.@dnsmasq[0].prokop_noresolv=0
EOF_STATE
commit_fails failsafe-restore

printf 'DNS apply checks passed\n'
