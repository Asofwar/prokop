#!/bin/sh
set -eu

# Queued reload acknowledgement (UC-005, UC-047). When another lifecycle
# action owns reload.lock, service/initd only queues a reload and still
# exits 0. Callers that must not mistake that for a completed reload (a list
# worker, a snapshot restore, an autotune apply) pass their own reason and
# get the `queued` token on stdout, through the real init.d script. Other
# reasons keep their output and status. Every queued request rewrites
# reload.pending with a unique marker, so a second request in the same second
# is still visible to a caller comparing markers.
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=tests/helpers/owned_processes.sh
. "$ROOT/tests/helpers/owned_processes.sh"
LIB="$ROOT/rust/src/router"
INITD_MODULE=service/initd
STATE_MODULE=service/state
INITD="$ROOT/prokop/files/etc/init.d/prokop"
WORK="$(mktemp -d)"
holder=""
cleanup() {
  [ -z "$holder" ] || owned_kill TERM "$holder" || true
  rm -rf "$WORK"
}
trap cleanup EXIT HUP INT TERM
fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }

mkdir -p "$WORK/bin" "$WORK/run"
export PROKOP_LIB="$LIB" TEST_LIB="$LIB" REAL_INITD="$INITD" PROKOP_RUST_CORE
export PROKOP_BIN="$WORK/bin/prokop"
export PROKOP_RUNTIME_STATE_DIR="$WORK/run/prokop"
export PROKOP_PENDING_RELOAD_FILE="$WORK/run/prokop/reload.pending"
export PROKOP_RELOAD_LOCK_DIR="$WORK/run/prokop.reload.lock"
export PROKOP_SERVICE_INIT="$WORK/init.d"
export PATH="$WORK/bin:$PATH"

# UI state and dnsmasq failsafe are outside this contract.
export PROKOP_TEST_DRIVER="$WORK/bin/peer"
cat > "$WORK/bin/peer" <<'STUB'
#!/bin/sh
case "${2:-}" in
  service/ui|dns/apply) exit 0 ;;
esac
exec "$PROKOP_RUST_CORE" "$@"
STUB
cat > "$WORK/bin/prokop" <<'STUB'
#!/bin/sh
case "$1" in
  get_status) echo '{"running":true}' ;;
  reload) echo "runtime reload $*" >> "$PROKOP_RUNTIME_STATE_DIR/runtime.log" ;;
esac
exit 0
STUB
# rc.common stand-in: `<init> reload [reason]` runs the real init script's
# reload_service with the remaining arguments, as OpenWrt's rc.common does.
cat > "$WORK/init.d" <<'STUB'
#!/bin/sh
action="$1"; shift
initscript="$REAL_INITD"
. "$REAL_INITD"
PROKOP_LIB="$TEST_LIB"
PROKOP_CORE="$PROKOP_RUST_CORE"
[ "$action" = reload ] || exit 1
reload_service "$@"
STUB
chmod +x "$WORK/bin/peer" "$WORK/bin/prokop" "$WORK/init.d"

# A live lifecycle action owns the reload lock.
mkdir -p "$PROKOP_RUNTIME_STATE_DIR" "$PROKOP_RELOAD_LOCK_DIR"
sleep 300 >/dev/null 2>&1 &
holder=$!
echo "$holder" > "$PROKOP_RELOAD_LOCK_DIR/pid"

initd() { "$PROKOP_RUST_CORE" router-v1 "$INITD_MODULE" "$LIB" reload-service "$1" "$$"; }
stamp() { printf '%s:%s' "$(stat -c '%Y:%s' "$PROKOP_PENDING_RELOAD_FILE")" "$(cat "$PROKOP_PENDING_RELOAD_FILE")"; }

# 1. initd: restore, autotune and list-content requests are acknowledged
#    as queued; the status stays 0 and the request is kept in reload.pending.
for reason in config-restore autotune list-content; do
  rm -f "$PROKOP_PENDING_RELOAD_FILE"
  out="$(initd "$reason")" || fail "$reason: queued reload changed the exit status"
  [ "$out" = queued ] || fail "$reason: queued reload printed '$out' instead of 'queued'"
  [ "$(sed -n 1p "$PROKOP_PENDING_RELOAD_FILE")" = "reason=$reason" ] || fail "$reason: pending reason not kept"
  grep -Eq '^updated_at=[0-9]+$' "$PROKOP_PENDING_RELOAD_FILE" || fail "$reason: pending marker lost updated_at"
done

# 2. Other callers keep their contract: no token, status 0.
for reason in "" badwan_interface_up ruleset-cache subscription_deferred_recovery; do
  rm -f "$PROKOP_PENDING_RELOAD_FILE"
  out="$(initd "$reason")" || fail "'$reason': queued reload changed the exit status"
  [ -z "$out" ] || fail "'$reason': ordinary reload printed '$out'"
  [ -e "$PROKOP_PENDING_RELOAD_FILE" ] || fail "'$reason': reload was not queued"
done

# 3. The real init.d script forwards the token and the status.
rm -f "$PROKOP_PENDING_RELOAD_FILE"
out="$("$WORK/init.d" reload config-restore)" || fail "init.d changed the status of a queued restore reload"
[ "$out" = queued ] || fail "init.d did not forward the queued token (got '$out')"
out="$("$WORK/init.d" reload autotune)" || fail "init.d changed the status of a queued autotune reload"
[ "$out" = queued ] || fail "init.d did not forward the queued autotune token (got '$out')"
out="$("$WORK/init.d" reload)" || fail "init.d changed the status of an ordinary queued reload"
[ -z "$out" ] || fail "init.d printed '$out' for an ordinary reload"
[ ! -e "$PROKOP_RUNTIME_STATE_DIR/runtime.log" ] || fail "a queued request reached the runtime"

# 4. Every queued request leaves a distinct marker, also within one second
#    and with the same reason (initd and state writers alike).
for _ in 1 2 3; do
  initd config-restore > /dev/null
  first="$(stamp)"
  initd config-restore > /dev/null
  [ "$(stamp)" != "$first" ] || fail "initd rewrote an identical pending marker"
  "$PROKOP_RUST_CORE" router-v1 "$STATE_MODULE" "$LIB" mark-pending-reload "$PROKOP_PENDING_RELOAD_FILE" reload_busy
  first="$(stamp)"
  "$PROKOP_RUST_CORE" router-v1 "$STATE_MODULE" "$LIB" mark-pending-reload "$PROKOP_PENDING_RELOAD_FILE" reload_busy
  [ "$(stamp)" != "$first" ] || fail "state rewrote an identical pending marker"
  [ "$(sed -n 1p "$PROKOP_PENDING_RELOAD_FILE")" = "reason=reload_busy" ] || fail "state marker lost its reason"
done

# 5. A free lock runs the reload: no token, the runtime reload happens.
kill "$holder"; wait "$holder" 2>/dev/null || true; holder=""
rm -f "$PROKOP_RELOAD_LOCK_DIR/pid"; rmdir "$PROKOP_RELOAD_LOCK_DIR"
rm -f "$PROKOP_PENDING_RELOAD_FILE"
out="$("$WORK/init.d" reload config-restore)" || fail "a completed restore reload failed"
[ -z "$out" ] || fail "a completed restore reload printed '$out'"
grep -q '^runtime reload reload config-restore$' "$PROKOP_RUNTIME_STATE_DIR/runtime.log" || fail "restore reload did not run"
[ ! -e "$PROKOP_RELOAD_LOCK_DIR" ] || fail "reload lock not released"

printf 'reload_queue_ack: PASS\n'
