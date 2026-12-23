#!/usr/bin/env bash
# Scheduling is atomic, cancellation is scoped to the exact worker, and only
# its own current marker authorizes a retry, including across a core update.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
# shellcheck source=tests/helpers/wait.sh
source "$root/tests/helpers/wait.sh"
work=$(mktemp -d)
export PROKOP_SERVICE_INIT="$work/init" PROKOP_RUNTIME_STATE_DIR="$work/run"
export PROKOP_START_REQUEST=test PROKOP_UI_ACTION_TRACKED=1
export CORE="$work/core"
cp "$PROKOP_RUST_CORE" "$CORE"
file="$work/run/delayed 'reload',job.pid"
mkdir -p "$work/run"
cat >"$work/init" <<'SH'
#!/bin/sh
[ -z "${PROKOP_START_REQUEST:-}${PROKOP_UI_ACTION_TRACKED:-}" ] || exit 1
printf '%s\n' "$*" >>"$PROKOP_RUNTIME_STATE_DIR/calls"
SH
chmod +x "$work/init"
initd() { "$CORE" router-v1 service/initd /usr/lib/prokop "$@"; }
schedule() { initd schedule-start-retry "$file" "$1"; }
cancel() { initd cancel-scheduled-start-retry "$file"; }
cleanup() { cancel || :; rm -rf "$work"; }
trap cleanup EXIT
schedule 60
read -r pid <"$file"
[[ $(readlink "/proc/$pid/exe") = "$CORE" ]] || { echo 'Retry is still an interpreter process'; exit 1; }
! pgrep -P "$pid" >/dev/null || { echo 'Timer has a child'; exit 1; }
cp "$PROKOP_RUST_CORE" "$work/replacement"
mv "$work/replacement" "$CORE"
schedule 10
[[ $(head -1 "$file") = "$pid" ]]
cancel
wait_until 5 test ! -e "/proc/$pid/exe"
[[ ! -e "$file" ]]
ids=()
for _ in {1..6}; do schedule 60 & ids+=("$!"); done
for id in "${ids[@]}"; do wait "$id"; done
read -r pid <"$file"
[[ $(pgrep -f "^$CORE router-v1 service/initd .+ start-retry-timer ") = "$pid" ]]
cancel
wait_until 5 test ! -e "/proc/$pid/exe"
# A replaced marker belongs to the replacement, never the earlier timer.
schedule 1
read -r pid <"$file"
printf '12345\n1\n' >"$file"
wait_until 5 test ! -e "/proc/$pid/exe"
[[ ! -e "$work/run/calls" && $(head -1 "$file") = 12345 ]]
schedule 1
wait_until 5 test -s "$work/run/calls"
[[ $(cat "$work/run/calls") = retry_start_on_wan_up && ! -e "$file" ]]
echo 'Native timer ownership, replacement and concurrency passed'
