#!/usr/bin/env bash
# Preserve provider links, compare individual and batch output, then reapply.
set -euo pipefail
cd "$(dirname "$0")/../.."
CORE=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$CORE"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
lib="$tmp/lib"
mkdir "$lib"
export PROKOP_LIB="$lib"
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
"$CORE" share-v1 file "$tmp/nodes" >"$tmp/result"
jq -e '.kind=="share" and .changed==41 and .count==48 and .feed.outbounds[45].share_link=="VLESS://provider#source"' "$tmp/result" >/dev/null
jq -c '.feed' "$tmp/result" >"$tmp/assembled"
"$CORE" share-v1 file "$tmp/assembled" | jq -e '.changed==0 and .count==48' >/dev/null
jq -c '.outbounds[]' "$tmp/nodes" | while IFS= read -r entry;do
    printf %s "$entry" | "$CORE" serialize-v1 "$(printf %s "$entry" |wc -c)" | sed '1d' >>"$tmp/serialized"
done
jq -s -e 'length==48 and all(.kind=="serialize") and any(.link|startswith("vless://"))' "$tmp/serialized" >/dev/null
node - "$tmp/nodes" <<'JS' >"$tmp/large"
const data=JSON.parse(require("fs").readFileSync(process.argv[2]));
console.log(JSON.stringify(Array(30).fill(data.outbounds).flat()));
JS
timeout 20 "$CORE" share-v1 data "$(wc -c <"$tmp/large")" <"$tmp/large" | sed '1d' >"$tmp/all"
jq -e '.links|length==1440 and .[45]=="VLESS://provider#source"' "$tmp/all" >/dev/null
echo 'Native share links: PASS'
