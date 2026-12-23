#!/usr/bin/env bash
# Mixed URI lists, CRLF, Base64 and representative transport combinations.
set -euo pipefail
cd "$(dirname "$0")/../.."
CORE=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$CORE"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
lib="$tmp/lib"
mkdir "$lib"
export PROKOP_LIB="$lib"
input="$tmp/nodes '1'"
cat >"$input" <<'LINKS'
# profile-title: example
// profile-title: title

 vless://sentinel@host.example:443?security=reality&pbk=0123456789_0123456789-0123456789_0123456789&sid=45&flow=xtls-rprx-vision&type=tcp&packetEncoding=xudp#Пример+1
vless://sentinel@[2001:db8::8]:8443?security=tls&type=ws&ed=512&path=%2Ftest&host=x.example&alpn=h2&fp=firefox#Node%202
trojan://sec+ret%25@a.test:4443?type=grpc&serviceName=g%2Fh&sni=a.test&allowInsecure=yes#T%23A
socks5h://a%3Ab:c+d@127.0.0.1:1080#S
socks4a://a:a@192.0.2.10:1081
anytls://p%2Bq@a.test:443/?sni=b.test&alpn=h2,http%2F1.1&fp=randomizedalpn
tuic://abc:def%3Ag@tuic.example:443?alpn=h3&congestion_control=bbr&udp_relay_mode=native&reduce_rtt=true
hy2://secret@h.test:443?obfs=salamander&obfs-password=foo&upmbps=10&downmbps=42
vless://a@host:009?security=none&type=h2&host=a,b&path=%2Ffirst&path=%2Flast
vless://a@host:10?security=tls&type=httpupgrade&host=cdn.example&alpn=h2
trojan://sentinel@host:443?security=none
vless://sentinel@host:443?security=tls&type=xhttp&mode=stream-one
ss://YWVzLTEyOC1nY206cGFzcw==@example.com:8388#S
hysteria2://pw@h.test:1000-2000
anytls://pw@node:443?pinSHA256=bad
vless://id@0.0.0.0:443#Expired
vless://abc@a:443?type=kcp
unknown://something
LINKS
printf 'vmess://%s\n' "$(printf '%s' '{"add":"vm.example","port":"443","id":"sentinel","net":"ws","tls":"tls","path":"/hi","aid":"0"}' | base64 -w0)" >>"$input"
printf 'tuic://abc:def@tuic.example:443?pinSHA256=%064d\n' 0 >>"$input"
# Keep the input in a private directory, with CRLF and no final newline.
sed -i 's/$/\r/' "$input"
truncate -s -2 "$input"
normalize() {
    "$CORE" router-v1 subscription/parser "$lib" "$1" "$input" "$2"
    [[ $(stat -c '%a' "$2") == 600 ]]
}
for operation in normalize-uri-list normalize-content normalize-content-validated; do
    normalize "$operation" "$tmp/$operation"
    jq -e '.outbounds|length==16' "$tmp/$operation" >/dev/null
done
"$CORE" normalize-v1 content 16777216 "$input" | node -e '
const lines=require("fs").readFileSync(0,"utf8").trimEnd().split("\n");
const first=lines.shift(), last=lines.pop();
if (first !== "normalize-v1 uri-list" || last !== "done " + lines.length + " 3 1 1") process.exit(1);
const nodes=lines.map(s=>JSON.parse(s)).filter(Boolean);
for (const type of ["vless","trojan","socks","anytls","tuic","hysteria2","vmess","shadowsocks"])
    if (!nodes.some(n=>n.type===type)) process.exit(1);
if (nodes.length!==16 || !nodes.some(n=>n.transport?.type==="xhttp")) process.exit(1);
'
base64 "$input" >"$tmp/base64"
mv "$tmp/base64" "$input"
normalize normalize-content-validated "$tmp/base64-content"
cmp "$tmp/normalize-content-validated" "$tmp/base64-content"
node <<'JS' >"$input"
const names=["vless","trojan","socks","socks4a","socks5h","hy2","tuic","anytls"];
const types=["ws","http","grpc","xhttp","splithttp","httpupgrade","h2","tcp","kcp"];
const extra={xhttpSettings:{scMaxEachPostBytes:42,xmux:{maxConnections:"1-4",hKeepAlivePeriod:8},
  extra:{xPaddingBytes:"222-333",uplinkHTTPMethod:"put",sessionKey:"key.test",noSSEHeader:true}},
  downloadSettings:{xhttpSettings:{extra:{scStreamUpServerSecs:{from:1,to:6}}}}};
for (const scheme of names) for (const type of types)
for (const security of ["tls","reality","none",""]) for (const host of ["node.test","[2001:db8::5]","0.0.0.0"]) {
    const p=new URLSearchParams({type,security,fp:"randomizednoalpn",pbk:"A".repeat(43),sid:"abcd",
      ed:"9",path:"/p",host:"a,b",sni:"test.example",serviceName:"path+test",allowInsecure:"yes",
      alpn:"h2,http/1.1",extra:JSON.stringify(extra),mode:"packet-up",xPaddingBytes:"50-250",
      pinSHA256:"12".repeat(32),packetEncoding:"xudp",encryption:"none",flow:"xtls-rprx-vision",
      congestion_control:"bbr",reduce_rtt:"true",disable_sni:"1",network:"udp",obfs:"salamander"});
    console.log(scheme+"://ab%3A12:cd+ef%25@"+host+":443?"+p+"#%D0%A3%D0%B7%D0%B5%D0%BB+%231");
}
for (const net of types) {
    const data={net,ps:"Node",add:"node.test",port:"443",id:"id",host:"a,b",path:"/foo",
      alpn:"h2",tls:true,aid:0,fp:"firefox",sni:"cdn.test"};
    console.log("vmess://"+Buffer.from(JSON.stringify(data)).toString("base64url"));
}
for (const host of ["node.test","[::1]"]) {
    const auth="aes-256-gcm:sec+ret";
    for (const link of [auth+"@"+host+":8000",Buffer.from(auth).toString("base64url")+"@"+host+":8000",
        Buffer.from(auth+"@"+host+":8000").toString("base64url")])
        console.log("ss://"+link+"?plugin=obfs%3Bmode%3Dhttp#S");
}
JS
normalize normalize-content "$tmp/ref-uris"
"$CORE" normalize-v1 content 16777216 "$input" >"$tmp/records"
node - "$tmp/records" "$tmp/ref-uris" <<'JS'
const fs=require("fs"), assert=require("assert/strict");
const lines=fs.readFileSync(process.argv[2],"utf8").trimEnd().split("\n");
const ref=JSON.parse(fs.readFileSync(process.argv[3],"utf8"));
assert.equal(lines.shift(),"normalize-v1 uri-list");
assert.equal(lines.pop(),["done",ref.outbounds.length,ref.skipped,ref.placeholders,1].join(" "));
for (const [i,line] of lines.entries()) assert.deepEqual(JSON.parse(line),ref.outbounds[i]);
assert.equal(lines.length,ref.outbounds.length);
JS

echo 'Native URI subscriptions: PASS'
