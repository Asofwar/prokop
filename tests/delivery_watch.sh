#!/usr/bin/env bash
set -euo pipefail
# Delivery from single CDN hosts (#40), observe only: the firewall watcher
# starts the observer, repeated slow transfers of the chosen device ask for
# isolated checks, and the comparison ends in a recommendation or in "not
# confirmed". The rule keeps its server and its connections in every case.
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
# shellcheck source=tests/helpers/owned_processes.sh
. "$ROOT_DIR/tests/helpers/owned_processes.sh"
W="$(mktemp -d)"
WATCHER=''
stop() { [ -z "$WATCHER" ] || { owned_kill TERM "$WATCHER" || true; wait "$WATCHER" 2>/dev/null || true; WATCHER=''; }; }
trap 'stop; rm -rf "${W:?}"' EXIT
fail() { cat "$W/log" "$W/requests" "$W/switches" >&2; status >&2 || true; printf 'FAIL: %s\n' "$1" >&2; exit 1; }

mkdir -p "$W/bin" "$W/config" "$W/run/section-cache"
HOST=rr1---sn-test.cdn.example
# The controller double and the probe requests. The device downloads in five
# steady windows and a pause; $W/step is what a window brings.
cat >"$W/bin/curl" <<'SH'
#!/usr/bin/env bash
while [ "$#" -gt 0 ]; do
  case "$1" in
    PUT | DELETE) method="$1" ;;
    --data-raw) body="$2"; shift ;;
    -x) proxy="$2"; shift ;;
    --range) range="$2"; shift ;;
    *127.0.0.1:9090/*) path="${1#*127.0.0.1:9090/}" ;;
    https://*) url="$1" ;;
  esac
  shift
done
if [ -n "${proxy:-}" ]; then
  node="$(jq -r '.proxies["video-out-probe"].now' "$W/proxies.json")"
  printf '%s %s %s %s\n' "$proxy" "$node" "$range" "$url" >>"$W/requests"
  cat "$W/answer.$node"
  exit "$(cat "$W/exit.$node" 2>/dev/null || echo 0)"
fi
if [ -n "${method:-}" ]; then
  printf '%s %s %s\n' "$method" "$path" "${body:-}" >>"$W/switches"
  if [ "$method" = PUT ]; then
    jq --arg g "${path#proxies/}" --argjson b "$body" '.proxies[$g].now = $b.name' "$W/proxies.json" >"$W/next"
    mv "$W/next" "$W/proxies.json"
  fi
  printf '\n204'
  exit
fi
[ "$path" = connections ] || { cat "$W/proxies.json"; exit 0; }
read -r tick total <"$W/device"
tick=$((tick + 1))
[ $((tick % 6)) = 0 ] || total=$((total + $(cat "$W/step")))
printf '%s %s\n' "$tick" "$total" >"$W/device"
printf '{"connections":[
  {"id":"player","download":%s,"chains":["node-a","video-out"],"metadata":{"sourceIP":"192.168.1.50","host":"%s"}},
  {"id":"other","download":%s,"chains":["node-a","video-out"],"metadata":{"sourceIP":"192.168.1.51","host":"%s"}},
  {"id":"probe","download":1,"chains":["node-a","video-out-probe"],"metadata":{"type":"mixed/node-probe-video-in"}}]}' "$total" "$HOST" "$total" "$HOST"
SH
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >>"$W/log"\n' >"$W/bin/logger"
printf '#!/bin/sh\nexit 0\n' >"$W/bin/nft"
chmod +x "$W/bin/"*
cat >"$W/run/section-cache/video.json" <<'JSON'
{"nodeProbe":{"section":"video","tag":"video-out-probe","inbound":"node-probe-video-in","port":4620},
 "outboundMetadata":{"names":{"node-a":"Berlin 1","node-b":"Oslo #2","node-c":"Riga"}}}
JSON
export W HOST PATH="$W/bin:$PATH" PROKOP_LIB="$LIB" PROKOP_RUNTIME_STATE_DIR="$W/run" \
  PROKOP_UCI_CONFIG_DIR="$W/config" PROKOP_CONFIG_FILE="$W/config/prokop" PROKOP_FW4_STATE_FILE="$W/fw4" \
  PROKOP_RELOAD_LOCK_DIR="$W/reload.lock" PROKOP_SERVICE_INIT="$W/config/prokop" \
  PROKOP_SELECTOR_CHOICES_FILE="$W/choices.json" PROKOP_TEMPORARY_NODES_FILE="$W/temporary.json" \
  PROKOP_FW_WATCH_INTERVAL_MS=20 PROKOP_FW_WATCH_SWEEP_PASSES=100000 \
  PROKOP_DELIVERY_TICK_MS=60 PROKOP_DELIVERY_ROUND_PAUSE_MS=10
unset PROKOP_UCI_STATE_FILE PROKOP_STOP_REQUESTED_FILE

status() { "$PROKOP_RUST_CORE" router-v1 diagnostics/delivery "$LIB" status; }
config() { # extra option lines
  cat >"$W/config/prokop" <<CONFIG
config settings 'settings'
	option service_listen_address '127.0.0.1'

config section 'video'
	option label 'Видео'
	option action 'connection'
	option node_probe '1'
	option delivery_device '192.168.1.50'
	option delivery_host '*.cdn.example'
	option delivery_min_mbps '50'
	list delivery_reserves 'Oslo #2'
	list delivery_reserves 'Gone'
	list source_ip_cidr '192.168.1.0/24'
$1
CONFIG
}
ON="	option delivery_watch '1'"
OBJECT="	option delivery_path '/public/sample.bin'"
start() {
  stop
  rm -f "$W/run/delivery.json" "$W"/exit.*
  : >"$W/log"; : >"$W/requests"; : >"$W/switches"
  printf '0 0\n' >"$W/device"
  printf '100000\n' >"$W/step"
  printf '0\n' >"$W/run/shutdown_correctly"
  cat >"$W/proxies.json" <<'JSON'
{"proxies":{
  "video-out":{"type":"Selector","now":"node-a","all":["node-a","node-b","node-c"]},
  "video-out-probe":{"type":"Selector","now":"node-c","all":["node-a","node-b","node-c"]}
}}
JSON
  "$PROKOP_RUST_CORE" router-v1 service/fw_watch "$LIB" watch &
  WATCHER=$!
}
# until_seen SECONDS JQ: waits for a state of delivery_status.
until_seen() {
  local n
  for ((n = 0; n < $1 * 5; n++)); do
    if status | jq -e ".rules[0] | $2" >/dev/null; then return 0; fi
    sleep 0.2
  done
  fail "not seen in $1 s: $2"
}
untouched() {
  [ "$(jq -r '.proxies["video-out"].now' "$W/proxies.json")" = node-a ] || fail "$1: the rule was switched"
  if grep -E '^PUT proxies/video-out |^DELETE connections/(player|other)' "$W/switches"; then fail "$1: the rule was touched"; fi
}

# 1. Slow through A and fast through B in three rounds: a recommendation.
config "$ON
$OBJECT"
start
printf '206 2000000 10.0 0.2' >"$W/answer.node-a"; echo 28 >"$W/exit.node-a"
printf '206 4194304 0.6 0.1' >"$W/answer.node-b"
until_seen 60 '.checks | length > 0'
status | jq -e --arg h "$HOST" '.rules | length == 1 and (.[0] |
  .section == "video" and .label == "Видео" and .selector == "video-out" and .problem == "" and .object and
  .clients == ["192.168.1.0/24"] and
  (.observed | length == 1 and (.[0] | .host == $h and .name == "Berlin 1" and .slow >= 3 and .measured >= 3 and .mbps < 50 and .bytes >= 1500000)) and
  (.checks[0] | .host == $h and .result == "recommend" and .reserve == "node-b" and
    (.paths | map([.name, .measured]) == [["Berlin 1", 3], ["Oslo #2", 3]]) and .paths[0].mbps < 2 and .paths[1].mbps > 50))' >/dev/null ||
  fail 'the slow path is not reported'
[ "$(cut -d' ' -f2 "$W/requests" | tr '\n' ' ')" = 'node-a node-b node-b node-a node-a node-b ' ] || fail 'the rounds do not alternate'
[ "$(cut -d' ' -f1,3,4 "$W/requests" | sort -u)" = "http://127.0.0.1:4620 0-4194303 https://$HOST/public/sample.bin" ] ||
  fail 'the checks are not comparable'
untouched 'recommendation'
[ "$(grep -c 'Delivery check of rule' "$W/log")" = 1 ] || fail 'the check is not in the log'
if grep -q 'sample.bin' "$W/log"; then fail 'the log has the path'; fi
[ "$(stat -c %a "$W/run/delivery.json")" = 600 ] || fail 'the record is not private'
# The next drops wait for the pause between checks.
seen="$(status | jq '.rules[0].observed[0].bytes')"
until_seen 30 ".observed[0].bytes > $seen + 2000000"
[ "$(wc -l <"$W/requests")" = 6 ] || fail 'the host was asked again too early'
# The observer ends with Prokop and starts again with it.
observers() { pgrep -c -P "$WATCHER" -f 'diagnostics/delivery .* watch' || true; }
# gone COMMAND...: waits until COMMAND fails.
gone() { for _ in $(seq 100); do "$@" 2>/dev/null || return 0; sleep 0.1; done; fail "still there: $*"; }
[ "$(observers)" = 1 ] || fail "observers: $(observers)"
observer="$(pgrep -P "$WATCHER" -f 'diagnostics/delivery .* watch')"
printf '1\n' >"$W/run/shutdown_correctly"
gone owned_process "$observer"
status | jq -e '.rules[0].checks[0].result == "recommend"' >/dev/null || fail 'the result is lost with the observer'

# 2. The host refuses: one request, no verdict on the node.
start
printf '429 100 0.1 0.1' >"$W/answer.node-a"
until_seen 60 '.checks[0].result == "no_data" and .checks[0].reason == "refused" and .checks[0].http == "429"'
[ "$(wc -l <"$W/requests")" = 1 ] || fail 'the host was asked again after 429'
untouched 'refusal'
# It never outlives the watcher.
observer="$(pgrep -P "$WATCHER" -f 'diagnostics/delivery .* watch')"
stop
gone owned_process "$observer"

# 3. No test object: the drops are shown, the path is not judged. A fast
#    device is not even checked.
config "$ON"
start
until_seen 60 '.checks[0].reason == "no_object" and .object == false and .observed[0].slow >= 3'
[ ! -s "$W/requests" ] || fail 'something was requested without a test object'
config "$ON
$OBJECT"
start
printf '9000000\n' >"$W/step"
until_seen 60 '.observed[0].measured >= 3'
status | jq -e '.rules[0] | .observed[0].slow == 0 and .checks == []' >/dev/null || fail 'a fast transfer was checked'
[ ! -s "$W/requests" ] || fail 'a fast transfer caused requests'

# 4. Off by default, and a wrong setting is named.
config "$OBJECT"
start
sleep 1
[ "$(observers)" = 0 ] || fail 'the observer runs without the option'
[ "$(status | jq -c .rules)" = '[]' ] || fail 'a rule without the option is listed'
config "$ON
	option delivery_path '/videoplayback/expire/1/sig/x'"
[ "$(status | jq -r '.rules[0].problem')" = invalid_path ] || fail 'a signed link was accepted'
echo 'delivery_watch: OK'
