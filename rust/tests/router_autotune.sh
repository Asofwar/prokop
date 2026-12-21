#!/usr/bin/env bash
# CLI and protocol invocations share locks.
set -euo pipefail
cd "$(dirname "$0")/../.."
ROOT_DIR="$PWD"
export PROKOP_RUST_CORE
PROKOP_RUST_CORE=$(realpath "${1:-rust/target/release/prokop-core}")
# shellcheck source=tests/helpers/autotune_scheduler/setup.sh
source "$ROOT_DIR/tests/helpers/autotune_scheduler/setup.sh"
# shellcheck source=tests/helpers/wait.sh
source "$ROOT_DIR/tests/helpers/wait.sh"

# A TERM addressed to the native PID finishes exactly the current target,
# releases the lock and never applies the incomplete group's result.
cat >"$WORK/tune/discord.com.hook" <<SH
: >"$WORK/measuring"
while [ -d "$WORK" ] && [ ! -e "$WORK/release" ]; do sleep 0.05; done
SH
"$PROKOP_RUST_CORE" cli autotune_run all >"$WORK/native" &
pid=$!
BG_PIDS+=("$pid")
wait_until 20 test -f "$WORK/measuring" || fail 'no native measurement'
if manager run all >"$WORK/second"; then fail 'second manager ignored a live worker'; fi
jq -e '.status=="busy" and .reason=="autotune_worker_running"' "$WORK/second" >/dev/null
kill -TERM "$pid"
touch "$WORK/release"
wait "$pid"
jq -e '.result=="interrupted" and .tuned==["dc"] and .applied==null' "$WORK/native" >/dev/null
flock -n "$PROKOP_AUTOTUNE_STATE_DIR/worker.lock" true
[[ $(calls) == 'discord.com ' ]]
echo 'Autotune native interruption and shared worker lock: PASS'

# Test both directions with an installed copy of the same core.
root="$WORK/system"
lib="$root/usr/lib/prokop"
core="$root/usr/libexec/prokop-core"
mkdir -p "$root/usr/lib"
mkdir "$lib"
install -Dm755 "$PROKOP_RUST_CORE" "$core"
export PROKOP_LIB="$lib" PROKOP_SNAPSHOT_LOCK_DIR="$WORK/snapshot.lock"
export PROKOP_SNAPSHOT_DIR="$WORK/snapshots" PROKOP_SNAPSHOT_HASH_DIR="$WORK/hash"
mkfifo "$WORK/config.pipe"
PROKOP_CONFIG_FILE="$WORK/config.pipe" "$core" router-v1 config/snapshots "$lib" create automatic >"$WORK/create" &
pid=$!
BG_PIDS+=("$pid")
wait_until 20 compgen -G "$PROKOP_SNAPSHOT_LOCK_DIR/owner.$pid.*" >/dev/null || fail 'no snapshot owner'
if "$core" cli config_snapshot_create automatic >"$WORK/cli"; then
    fail 'cli snapshot writer stole a live native lock'
fi
jq -e '.status=="busy" and .reason=="snapshot_operation_in_progress"' "$WORK/cli" >/dev/null
timeout 5 tee "$WORK/config.pipe" <"$PROKOP_CONFIG_FILE" >/dev/null
wait "$pid"
jq -e '.status=="created"' "$WORK/create" >/dev/null
"$core" cli config_snapshot_create automatic >"$WORK/reuse"
jq -e '.status=="existing"' "$WORK/reuse" >/dev/null
echo 'Snapshot ownership and result reuse: PASS'

PROKOP_CONFIG_FILE="$WORK/config.pipe" "$core" cli config_snapshot_create automatic >"$WORK/second-create" &
pid=$!
BG_PIDS+=("$pid")
wait_until 20 compgen -G "$PROKOP_SNAPSHOT_LOCK_DIR/owner.$pid.*" >/dev/null || fail 'no launcher snapshot owner'
if "$core" router-v1 config/snapshots "$lib" create automatic >"$WORK/direct"; then
    fail 'direct worker ignored the snapshot lock held by a CLI process'
fi
jq -e '.status=="busy" and .reason=="snapshot_operation_in_progress"' "$WORK/direct" >/dev/null
timeout 5 tee "$WORK/config.pipe" <"$PROKOP_CONFIG_FILE" >/dev/null
wait "$pid"
jq -e '.status=="existing"' "$WORK/second-create" >/dev/null
echo 'Snapshot ownership across direct and installed invocations: PASS'
