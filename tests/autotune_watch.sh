#!/usr/bin/env bash
set -eo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=tests/helpers/autotune_scheduler/setup.sh
source "$ROOT_DIR/tests/helpers/autotune_scheduler/setup.sh"
export PROKOP_AUTOTUNE_CURL="$WORK/curl"
cat >"$WORK/curl" <<'CURL'
#!/bin/sh
printf '%s\n' "$*" >>"$STUB_TUNE_DIR/transfers"
printf '0|1234|198.18.0.9|%s|0.01|0.02|0.03|%s|65536|\n' "${CODE:-206}" "${SECONDS_TOTAL:-2}"
CURL
chmod +x "$WORK/curl"
manager policy-set mode recommend >/dev/null
manager target-remove dc >/dev/null
if manager target-set yt www.youtube.com 1 "" "" "" "" "/data?token=secret" "" 50000 >/dev/null; then fail "signed path"; fi
if manager target-set yt www.youtube.com 1 "" "" "" "" "" "" 50000 >/dev/null; then fail "missing object"; fi
manager target-set yt www.youtube.com 1 "" "" "" "" /data 32768 50000 >"$WORK/set.json"
[ "$(json_get "$WORK/set.json" target.watch_min_bps)" = 50000 ] || fail "rate missing"
run_check() {
  if [ -e "$PROKOP_AUTOTUNE_STATE_FILE" ]; then make_due; fi
  manager if-due >"$WORK/run.json"
  manager status >"$WORK/status.json"
  [ "$(json_get "$WORK/status.json" targets.0.watch.failures)" = "$1" ] || fail "wrong streak $(cat "$WORK/run.json")"
}
run_check 1
[ "$(json_get "$WORK/status.json" targets.0.watch.bytes_per_second)" = 32768 ] || fail "rate"
CODE=403 run_check 0
[ "$(json_get "$WORK/status.json" targets.0.watch.status)" = '"unknown"' ] || fail "expired object"
run_check 1
run_check 2
[ -z "$(calls)" ] || fail "early tuning"
run_check 3
[ "$(calls)" = 'www.youtube.com i.ytimg.com ' ] || fail "must recheck the entire group: $(calls)"
grep -q 'path=/data,min_bytes=32768,watch_min_bps=50000' "$WORK/tune/calls.log" || fail "wrong isolated probe"
grep -q -- '--max-filesize 65536 .*--range 0-65535 https://www.youtube.com/data' "$WORK/tune/transfers" || fail "transfer budget"
reset_calls
SECONDS_TOTAL=0.5 run_check 0
[ -z "$(calls)" ] || fail "recovered"
[ "$(json_get "$PROKOP_AUTOTUNE_STATE_FILE" groups.youtube.pending)" = null ] || fail "must reset confirmation"
[ "$(wc -l <"$WORK/tune/transfers")" = 6 ] || fail "status made a request"
manager policy-set mode auto >/dev/null
run_check 1
run_check 2
run_check 3
[ ! -e "$WORK/tune/apply.log" ] || fail "unconfirmed strategy applied"
run_check 4
grep -q '^apply youtube fake .* observed$' "$WORK/tune/apply.log" || fail "confirmed automatic apply missing"
printf 'autotune watch passed\n'
