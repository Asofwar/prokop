#!/usr/bin/env bash
# Feed comparison, validation and stable aliases, including malformed private input.
set -euo pipefail
cd "$(dirname "$0")/../.."
CORE=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$CORE"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
lib="$tmp/lib"
mkdir "$lib"
export PROKOP_LIB="$lib"
left="$tmp/left 'cache'"
right="$tmp/right cache"
check() {
    local want=$1 status=0
    shift
    "$CORE" router-v1 subscription/parser "$lib" "$@" >"$tmp/result" 2>"$tmp/error" || status=$?
    [[ $status == "$want" ]] || { echo "$1 returned $status instead of $want" >&2; exit 1; }
    if grep -q 'private-sentinel' "$tmp/result" "$tmp/error"; then exit 1; fi
}
equal() { check "$1" runtime-outbounds-equal "$left" "$right" "${2:-named}"; }
validate() { check "$1" validate-subscription "$right"; }
echo '{"outbounds":[{"tag":"A","password":"private-sentinel","share_link":"ignored","tls":{"x":1,"y":2}},{"tag":"B","outbounds":["A","B"]}]}' >"$left"
echo '{"outbounds":[{"outbounds":["A","B"],"tag":"B"},{"tls":{"y":2,"x":1,"__prokop_filter_names":["x"]},"password":"private-sentinel","tag":"A"}]}' >"$right"
equal 0
validate 0
sed -i 's/"tag":"A"/"tag":"renamed"/' "$right"
equal 1
equal 0 without-names
sed -i 's/"A","B"/"B","A"/' "$right"
equal 1 without-names
sed 's/private-sentinel/new-password/' "$left" >"$right"
equal 1 without-names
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
validate 1
equal 1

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
"$CORE" aliases-v1 "$right" "$left" |jq -e '.feed' >"$tmp/out"
jq -e '.outbounds[0].__prokop_filter_names==["First","A","Old name","B"] and
  (.outbounds[1:]|all(has("__prokop_filter_names")|not))' "$tmp/out" >/dev/null
"$CORE" aliases-v1 "$right" | jq -e '.feed.outbounds|all(has("__prokop_filter_names")|not)' >/dev/null
echo 'Native feed comparison and alias checks passed'
