#!/usr/bin/env bash
# The cache path must work with just the adapter and core, and fall back
# across the complete preparation if a worker dies after emitting nodes.
set -euo pipefail
cd "$(dirname "$0")/../.."
export CORE TRACE
CORE=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$CORE"
lib="$PWD/prokop/files/usr/lib"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
TRACE="$tmp/trace"
mkdir -p "$tmp/only/core" "$tmp/only/subscription"
cp "$lib/core/common.uc" "$tmp/only/core/"
cp "$lib/subscription/parser.uc" "$tmp/only/subscription/"
cat >"$tmp/worker" <<'SH'
#!/bin/sh
# Exercise the standalone v1 protocol of a pre-router worker.
[ "$1" != router-v1 ] || exit 2
echo "$1" >>"$TRACE"
case "$*" in *private-sentinel*) exit 99 ;; esac
if [ "${BROKEN:-0}" = 1 ]; then
    echo 'normalize-v1 sing-box-json'
    echo '{"type":"socks","server":"wrong.test","server_port":1080,"tag":"Partial"}'
    echo 'done 1 0 0 1'
    exit 0
fi
exec "$CORE" "$@"
SH
chmod +x "$tmp/worker"
cat >"$tmp/run.uc" <<'UC'
let p = require("subscription.parser");
let dir = ARGV[0];
let result = p.prepare_download(dir+"/body", dir+"/headers", dir+"/previous",
    dir+"/"+ARGV[1]+".feed", dir+"/"+ARGV[1]+".meta", ARGV[2] == "scheduled");
print(sprintf("%J\n", [ result.valid, result.decoded, result.unchanged, result.placeholders, result.stored, result.links ]));
UC
check() {
    local mode=$1 same=$2
    : >"$TRACE"
    rm -f "$tmp"/*.{feed,meta}
    cp "$tmp/body" "$tmp/original"
    PROKOP_RUST_CORE=off ucode -L "$lib" "$tmp/run.uc" "$tmp" old "$mode" >"$tmp/ref"
    cp "$tmp/original" "$tmp/body"
    PROKOP_RUST_CORE="$tmp/worker" ucode -L "$tmp/only" "$tmp/run.uc" "$tmp" new "$mode" >"$tmp/actual"
    [[ $(cat "$TRACE") == prepare-v1 ]]
    cmp "$tmp/ref" "$tmp/actual"
    cmp "$tmp/original" "$tmp/body"
    jq -e --argjson same "$same" '.[2] == $same' "$tmp/actual" >/dev/null
    for ext in feed meta; do
        if [[ -e "$tmp/old.$ext" ]]; then
            cmp "$tmp/old.$ext" "$tmp/new.$ext"
            [[ $(stat -c %a "$tmp/new.$ext") == 600 ]]
        else
            test ! -e "$tmp/new.$ext"
        fi
    done
}
echo 'profile-title: Title' >"$tmp/headers"
cat >"$tmp/body" <<'JSON'
{"outbounds":[
  {"type":"trojan","tag":"A","server":"host.example","server_port":443,"password":"private-sentinel","__prokop_filter_names":["Injected"]},
  {"type":"socks","tag":"B","server":"::1","server_port":1080},
  {"type":"socks","tag":"B","server":"::1","server_port":1080}
]}
JSON
check named false
jq -e '(.outbounds[0] | has("__prokop_filter_names")|not) and (.outbounds[1].share_link|startswith("socks5://"))' "$tmp/new.feed" >/dev/null
cp "$tmp/new.feed" "$tmp/previous"
jq '.outbounds|=reverse' "$tmp/body" >"$tmp/next"
mv "$tmp/next" "$tmp/body"
check named true
sed -i 's/"A"/"Renamed"/' "$tmp/body"
check scheduled true
jq -e '.outbounds[2].__prokop_filter_names==["A"]' "$tmp/new.feed" >/dev/null
check named false
sed -i 's/private-sentinel/new-password/' "$tmp/body"
check scheduled false
jq -e '.outbounds[2]|has("__prokop_filter_names")|not' "$tmp/new.feed" >/dev/null
jq 'del(.outbounds[1])' "$tmp/previous" >"$tmp/body"
check scheduled false
printf '// profile-title: Body\nvless://id@host.test:443?security=tls#Example\nbad\n' |gzip >"$tmp/body"
check named false
jq -e '.[1]==true' "$tmp/actual" >/dev/null
cp "$tmp/new.feed" "$tmp/previous"
rm "$tmp/headers"
check scheduled true
: >"$TRACE"
PROKOP_RUST_CORE="$tmp/worker" BROKEN=1 ucode -L "$lib" "$tmp/run.uc" "$tmp" retried scheduled >"$tmp/retried"
cmp "$tmp/retried" "$tmp/ref"
cmp "$tmp/old.feed" "$tmp/retried.feed"
[[ $(cat "$TRACE") == prepare-v1 ]]
echo 'vless://id@0.0.0.0:443' >"$tmp/body"
check scheduled false
jq -e '.[0]==false and .[3]==1' "$tmp/actual" >/dev/null
# The actual cache updater runs the full operation once per download.
: >"$TRACE"
PROKOP_RUST_CORE="$tmp/worker" bash tests/subscription_names_only_update.sh
[[ $(grep -c '^prepare-v1$' "$TRACE") == 4 ]]
if grep -Eq '^(normalize|share|aliases|compare|metadata|gunzip)-v1$' "$TRACE"; then
    echo "cache repeated a preparation stage" >&2
    exit 1
fi
echo 'Rust/ucode end-to-end subscription preparation: PASS'
