#!/usr/bin/env bash
set -euo pipefail
# A node chosen for a while goes back to the exact previous choice (#36),
# also with LuCI closed: the firewall watcher ends it. It belongs to its own
# timer only: a choice by hand, the pin guard or another dashboard cancels
# the return. A reboot ends it, a gone target is reported, never replaced.
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
W="$(mktemp -d)"
trap 'rm -rf "${W:?}"' EXIT
fail() { cat "$W/log" >&2; printf 'FAIL: %s\n' "$1" >&2; exit 1; }

mkdir -p "$W/bin" "$W/etc" "$W/run/section-cache"; : >"$W/log"
# The controller double keeps the selection: a PUT changes "now".
cat >"$W/bin/curl" <<'SH'
#!/usr/bin/env bash
while [ "$#" -gt 0 ]; do
  case "$1" in
    PUT) put=1 ;;
    --data-raw) body="$2"; shift ;;
    *127.0.0.1:9090/*) path="${1#*127.0.0.1:9090/}" ;;
  esac
  shift
done
[ -n "${put:-}" ] || { cat "$W/proxies.json"; exit 0; }
[ ! -e "$W/put.fail" ] || { printf '{"message":"x"}\n500'; exit 0; }
jq --arg g "${path#proxies/}" --argjson b "$body" '.proxies[$g].now = $b.name' "$W/proxies.json" >"$W/next"
mv "$W/next" "$W/proxies.json"
printf '\n204'
SH
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >>"$W/log"\n' >"$W/bin/logger"
chmod +x "$W/bin/"*
printf 'prokop.settings=settings\n' >"$W/uci"
export W PATH="$W/bin:$PATH" PROKOP_LIB="$LIB" PROKOP_UCI_STATE_FILE="$W/uci" PROKOP_RUNTIME_STATE_DIR="$W/run" \
  PROKOP_SELECTOR_CHOICES_FILE="$W/etc/choices.json" PROKOP_TEMPORARY_NODES_FILE="$W/etc/temporary.json" \
  PROKOP_RELOAD_LOCK_DIR="$W/reload.lock" PROKOP_SERVICE_INIT="$W/uci" PROKOP_FW4_STATE_FILE="$W/fw4"
unset PROKOP_STOP_REQUESTED_FILE
RECORD="$PROKOP_TEMPORARY_NODES_FILE"

core() { "$PROKOP_RUST_CORE" router-v1 "$1" "$LIB" "${@:2}"; }
temporary() { core singbox/temporary_node manage "$@"; }
by_hand() { core diagnostics/runtime clash-api set_group_proxy "$@" >/dev/null; }
now() { jq -r --arg g "${1:-main-out}" '.proxies[$g].now' "$W/proxies.json"; }
saved() { jq -r '."main-out"' "$PROKOP_SELECTOR_CHOICES_FILE"; }
# edit FILE FILTER
edit() { jq "$2" "$1" >"$W/next"; cat "$W/next" >"$1"; }
# One pass of the watcher at its 30-second mark, as procd runs it.
watcher() {
  PROKOP_FW_WATCH_INTERVAL_MS=1 PROKOP_FW_WATCH_ITERATIONS=15 PROKOP_FW_WATCH_SWEEP_PASSES=1000 \
    core service/fw_watch watch
}
overdue() { edit "$RECORD" '.[].until = 1'; }
reset() {
  rm -f "$W/etc/choices.json" "$W/etc/temporary.json" "$W/run/pin-guard.json"
  printf '0\n' >"$W/run/shutdown_correctly"
  cat >"$W/proxies.json" <<'JSON'
{"proxies":{
  "main-out":{"type":"Selector","now":"main-priority-p-out","all":["main-priority-p-out","main-urltest-out","node-a","node-b"]},
  "other-out":{"type":"Selector","now":"node-x","all":["node-x","node-a"]},
  "main-priority-p-out":{"type":"Selector","now":"node-a","all":["node-a","node-b"]},
  "node-a":{"type":"VLESS"},"node-b":{"type":"VLESS"}
}}
JSON
}
printf '{"priorityGroups":{"main-priority-p-out":{"tag":"main-priority-p-out"}}}\n' >"$W/run/section-cache/main.json"

# 1. Priority -> node; the watcher returns it, other selectors stay.
reset
temporary set main-out node-a 1800 | jq -e --argjson t "$(date +%s)" '.success and (.until - $t | . >= 1798 and . <= 1802)' >/dev/null ||
  fail 'the choice was refused'
[ "$(now)" = node-a ] || fail 'the node was not chosen'
[ "$(stat -c %a "$RECORD")" = 600 ] || fail 'the record is not private'
core diagnostics/runtime get-dashboard-runtime-metadata |
  jq -e '.temporaryNodes["main-out"] | .node == "node-a" and .previous == "main-priority-p-out" and .problem == null' >/dev/null ||
  fail 'the dashboard does not see the choice'
watcher
[ "$(now)" = node-a ] || fail 'returned before the deadline'
overdue; mkdir "$W/reload.lock"; printf '%s\n' "$$" >"$W/reload.lock/pid"
watcher
[ "$(now)" = node-a ] || fail 'the watcher must not switch during a reload'
rm "$W/reload.lock/pid"; rmdir "$W/reload.lock"; watcher
[ "$(now)" = main-priority-p-out ] || fail 'the previous choice is not back'
[ "$(now other-out)" = node-x ] || fail 'another selector was touched'
[ ! -e "$RECORD" ] || fail 'the record outlived the choice'

# 2. It never becomes permanent: neither the choice nor a stop saves it, and
#    after a reboot (another boot id) it is over even if sing-box kept it.
reset
temporary set main-out node-a 1800 >/dev/null
[ "$(saved)" = main-priority-p-out ] || fail 'a reboot must find the previous choice'
core service/lifecycle capture-selector-state 2>/dev/null
[ "$(saved)" = main-priority-p-out ] || fail 'the shutdown saved the temporary node'
edit "$RECORD" '.[].boot = "another"'
watcher
[ "$(now)" = main-priority-p-out ] || fail 'the choice survived a reboot'

# 3. A choice by hand cancels the timer, the same node included.
for node in node-b node-a; do
  reset
  temporary set main-out node-a 1800 >/dev/null
  by_hand main-out "$node"
  [ ! -e "$RECORD" ] || fail "choosing $node by hand must cancel the timer"
  [ "$(saved)" = "$node" ] || fail "choosing $node by hand must be kept"
  watcher
  [ "$(now)" = "$node" ] || fail "the old timer overruled $node"
done

# 4. Two timers in a row go back to the first choice; so does "return now".
reset
temporary set main-out node-a 1800 >/dev/null
temporary set main-out node-b 7200 >/dev/null
[ "$(jq -r '."main-out".previous' "$RECORD")" = main-priority-p-out ] || fail 'the second timer forgot the original choice'
temporary return main-out >/dev/null || fail 'return now failed'
[ "$(now)" = main-priority-p-out ] || fail 'return now chose something else'
if temporary return main-out >"$W/out"; then fail 'there is nothing to return'; fi
[ "$(jq -r .error "$W/out")" = no_temporary_choice ] || fail "wrong reason: $(cat "$W/out")"

# 5. The pin guard moved the rule off the dead node: its switch stays.
reset
temporary set main-out node-a 1800 >/dev/null
by_hand main-out main-urltest-out auto
overdue; watcher
[ "$(now)" = main-urltest-out ] || fail 'the timer interfered with the pin guard'
[ ! -e "$RECORD" ] || fail 'the timer must give up'
printf '{"main-out":{"section":"main","from":"node-b","to":"main-urltest-out","time":1}}\n' >"$W/run/pin-guard.json"
printf '{"main-out":"node-b"}\n' >"$PROKOP_SELECTOR_CHOICES_FILE"
temporary set main-out node-a 1800 >/dev/null
[ "$(saved)" = node-b ] || fail "the guard's switch must not replace the saved choice"

# 6. A subscription update removed the previous group: say so, keep the node,
#    never go direct. When the group is back, so is the choice.
reset
temporary set main-out node-a 1800 >/dev/null; overdue
edit "$W/proxies.json" '.proxies["main-out"].all -= ["main-priority-p-out"]'
watcher; watcher
[ "$(now)" = node-a ] || fail "a missing group was replaced with $(now)"
[ "$(jq -r '."main-out".problem' "$RECORD")" = previous_missing ] || fail 'the reason is not recorded'
[ "$(grep -c 'is gone' "$W/log")" = 1 ] || fail 'the reason must be logged once'
edit "$W/proxies.json" '.proxies["main-out"].all += ["main-priority-p-out"]'
watcher
[ "$(now)" = main-priority-p-out ] || fail 'the choice is not back with its group'

# 7. The update removed the temporary node itself: back at once.
reset
by_hand main-out node-b
temporary set main-out node-a 1800 >/dev/null
edit "$W/proxies.json" '.proxies["main-out"] |= (.all -= ["node-a"] | .now = "main-priority-p-out")'
watcher
[ "$(now)" = node-b ] || fail 'the previous node is not back after the temporary one vanished'

# 8. Refusals change nothing.
reset
refused() { # reason args...
  if temporary "${@:2}" >"$W/out"; then fail "accepted: ${*:2}"; fi
  [ "$(jq -r .error "$W/out")" = "$1" ] || fail "${*:2}: $(cat "$W/out"), expected $1"
  if [ -e "$RECORD" ] || [ "$(now)" != main-priority-p-out ]; then fail "${*:2} left a trace"; fi
}
refused invalid_duration set main-out node-a 59
refused invalid_duration set main-out node-a 86401
refused node_unavailable set main-out gone 1800
refused node_unavailable set main-priority-p-out node-b 1800
refused already_selected set main-out main-priority-p-out 1800
: >"$W/put.fail"; refused switch_failed set main-out node-a 1800; rm "$W/put.fail"
: >"$W/proxies.json"
if temporary set main-out node-a 1800 >"$W/out"; then fail 'accepted without sing-box'; fi
echo 'temporary_node: OK'
