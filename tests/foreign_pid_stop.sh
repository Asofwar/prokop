#!/bin/sh
set -eu

ROOT_DIR="$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)"
# shellcheck source=tests/helpers/owned_processes.sh
. "$ROOT_DIR/tests/helpers/owned_processes.sh"
LIB_DIR="$ROOT_DIR/rust/src/router"
STATE_DIR="$(mktemp -d)"
sleep 300 &
foreign_pid=$!
cleanup() {
    owned_kill TERM "$foreign_pid" || true
    rm -rf "$STATE_DIR"
}
trap cleanup EXIT HUP INT TERM

export PROKOP_LIB="$LIB_DIR"
export PROKOP_RUNTIME_STATE_DIR="$STATE_DIR"
export PROKOP_DNS_FAILOVER_PID_FILE="$STATE_DIR/dns.pid"
export PROKOP_PRIORITY_PID_FILE="$STATE_DIR/priority.pid"
export BYEDPI_STATE_DIR="$STATE_DIR/byedpi"
export BYEDPI_PID_DIR="$BYEDPI_STATE_DIR/pid"
export BYEDPI_CHILD_PID_DIR="$BYEDPI_STATE_DIR/child-pid"
export BYEDPI_LOG_DIR="$BYEDPI_STATE_DIR/log"
export ZAPRET2_STATE_DIR="$STATE_DIR/zapret2"
export ZAPRET2_PID_DIR="$ZAPRET2_STATE_DIR/pid"
export ZAPRET2_CHILD_PID_DIR="$ZAPRET2_STATE_DIR/child-pid"
export ZAPRET2_LOG_DIR="$ZAPRET2_STATE_DIR/log"
mkdir -p "$BYEDPI_PID_DIR" "$BYEDPI_CHILD_PID_DIR" "$BYEDPI_LOG_DIR" "$ZAPRET2_PID_DIR" "$ZAPRET2_CHILD_PID_DIR" "$ZAPRET2_LOG_DIR"

for file in "$PROKOP_DNS_FAILOVER_PID_FILE" "$PROKOP_PRIORITY_PID_FILE" "$BYEDPI_PID_DIR/example.pid" "$BYEDPI_CHILD_PID_DIR/example.pid" "$ZAPRET2_PID_DIR/example.pid" "$ZAPRET2_CHILD_PID_DIR/example.pid"; do
    "$PROKOP_RUST_CORE" router-v1 core/pidfile_cli "$LIB_DIR" record "$foreign_pid" "$file"
done

"$PROKOP_RUST_CORE" router-v1 singbox/dns_failover "$LIB_DIR" stop-runtime
kill -0 "$foreign_pid"
"$PROKOP_RUST_CORE" router-v1 singbox/priority "$LIB_DIR" stop-runtime
kill -0 "$foreign_pid"
"$PROKOP_RUST_CORE" router-v1 providers/byedpi/runtime "$LIB_DIR" stop-runtime
kill -0 "$foreign_pid"
"$PROKOP_RUST_CORE" router-v1 providers/zapret2/runtime "$LIB_DIR" stop-runtime
kill -0 "$foreign_pid"

printf 'foreign_pid_stop: PASS\n'
