#!/usr/bin/env bash
set -euo pipefail

# A provider that answers 429 is left alone until its Retry-After (#38).
#
# Before: every HTTP error was retried three times two seconds apart, then
# again with the next compatibility profile, and once more in full when the
# source downloads through another rule. A failed source also left the rule
# due, so that the next cron run asked its healthy neighbours again.
#
# subscription/cache runs for real; curl is a stand-in.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT
fail() { cat "$LOG" >&2; printf 'FAIL: %s\n' "$1" >&2; exit 1; }

export HITS="$WORK_DIR/hits" LOG="$WORK_DIR/log" ANSWERS="$WORK_DIR/answers"
RUN="$WORK_DIR/run"
UPDATES="$RUN/subscription-update"
SUBS="$WORK_DIR/sing-box/subscriptions"
mkdir -p "$WORK_DIR/bin" "$ANSWERS" "$RUN"
: >"$HITS"; : >"$LOG"

# $ANSWERS/<name>.headers makes a URL answer 429 with these headers.
cat >"$WORK_DIR/bin/curl" <<'SH'
#!/usr/bin/env bash
while [ "$#" -gt 0 ]; do
  case "$1" in
    -o) body="$2"; shift ;;
    -D) headers="$2"; shift ;;
    -K) url="$(sed -n 's/^url = "\(.*\)"$/\1/p' "$2")"; shift ;;
  esac
  shift
done
name="${url##*/}"; name="${name%%\?*}"
printf '%s\n' "$name" >>"$HITS"
if [ -e "$ANSWERS/$name.headers" ]; then
  { printf 'HTTP/1.1 302 Found\r\nRetry-After: 7200\r\n\r\nHTTP/1.1 429 Too Many Requests\r\n'
    cat "$ANSWERS/$name.headers"; printf '\r\n'; } >"$headers"
  exit 22
fi
printf 'HTTP/1.1 200 OK\r\n\r\n' >"$headers"
printf 'socks5://192.0.2.10:%s#%s\n' "$(cat "$ANSWERS/$name.port")" "$name" >"$body"
SH
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >>"$LOG"\n' >"$WORK_DIR/bin/logger"
printf '#!/bin/sh\nprintf "sleep %%s\\n" "$1" >>"$HITS"\n' >"$WORK_DIR/bin/sleep"
chmod +x "$WORK_DIR/bin/"*
export PATH="$WORK_DIR/bin:$PATH"

export PROKOP_LIB="$LIB" PROKOP_UCI_STATE_FILE="$WORK_DIR/uci.state"
export PROKOP_RUNTIME_STATE_DIR="$RUN" TMP_SING_BOX_FOLDER="$WORK_DIR/sing-box"
export TMP_SUBSCRIPTION_FOLDER="$SUBS" TMP_RULESET_FOLDER="$WORK_DIR/sing-box/rulesets"
export PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_DIR="$WORK_DIR/persistent"
export SB_VARIANT_STATE_FILE="$WORK_DIR/variant" SB_VERSION_STATE_FILE="$WORK_DIR/version"
cat >"$PROKOP_UCI_STATE_FILE" <<'UCI'
prokop.settings=settings
prokop.main=section
prokop.main.enabled=1
prokop.main.action=connection
prokop.main.subscription_urls=https://a.example/a?token=secret-a https://b.example/b
prokop.other=section
prokop.other.enabled=1
prokop.other.action=connection
prokop.other.subscription_urls=https://a.example/a?token=secret-a
UCI

