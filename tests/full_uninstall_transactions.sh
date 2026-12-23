#!/usr/bin/env bash
# Real workers, blocked on a private lock while a removal starts.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CORE=$(realpath "${PROKOP_RUST_CORE:-$ROOT_DIR/rust/target/release/prokop-core}")
REAL_SLEEP="$(command -v sleep)"
WORK="$(cd "$(mktemp -d)" && pwd -P)"
# shellcheck source=tests/helpers/wait.sh
. "$ROOT_DIR/tests/helpers/wait.sh"
# shellcheck source=tests/helpers/owned_processes.sh
. "$ROOT_DIR/tests/helpers/owned_processes.sh"

pids=()
cleanup() {
  local pid
  owned_kill KILL "${pids[@]}" || true
  for pid in "${pids[@]}"; do
    wait "$pid" 2>/dev/null || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

ROOT=""
fail() {
  printf 'FAIL: %s: %s\n' "$CASE" "$1" >&2
  [ -z "$ROOT" ] || cat "$ROOT"/tmp/prokop-uninstall.*/output.log 2>/dev/null | sed 's/^/  log: /' >&2 || true
  exit 1
}

# sleep: the status cleanup (sleep 300) lasts as long as this test; a second
# of the removal's wait is shortened.
mkdir -p "$WORK/bin"
cat >"$WORK/bin/sleep" <<SH
#!/bin/sh
case "\$1" in
  300) while [ -d "$WORK" ]; do "$REAL_SLEEP" 0.1; done; exit 0 ;;
  1) exec "$REAL_SLEEP" 0.05 ;;
esac
exec "$REAL_SLEEP" "\$@"
SH
chmod +x "$WORK/bin/sleep"
fixture() {
  CASE="$1"
  ROOT="$WORK/$1"
  LIB="$ROOT/usr/lib/prokop"
  mkdir -p "$ROOT/etc/opkg" "$ROOT/usr/bin" "$ROOT/bin" "$ROOT/packages" "$ROOT/etc/prokop" \
    "$ROOT/etc/config" "$ROOT/etc/init.d" "$LIB/config" "$LIB/autotune"
  : >"$ROOT/calls"
  printf 'original vendor repositories\n' >"$ROOT/etc/opkg/distfeeds.conf.pre-forkop-mirror"
  printf 'https://mirror.51343.ru/openwrt/releases/test\n' >"$ROOT/etc/opkg/distfeeds.conf"
  printf 'subscription secret\n' >"$ROOT/etc/config/prokop"
  touch "$ROOT/packages/prokop" "$ROOT/packages/luci-app-prokop"
  # shellcheck disable=SC2016 # Expand in the stub, not here.
  printf '#!/bin/sh\nprintf "prokop %%s\\n" "$*" >>"$PROKOP_UNINSTALL_ROOT/calls"\n' >"$ROOT/usr/bin/prokop"
  # shellcheck disable=SC2016 # Expand in the stub, not here.
  printf '#!/bin/sh\nprintf "init.d/prokop %%s\\n" "$1" >>"$PROKOP_UNINSTALL_ROOT/calls"\n' >"$ROOT/etc/init.d/prokop"
  cat >"$ROOT/bin/opkg" <<'SH'
#!/bin/sh
case "$1" in
  status) [ -e "$PROKOP_UNINSTALL_ROOT/packages/$2" ] && echo 'Status: install ok installed' ;;
  remove) shift; for p in "$@"; do rm -f "$PROKOP_UNINSTALL_ROOT/packages/$p"; done ;;
  *) exit 1 ;;
esac
SH
  # Nothing of Prokop's runtime is in place: never the host's nft and ip.
  printf '#!/bin/sh\nexit 1\n' >"$ROOT/bin/nft"
  printf '#!/bin/sh\nexit 0\n' >"$ROOT/bin/ip"
  chmod +x "$ROOT/usr/bin/prokop" "$ROOT/etc/init.d/prokop" "$ROOT/bin/opkg" "$ROOT/bin/nft" "$ROOT/bin/ip"
}

settled() {
  status="$(cat "$ROOT"/www/prokop-uninstall.*.json 2>/dev/null)"
  case "$status" in *'"state":"complete"'* | *'"state":"failed"'*) return 0 ;; esac
  return 1
}
waiting_or_settled() {
  settled && return 0
  case "$status" in *'"phase":"transactions"'*) return 0 ;; esac
  return 1
}

start_removal() {
  PROKOP_UNINSTALL_ROOT="$ROOT" PROKOP_MIRROR_BASE_URL=https://mirror.51343.ru PATH="$ROOT/bin:$WORK/bin:$PATH" \
    "$ROOT/usr/libexec/prokop-core" cli uninstall >"$ROOT/response" || fail "the removal did not start: $(cat "$ROOT/response")"
}

