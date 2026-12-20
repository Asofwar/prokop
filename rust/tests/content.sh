#!/usr/bin/env bash
# The automatic entry point chooses one parser for the complete response.
set -euo pipefail
cd "$(dirname "$0")/../.."
export CORE TRACE
CORE=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$CORE"
lib="$PWD/prokop/files/usr/lib"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
TRACE="$tmp/trace"
body="$tmp/body 'quoted'"
cat >"$tmp/worker" <<'SH'
#!/bin/sh
# Exercise the standalone v1 protocol of a pre-router worker.
[ "$1" != router-v1 ] || exit 2
"$CORE" "$@"
rc=$?
echo "$1:$rc" >>"$TRACE"
exit "$rc"
SH
chmod +x "$tmp/worker"
check() {
    local format=$1 mode=${2:-validated} expected=${3:-0} rc file action=normalize-content-validated
    case "$mode" in
        content) action=normalize-content ;;
        clash) action=normalize-clash-yaml ;;
    esac
    rm -f "$tmp"/{old,new,router,trace}
    for file in old new router; do
        export PROKOP_RUST_CORE=off
        if [[ $file == new ]]; then export PROKOP_RUST_CORE="$tmp/worker"; fi
        if [[ $file == router ]]; then export PROKOP_RUST_CORE="$CORE"; fi
        rc=0
        ucode -L "$lib" "$lib/subscription/parser.uc" "$action" "$body" "$tmp/$file" || rc=$?
        [[ $rc == "$expected" ]] || { echo "$format $action $file expected $expected got $rc" >&2; exit 1; }
    done
    [[ $(cat "$TRACE") == normalize-v1:0 ]] || { echo "$format used a partial parser: $(cat "$TRACE")" >&2; exit 1; }
    "$CORE" normalize-v1 "$mode" 16777216 "$body" >"$tmp/stream"
    if [[ -f "$tmp/old" ]]; then
        cmp "$tmp/old" "$tmp/new"
        cmp "$tmp/old" "$tmp/router"
        [[ $(stat -c %a "$tmp/new") == 600 ]]
        node - "$tmp/old" "$tmp/stream" "$format" "$expected" <<'JS'
const fs=require('fs'),assert=require('assert/strict');
const [file,raw,format,rc]=process.argv.slice(2);
const result=JSON.parse(fs.readFileSync(file));
const lines=fs.readFileSync(raw,'utf8').trimEnd().split('\n');
assert.equal(lines.shift(),"normalize-v1 "+format);
assert.equal(lines.pop(),["done",result.outbounds.length,result.skipped||0,result.placeholders||0,rc==="0"?1:0].join(" "));
assert.equal(result.format,format);
assert.deepEqual(lines.map(line=>JSON.parse(line)),result.outbounds);
JS
    else
        test ! -e "$tmp/new"
    fi
}

cat >"$body" <<'JSON'
{"outbounds":[
 {"type":"socks","tag":"local","server":"::1","server_port":1080},
 {"type":"vless","tag":"A","server":"node.test","transport":{"type":"xhttp","x_padding_bytes":"12-22","sc_max_each_post_bytes":"0"}},
 {"type":"hysteria2","tag":"B","server":"b.test","tls":{"utls":{"enabled":true},"enabled":false}},
 {"type":"selector","tag":"sel","outbounds":["gone","A","local"],"default":"gone"},
 {"type":"urltest","tag":"group","outbounds":["A","B","empty"]},
 {"type":"trojan","tag":"gone","detour":"empty"},
 {"type":"urltest","tag":"empty","outbounds":["expired"]},
 {"type":"socks","tag":"expired","server":"::ffff:0.0.0.0"}
]}
JSON
check sing-box-json
check sing-box-json content
cp "$body" "$tmp/source"
{ echo '# profile-title: Demo'; base64 "$tmp/source"; } >"$body"
check sing-box-json
gzip -c "$tmp/source" >"$body"
check sing-box-json
echo '[{"type":"vless","tls":{"reality":{"enabled":true,"public_key":"bad"}}}]' >"$body"
check sing-box-json validated 1
echo '{"type":"trojan","tag":"expired","server":"0.0.0.0"}' >"$body"
check sing-box-json validated 1
echo 'garbage' >"$body"
check unknown validated 1

cat >"$body" <<'YAML'
proxies:
  - {name: "Name\u0020A", type: trojan, server: a.test, port: 443, password: 'p#ass'}
  - name: reality
    type: vless
    server: a.test
    port: 8443
    uuid: abc
    network: ws
    tls: true
    ws-opts: {path: /abc, headers: {Host: example.test}}
    reality-opts: {public-key: AbCdEfGhIjKlMnOpQrStUvWxYz0123456789abcdefg, short-id: 0123abcd}
  - {name: expired, type: socks5, server: 0.0.0.0, port: 8080}
  - {name: invalid, type: bad, server: bad.test, port: 80}
YAML
check clash-yaml
check clash-yaml clash
cp "$body" "$tmp/source"
base64 "$tmp/source" >"$body"
check clash-yaml