cache() { "$PROKOP_RUST_CORE" router-v1 subscription/cache "$LIB" "$@"; }
update() { rm -f "$UPDATES"/*.timestamp; : >"$HITS"; cache update-request "$@"; }
port() { jq -r '.outbounds[0].server_port' "$SUBS/$1.json"; }
pauses() {
  "$PROKOP_RUST_CORE" router-v1 diagnostics/runtime "$LIB" get-dashboard-runtime-metadata |
    jq -c '.subscriptionPauses'
}
hits() { [ "$(tr '\n' ' ' <"$HITS")" = "$1" ] || fail "$2: expected '$1', got '$(tr '\n' ' ' <"$HITS")'"; }

echo 1001 >"$ANSWERS/a.port"; echo 2001 >"$ANSWERS/b.port"
update 1 >/dev/null
[ "$(port main-subscription-1) $(port main-subscription-2)" = '1001 2001' ] || fail 'the first update must import both sources'
[ "$(pauses)" = '{}' ] || fail 'no source is limited yet'

# A answers 429: one request, no other profile, no delay. B is applied, and
# the other rule with the same URL does not ask either.
printf 'Retry-After: 120\r\n' >"$ANSWERS/a.headers"; echo 2002 >"$ANSWERS/b.port"
[ "$(update 0)" = "$(printf '1\t1\t0\t0')" ] || fail 'one rule is updated, the other one is not'
hits 'a b ' 'a limited source is asked once'
[ "$(port main-subscription-1) $(port main-subscription-2)" = '1001 2002' ] || fail 'A must keep its servers and B must be updated'
[ "$(port other-subscription-1)" = 1001 ] || fail 'the other rule must keep its servers'
[ -s "$UPDATES/main.timestamp" ] || fail 'the rule with an updated source is not due again'
[ ! -e "$UPDATES/other.timestamp" ] || fail 'a rule with only a limited source stays due'
now=$(date +%s)
pauses | jq -e --argjson now "$now" 'keys == ["main-subscription-1","other-subscription-1"]
  and all(.[]; . > $now + 100 and . <= $now + 121)' >/dev/null ||
  fail "the end of the pause must follow Retry-After of the final response: $(pauses)"
[ "$(stat -c '%a' "$UPDATES/main-subscription-1.retry")" = 600 ] || fail 'the record holds a URL and must be private'
if grep -q secret "$LOG"; then fail 'the log must not carry the token'; fi

# Until then scheduled runs, reloads and bootstrap retries stay away from A.
update 0 >/dev/null
hits 'b ' 'a scheduled update must respect the pause'
rm -rf "$SUBS" "$WORK_DIR/persistent"; : >"$HITS"
cache prepare-caches runtime >/dev/null || true
hits 'b ' 'a rebuild without a cache must respect the pause'
[ ! -e "$SUBS/main-subscription-1.json" ] || fail 'there is nothing to restore for A'

# A person may ask once more; a second 429 renews the pause.
: >"$ANSWERS/a.headers"
update 1 >/dev/null
hits 'a b ' 'a manual update asks a limited source exactly once'
pauses | jq -e --argjson now "$(date +%s)" '."main-subscription-1" > $now + 800' >/dev/null ||
  fail 'a 429 without Retry-After gets the default pause'

# The prefetch of a manual update passes its 429 on, also for a source that
# downloads through a proxy, and does not repeat it for the other rule.
mkdir "$WORK_DIR/prefetch"; : >"$HITS"
cache prefetch-request 1 "" "" "$WORK_DIR/prefetch"
hits 'a b ' 'a prefetch asks a limited source once'
jq '[.[] | if .status == 0 then . else .proxy = "" end]' "$WORK_DIR/prefetch/index.json" >"$WORK_DIR/index"
mv "$WORK_DIR/index" "$WORK_DIR/prefetch/index.json"
PROKOP_SUBSCRIPTION_PREFETCH_DIR="$WORK_DIR/prefetch" update 1 >/dev/null
hits '' 'the update must use the prefetched answers'

# After the pause A is asked again, and a success forgets the limit.
for record in "$UPDATES"/*.retry; do
  jq '.until = 1' "$record" >"$WORK_DIR/record"; cat "$WORK_DIR/record" >"$record"
done
rm "$ANSWERS/a.headers"; echo 1002 >"$ANSWERS/a.port"
update 0 >/dev/null
hits 'a b a ' 'an expired pause must not hold the source'
[ "$(port main-subscription-1)" = 1002 ] || fail 'A must be updated after the pause'
[ "$(pauses)" = '{}' ] || fail 'a success must lift the pause'

# A new URL in the same place owes nothing to the old one.
: >"$ANSWERS/a.headers"; update 0 >/dev/null
sed -i 's|a.example/a?token=secret-a|c.example/c|' "$PROKOP_UCI_STATE_FILE"; echo 3001 >"$ANSWERS/c.port"
update 0 >/dev/null
hits 'c b c ' 'a changed URL must not inherit the pause'
[ "$(pauses)" = '{}' ] || fail 'the record of a replaced URL must go'

echo 'subscription rate limit: PASS'