waiting_for_config() {
  local fd
  for fd in /proc/"$TXN_PID"/fd/*; do
    if [[ "$fd" -ef "$TXN/prokop" ]]; then return 0; fi
  done
  return 1
}
for form in direct urltest foreign timeout; do
  fixture "waits-rust-$form"
  TXN="$WORK/txn-$CASE"
  mkdir -p "$ROOT/usr/libexec" "$TXN"
  install -m755 "$CORE" "$ROOT/usr/libexec/prokop-core"
  touch "$ROOT/packages/prokop-core"
  mkfifo "$TXN/config"
  if [[ $form == foreign ]]; then LIB="$WORK/other-root/usr/lib/prokop"; fi
  txn_args=(router-v1 config/snapshots "$LIB" create automatic)
  if [[ $form == urltest ]]; then
    # Hold the first libuci read. The public CLI must identify this
    # write in /proc before it can acquire the lock.
    printf 'config settings\n' >"$TXN/prokop"
    exec 9<"$TXN/prokop"
    flock -x 9
    txn_args=(cli urltest_override_save demo demo-urltest https://check.example/ 3m 50 30m 1)
  fi
  PROKOP_UCI_CONFIG_DIR="$TXN" PROKOP_UCI_STATE_FILE='' PROKOP_CONFIG_FILE="$TXN/config" PROKOP_LIB="$LIB" PROKOP_RUNTIME_STATE_DIR="$TXN/run" \
    PROKOP_SNAPSHOT_DIR="$TXN/snapshots" PROKOP_SNAPSHOT_LOCK_DIR="$TXN/lock" PROKOP_SNAPSHOT_HASH_DIR="$TXN/hash" \
    "$ROOT/usr/libexec/prokop-core" "${txn_args[@]}" 9<&- >"$TXN/out" 2>"$TXN/log" &
  TXN_PID=$!
  pids+=("$TXN_PID")
  if [[ $form == urltest ]]; then
    wait_until 10 waiting_for_config || fail "Rust URLTest did not open the config"
  else
    wait_until 20 compgen -G "$TXN/lock/owner.$TXN_PID.*" >/dev/null || fail "Rust transaction did not acquire its lock"
  fi
  start_removal 9<&-
  if [[ $form == timeout ]]; then
    wait_until 70 settled || fail "did not time out"
    [[ $status == *'"state":"failed","phase":"transactions"'* ]] || fail "incorrect failure phase"
    grep -Fq "config/snapshots create (pid $TXN_PID)" "$ROOT"/tmp/prokop-uninstall.*/output.log
    [[ ! -s $ROOT/calls && -e $ROOT/packages/prokop ]] || fail "touched active services"
    printf 'config settings\n' | timeout 5 tee "$TXN/config" >/dev/null
    wait "$TXN_PID"
    continue
  elif [[ $form == foreign ]]; then
    wait_until 30 settled || fail "another installation blocked the removal"
    [[ $status == *'"state":"complete"'* ]] || fail "unrelated job blocked removal"
  else
    wait_until 30 waiting_or_settled || fail "the removal neither waited nor finished"
    if settled || [ -s "$ROOT/calls" ]; then fail "did not wait for the transaction"; fi
    export PROKOP_UNINSTALL_ROOT="$ROOT" PROKOP_LIB="/usr/lib/prokop"
    if "$ROOT/usr/libexec/prokop-core" cli full_uninstall >"$ROOT/again"; then fail "second removal"; fi
    grep -Fq "already running" "$ROOT/again"
    if "$ROOT/usr/libexec/prokop-core" cli config_snapshot_create automatic >"$ROOT/write" 2>&1; then fail "allowed a write"; fi
    grep -Fq "removal is in progress" "$ROOT/write"
    unset PROKOP_UNINSTALL_ROOT PROKOP_LIB
  fi
  if [[ $form == urltest ]]; then
    exec 9<&-
  else
    printf 'config settings\n' | timeout 5 tee "$TXN/config" >/dev/null
  fi
  wait "$TXN_PID" || fail "Rust transaction failed"
  wait_until 30 settled || fail "the removal did not finish after the Rust transaction"
  [[ $status == *'"state":"complete"'* ]] || fail "the removal failed: $status"
  if [[ -e "$ROOT/packages/prokop-core" || -e "$ROOT/usr/libexec/prokop-core" ]]; then fail "the worker survived the removal"; fi
done
echo "full_uninstall_transactions: ok"