cat >"$body" <<'JSON'
{"remarks":"Site","outbounds":[
 {"protocol":"vless","tag":"proxy","settings":{"vnext":[{"address":"node.test","port":443,"users":[{"id":"a","encryption":"none"}]}]},"streamSettings":{"network":"ws","security":"tls","tlsSettings":{"serverName":"sni.test","alpn":["h2"],"fingerprint":"chrome"},"wsSettings":{"headers":{"Host":"x.test"},"path":"/w"}},"proxySettings":{"tag":"hop"}},
 {"protocol":"socks","tag":"hop","settings":{"servers":[{"address":"s.test","port":1080,"users":[{"user":"u","pass":"p"}]}]}},
 {"protocol":"freedom","tag":"direct"}
]}
JSON
check sing-box-json
cp "$body" "$tmp/source"
{ echo '['; cat "$tmp/source"; echo ','; cat "$tmp/source"; echo ']'; } >"$body"
check sing-box-json
# Compare all supported Clash protocols, including nested options and
# both forms of quoting, without going through the compatibility parser.
node <<'JS' >"$body"
console.log("proxies:");
const types=["ss","vmess","vless","trojan","tuic","anytls","hysteria2","socks5","bad"];
for (const type of types) for(const network of ["tcp","ws","h2","grpc","http","kcp"])
for (const tls of [true,false]) {
    const node={type,name:"Example "+type+" #"+network,server:"node.test",port:"0443",network,
        username:"weird#user",password:"pass'word#z",uuid:"0001",tls,sni:"abc.test",cipher:"aes-128-gcm",alterId:"0001",
        alpn:"[h2, http/1.1]", "skip-cert-verify":"true",fingerprint:"aa".repeat(32),"client-fingerprint":"randomizedalpn",
        "ws-opts":{path:"/example?a=1,b=2",headers:{Host:"example.net"}},"grpc-opts":{"grpc-service-name":"g,rpc"},
        "h2-opts":{host:["a.test","b.test"],path:"/h2"},"reality-opts":{"public-key":"A".repeat(43),"short-id":"abc"},
        "congestion-controller":"bbr","udp-relay-mode":"quic","reduce-rtt":"yes","disable-sni":"true",
        "idle-session-timeout":"30","min-idle-session":"2",obfs:"salamander","obfs-password":"abc","packet-encoding":"xudp"};
    console.log("  - "+JSON.stringify(node));
}
JS
check clash-yaml

# Tags are reused by multiple configurations. Member references must stay
# inside the originating configuration even after a display-name collision.
node <<'JS' >"$body"
const configs=[];
for (const network of ["ws","grpc","tcp","raw","xhttp","splithttp","http","httpupgrade","h2","kcp"])
for (const security of ["tls","reality","none"]) for (const balanced of [true,false]) {
    const extra={xPaddingBytes:"20-35",xmux:{maxConnections:"0-4"},extra:{uplinkHTTPMethod:"PUT",sessionKey:"k"}};
    const streamSettings={network,security,sockopt:{dialerProxy:"hop"},
        wsSettings:{headers:{Host:"front"},path:"/ws"},grpcSettings:{serviceName:"g"},
        httpSettings:{host:["a","b"],path:["/a","/b"]},httpupgradeSettings:{host:"upgrade",path:"/u"},
        xhttpSettings:network==="xhttp" ? extra : undefined,splithttpSettings:network==="splithttp" ? extra : undefined,
        tlsSettings:{serverName:"front",fingerprint:"firefox",pinnedPeerCertSha256:"af".repeat(32),alpn:["h2","http/1.1"]},
        realitySettings:{serverName:"sni",publicKey:"A".repeat(43),shortId:"0001",allowInsecure:true}};
    const outbounds=[{tag:"proxy",protocol:"vless",settings:{vnext:[{address:"origin.test",port:"443",users:[{id:"id",encryption:"none",flow:"xtls-rprx-vision"}]}]},streamSettings},
      {tag:"proxy-b",protocol:"hysteria",settings:{version:2,address:"h.test",port:8443,password:"p"},streamSettings:{tlsSettings:{sni:"h",alpn:"h3"}}},
      {tag:"hop",protocol:"socks",settings:{servers:[{address:"s.test",port:1080,users:[{user:"u",pass:"p"}]}]}}];
    const routing=balanced ? {balancers:[{tag:"all",selector:["proxy"],strategy:{type:"leastLoad",settings:{tolerance:0.01}}},{selector:["hop"]}]} :
        {rules:[{outboundTag:"proxy"}]};
    configs.push({outbounds,remarks:"Repeat",meta:{serverDescription:"Test"},routing,burstObservatory:{pingConfig:{interval:"10s",destination:"https://test.invalid/"}}});
}
console.log(JSON.stringify(configs));
JS
check sing-box-json

# Standalone gzip extraction, used before reading provider metadata.
: >"$TRACE"
export PROKOP_RUST_CORE="$tmp/worker"
action() { ucode -L "$lib" "$lib/subscription/parser.uc" try-decode-gzip-content "$body"; }
head -c 100000 /dev/zero >"$tmp/bytes"
gzip -c "$tmp/bytes" >"$body"
cp "$body" "$tmp/original"
if PROKOP_SUBSCRIPTION_MAX_BYTES=99999 action 2>"$tmp/errors"; then exit 1; fi
cmp "$body" "$tmp/original"
grep -q 'unpacks to more than 99999 bytes' "$tmp/errors"
grep -Fxq gunzip-v1:4 "$TRACE"
PROKOP_SUBSCRIPTION_MAX_BYTES=100000 action
cmp "$body" "$tmp/bytes"
grep -Fxq gunzip-v1:0 "$TRACE"
head -c -2 "$tmp/original" >"$body"
cp "$body" "$tmp/truncated"
if action; then exit 1; fi
cmp "$body" "$tmp/truncated"
grep -Fxq gunzip-v1:5 "$TRACE"
test -z "$(find "$tmp" -name '*.gunzip.*' -print -quit)"
echo 'Rust/ucode full subscription normalizer: PASS'
