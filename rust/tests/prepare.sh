#!/usr/bin/env bash
# Validate the preparation stream and changes relative to the previous feed.
set -euo pipefail
cd "$(dirname "$0")/../.."
CORE=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$CORE"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
lib="$tmp/lib"
mkdir "$lib"
export PROKOP_LIB="$lib"
check() {
    local mode=$1 same=$2
    local args=()
    [[ $mode == scheduled ]] && mode=without-names
    if [[ -f "$tmp/headers" ]]; then args+=(headers "$tmp/headers");else args+=(no-headers);fi
    if [[ -f "$tmp/previous" ]];then args+=("$tmp/previous"); fi
    cp "$tmp/body" "$tmp/original"
    "$CORE" prepare-v1 "$mode" 16777216 "${args[0]}" "$tmp/body" "${args[@]:1}" >"$tmp/stream"
    cmp "$tmp/original" "$tmp/body"
    node - "$tmp" "$same" <<'JS'
const fs=require("fs"),assert=require("assert/strict");
const [dir,same]=process.argv.slice(2), records=fs.readFileSync(dir+"/stream","utf8").trimEnd().split("\n");
assert.match(records.shift(),/^normalize-v1 /);
const result=JSON.parse(records.pop()),[done,n,skipped,placeholders,valid]=records.pop().split(" ");
assert.equal(done,"done");
assert.equal(Number(n),records.length);
assert.equal(result.kind,"prepare");
assert.equal(result.unchanged,JSON.parse(same));
const outbounds=records.map(line=>JSON.parse(line));
fs.writeFileSync(dir+"/new.feed",JSON.stringify({outbounds}),{mode:0o600});
fs.writeFileSync(dir+"/actual",JSON.stringify([valid==="1",result.decoded,result.unchanged,Number(placeholders),Number(skipped)]));
JS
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
echo 'vless://id@0.0.0.0:443' >"$tmp/body"
check scheduled false
jq -e '.[0]==false and .[3]==1' "$tmp/actual" >/dev/null
echo 'Native subscription preparation: PASS'
