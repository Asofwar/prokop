#!/usr/bin/env bash
# Generate the same links as the original CLI. Provider links must be kept.
set -euo pipefail
cd "$(dirname "$0")/../.."
export CORE TRACE
CORE=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$CORE"
lib="$PWD/prokop/files/usr/lib"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
TRACE="$tmp/trace"
cat >"$tmp/worker" <<'SH'
#!/bin/sh
# Exercise the standalone v1 protocol of a pre-router worker.
[ "$1" != router-v1 ] || exit 2
case "$*" in *private-sentinel*) exit 99 ;; esac
echo "$1" >>"$TRACE"
exec "$CORE" "$@"
SH
chmod +x "$tmp/worker"
node <<'JS' >"$tmp/nodes"
const outbounds=[];
for(const type of ["trojan","vless","socks","hysteria2","tuic","anytls","shadowsocks","vmess","urltest"])
for(const net of ["ws","http","grpc","xhttp",null]) {
    const transport={type:net,path:"/путь?x#y",host:net==="http"?["a","b"]:"example.org",
        headers:{Host:"example.org"},service_name:"pipe & stuff",mode:"packet-up",x_padding_bytes:"50-200",
        sc_min_posts_interval_ms:12,no_grpc_header:false,xmux:{max_connections:"5-7",h_keep_alive_period:1}};
    const tls={enabled:true,insecure:true,disable_sni:true,server_name:"sni.example",
        utls:{enabled:true,fingerprint:"firefox"},certificate_sha256:[Buffer.alloc(32,0x41).toString("base64")],
        alpn:["h2","http/1.1"],reality:{enabled:true,public_key:"Z".repeat(43),short_id:"0102"}};
    outbounds.push({type,tag:"Сервер + #"+outbounds.length,server:"2001:db8::1",server_port:443,
        username:"user +:%",password:"private-sentinel+%:/#👋",uuid:"abcdef",method:"aes-128-gcm",
        server_ports:["12:12","44:80"],obfs:{type:"salamander",password:"p+"},packet_encoding:"xudp",
        encryption:"none",flow:"xtls-rprx-vision",zero_rtt_handshake:true,congestion_control:"bbr",udp_relay_mode:"quic",
        transport:net?transport:undefined,tls:net?tls:undefined});
}
outbounds.push({type:"vless",server:"example.com",server_port:443,uuid:"q",share_link:"VLESS://provider#source"});
outbounds.push({type:"socks",server:"node.example",server_port:1080,share_link:"old"});
outbounds.push({type:"unknown",share_link:"unknown://ignored"});
console.log(JSON.stringify({version:1,outbounds}));
JS
cat >"$tmp/check.uc" <<'UC'
let links = require("subscription.share_link");
let fs = require("fs");
let path = ARGV[0];
let feed = json(fs.readfile(path));
for (let node in feed.outbounds)
    print(links.serialize_outbound_link(node), "\n");
let changed = links.populate_subscription_links(feed);
print(changed, "\n",sprintf("%J\n", feed));
if (!links.populate_subscription_file(path) || !links.populate_subscription_file(path))
    exit(1);
if (fs.readfile(path) !== sprintf("%J\n", feed))
    die("in-memory and cache operations differ\n");
UC
for variant in old new; do
    export PROKOP_RUST_CORE=off
    if [[ $variant == new ]]; then export PROKOP_RUST_CORE="$tmp/worker"; fi
    cp "$tmp/nodes" "$tmp/$variant.json"
    ucode -L "$lib" "$tmp/check.uc" "$tmp/$variant.json" >"$tmp/$variant.out"
    [[ $(stat -c %a "$tmp/$variant.json") == 600 ]]
done
cmp "$tmp/old.out" "$tmp/new.out"
cmp "$tmp/old.json" "$tmp/new.json"
[[ $(grep -c '^serialize-v1$' "$TRACE") == 48 ]]
[[ $(grep -c '^share-v1$' "$TRACE") == 3 ]]
"$CORE" share-v1 file "$tmp/nodes" >"$tmp/result"
jq -e --slurpfile expected "$tmp/old.json" '.kind=="share" and .changed==41 and .feed==$expected[0]' "$tmp/result" >/dev/null
# A whole generated list crosses the pipe once, even with large inputs.
node - "$tmp/nodes" <<'JS' >"$tmp/large"
const data=JSON.parse(require("fs").readFileSync(process.argv[2]));
console.log(JSON.stringify(Array(30).fill(data.outbounds).flat()));
JS
: >"$TRACE"
timeout 15 ucode -L "$lib" -e '
let nodes = json(require("fs").readfile(ARGV[0]));
let values = require("subscription.share_link").source_links(nodes);
if (length(values) != length(nodes) || values[45] != "VLESS://provider#source") exit(1);
' "$tmp/large"
[[ $(cat "$TRACE") == share-v1 ]]
# Disabling the worker must not allocate another copy of the feed.
PROKOP_RUST_CORE=off ucode -L "$lib" -e '
let called = false;
let data = () => { called = true; return "[]"; };
if (require("core.common").rust_pipe("share-v1", [ "data" ], [], data) || called)
    exit(1);
'
echo 'Rust/ucode share link generation: PASS'
