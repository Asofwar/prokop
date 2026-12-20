#!/usr/bin/env bash
# Exercise the same exported parser used by cache.uc, including worker refusal.
set -euo pipefail
cd "$(dirname "$0")/../.."
export CORE TRACE
CORE=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$CORE"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
TRACE="$tmp/trace"
lib="$PWD/prokop/files/usr/lib"
left="$tmp/left 'cache'"
right="$tmp/right cache"
cat >"$tmp/worker" <<'SH'
#!/bin/sh
# Exercise the standalone v1 protocol of a pre-router worker.
[ "$1" != router-v1 ] || exit 2
case "$*" in *private-sentinel*) exit 99 ;; esac
"$CORE" "$@" >"$TRACE.reply" 2>"$TRACE.err"
rc=$?
echo "$1:$rc" >>"$TRACE"
if grep -q 'private-sentinel' "$TRACE.reply" "$TRACE.err"; then exit 98; fi
cat "$TRACE.reply"
exit "$rc"
SH
chmod +x "$tmp/worker"

check() {
    local trace=$1 want=$2 worker status
    shift 2
    : >"$TRACE"
    for worker in off "$tmp/worker" "$CORE"; do
        status=0
        PROKOP_RUST_CORE="$worker" ucode -L "$lib" "$lib/subscription/parser.uc" "$@" || status=$?
        [[ $status == "$want" ]] || { echo "$1 returned $status instead of $want" >&2; exit 1; }
    done
    [[ $(cat "$TRACE") == "$trace" ]] || { echo "expected $trace, got $(cat "$TRACE")" >&2; exit 1; }
    [[ ! -s $TRACE.err ]]
    ! grep -q 'private-sentinel' "$TRACE.reply"
}
equal() {
    check "compare-v1:${2:-0}" "$1" runtime-outbounds-equal "$left" "$right" "${3:-named}"
}
validate() {
    check "validate-v1:${2:-0}" "$1" validate-subscription "$right"
}

echo '{"outbounds":[{"tag":"A","password":"private-sentinel","share_link":"ignored","tls":{"x":1,"y":2}},{"tag":"B","outbounds":["A","B"]}]}' >"$left"
echo '{"outbounds":[{"outbounds":["A","B"],"tag":"B"},{"tls":{"y":2,"x":1,"__prokop_filter_names":["x"]},"password":"private-sentinel","tag":"A"}]}' >"$right"
equal 0
validate 0
sed -i 's/"tag":"A"/"tag":"renamed"/' "$right"
equal 1
equal 0 0 without-names
sed -i 's/"A","B"/"B","A"/' "$right"
equal 1 0 without-names
sed 's/private-sentinel/new-password/' "$left" >"$right"
equal 1 0 without-names
echo '{"outbounds":[{"x":1},{"x":1}]}' >"$left"
echo '{"outbounds":[{"x":1}]}' >"$right"
equal 1
echo '{"outbounds":[{"tls":{"reality":{"public_key":"bad"}}}]}' >"$right"
validate 1
echo '{"outbounds":[{"tls":{"reality":{"enabled":false,"public_key":"bad"}}}]}' >"$right"
validate 0
echo '{"outbounds":[{"tls":{"reality":{"public_key":"0123456789_0123456789-0123456789_0123456789"}}}]}' >"$right"
validate 0
echo '{"outbounds":[]}' >"$right"
validate 1
echo '{"outbounds":[{"n":0.1}]}' >"$right"
cp "$right" "$left"
equal 0
echo '{"outbounds":[{"n":1.2345678901234567}]}' >"$left"
echo '{"outbounds":[{"n":1.2345678901235}]}' >"$right"
equal 0
echo '{"outbounds":[{"n":1.2345678901236}]}' >"$right"
equal 1
echo '{"outbounds":[{"n":1.0}]}' >"$left"
echo '{"outbounds":[{"n":1}]}' >"$right"
equal 1
echo '{"outbounds":[{"tag":"private-sentinel"},' >"$right"
validate 1 3
equal 1 3

# The old feed supplies aliases, the provider must not inject its own.
cat >"$left" <<'JSON'
{"outbounds":[
 {"type":"vless","server":"a.example","uuid":"id","tag":"A","remark":"First","__prokop_filter_names":["Old name"],"tls":{"sni":"a","enabled":true}},
 {"server":"a.example","type":"vless","uuid":"id","tag":"B","tls":{"enabled":true,"sni":"a"}},
 {"type":"urltest","server":"a.example","tag":"Group"}]}
JSON
cat >"$right" <<'JSON'
{"outbounds":[
 {"tls":{"enabled":true,"sni":"a"},"server":"a.example","__prokop_filter_names":["Injected"],"tag":"New","uuid":"id","type":"vless"},
 {"type":"vless","server":"a.example","uuid":"different","__prokop_filter_names":["Injected"],"tag":"A"},
 {"type":"urltest","server":"a.example","tag":"Group","__prokop_filter_names":["Injected"]}]}
JSON
preserve() {
    PROKOP_RUST_CORE="$1" ucode -L "$lib" -e '
    if (!require("subscription.filter_identity").preserve_file(ARGV[0],ARGV[1])) exit(1);
    ' "$2" "$3"
}
: >"$TRACE"
cp "$right" "$tmp/ref"
cp "$right" "$tmp/out"
preserve off "$left" "$tmp/ref"
preserve "$tmp/worker" "$left" "$tmp/out"
cmp "$tmp/ref" "$tmp/out"
[[ $(cat "$TRACE") == aliases-v1:0 ]]
[[ $(stat -c %a "$tmp/out") == 600 ]]
jq -e '.outbounds[0].__prokop_filter_names==["First","A","Old name","B"] and
  (.outbounds[1:]|all(has("__prokop_filter_names")|not))' "$tmp/out" >/dev/null
: >"$TRACE"
preserve "$tmp/worker" "$tmp/missing" "$right"
[[ $(cat "$TRACE") == aliases-v1:0 ]]
if grep -q Injected "$right"; then exit 1; fi

# Wrong operation, wrong types, and a valid answer followed by a crash.
echo '{"outbounds":[{"server":"node.example"}]}' >"$right"
cp "$right" "$left"
cat >"$tmp/worker" <<'SH'
#!/bin/sh
# Exercise the standalone v1 protocol of a pre-router worker.
[ "$1" != router-v1 ] || exit 2
echo called >>"$TRACE"
echo "$REPLY"
exit "$RC"
SH
export RC=0 REPLY='{"version":1,"kind":"validate","valid":"false"}'
check called 0 validate-subscription "$right"
export REPLY='{"version":1,"kind":"validate","equal":false}'
check called 0 runtime-outbounds-equal "$left" "$right"
export REPLY='{"version":1,"kind":"compare","equal":false}' RC=1
check called 0 runtime-outbounds-equal "$left" "$right"
echo 'Rust/ucode subscriptions: PASS'
