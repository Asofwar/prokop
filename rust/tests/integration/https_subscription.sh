#!/usr/bin/env bash
# Real libuci, curl and TLS. Only the local test provider is reachable.
set -euo pipefail
umask 077
if [[ $# == 1 ]]; then
    exec unshare -Urn bash "$0" --guest "$(realpath -e "$1")"
fi
[[ $# == 2 && $1 == --guest && -x $2 ]]
core=$2
[[ $(ip -o link show | awk -F ': ' '{print $2}') == lo ]]
ip link set lo up
lib=$(cd "$(dirname "$0")/../../src/router" && pwd)
work=$(mktemp -d)
cd "$work"
cleanup() {
    if [[ -n ${server:-} ]]; then
        kill "$server" 2>/dev/null || :
        wait "$server" || :
    fi
    rm -rf -- "$work"
}
trap cleanup EXIT

export HOME="$work" TMPDIR="$work" NO_PROXY='*'
export PROKOP_UCI_CONFIG_DIR="$work" PROKOP_CONFIG_FILE="$work/prokop" PROKOP_LIB="$lib"
export PROKOP_RUNTIME_STATE_DIR="$work/run" TMP_SING_BOX_FOLDER="$work/sing-box"
export TMP_SUBSCRIPTION_FOLDER="$work/sing-box/subscriptions"
export PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_DIR="$work/persist"
export PROKOP_SUBSCRIPTION_METADATA_DIR="$work/run/subscription-metadata"
export PROKOP_OUTBOUND_METADATA_DIR="$work/run/outbound-metadata"
export PROKOP_SECTION_CACHE_DIR="$work/run/section-cache"
export PROKOP_SUBSCRIPTION_LINKS_DIR="$work/run/subscription-links"
export PROKOP_SUBSCRIPTION_UPDATE_STATE_DIR="$work/run/subscription-update"
unset PROKOP_UCI_STATE_FILE CURL_CA_BUNDLE SSL_CERT_FILE SSL_CERT_DIR

openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -noenc -keyout key -out cert \
    -days 1 -subj /CN=localhost -addext subjectAltName=IP:127.0.0.1 2>/dev/null
cat >server.cjs <<'SERVER'
const https = require('node:https'), fs = require('node:fs'), zlib = require('node:zlib');
const tls = {key: fs.readFileSync('key'), cert: fs.readFileSync('cert')};
const server = https.createServer(tls, (req, res) => {
    fs.appendFileSync('hits', req.url + '\n');
    if (req.url === '/sub') return res.writeHead(302, {Location: '/feed'}).end();
    if (req.url !== '/feed') return res.writeHead(404).end();
    if (fs.existsSync('limited')) {
        const until = new Date(Date.now() + 3600e3).toUTCString();
        return res.writeHead(429, {'Retry-After': until}).end('slow down');
    }
    const data = fs.readFileSync('source');
    if (!data.length) return res.writeHead(503).end();
    res.writeHead(200, {
        'Content-Type': 'application/octet-stream',
        'Subscription-Userinfo': 'upload=1; download=2; total=9000; expire=2123456789'
    });
    res.end(zlib.gzipSync(data.toString('base64')));
});
server.listen(0, '127.0.0.1', () => fs.writeFileSync('port', String(server.address().port)));
SERVER
node server.cjs &
server=$!
for _ in {1..150}; do [[ ! -s port ]] || break; sleep .02; done
url="https://127.0.0.1:$(cat port)/sub"
cat >prokop <<EOF
config settings 'settings'
config section 'vpn'
    option enabled '1'
    option action 'connection'
    option proxy_config_type 'subscription'
    list domain_suffix 'example.test'
config subscription_url 's1'
    option section 'vpn'
    option url '$url'
    option subscription_update_interval '1m'
EOF
feed() { echo "socks5://192.0.2.10:$1#$2" >source; }
cache() { "$core" router-v1 subscription/cache "$lib" "$@"; }
update() {
    rm -f "$PROKOP_SUBSCRIPTION_UPDATE_STATE_DIR/vpn.timestamp"
    cache update-request "$1" >/dev/null
}
node_name() {
    jq -rs '[.[].outbounds[0] | select(.)] | if length == 1 then
        "\(.[0].tag)/\(.[0].server_port)" else error("unexpected nodes") end' \
        "$TMP_SUBSCRIPTION_FOLDER"/*.json
}

feed 1080 First
if cache update-source vpn 1 "$url"; then echo 'Accepted an untrusted certificate'; exit 1; fi
[[ ! -s hits ]]
export CURL_CA_BUNDLE="$work/cert"
cache update-source vpn 1 "$url"
[[ $(node_name) == First/1080 ]]
grep -Fxq /sub hits
grep -Fxq /feed hits

# A name-only change is deferred by a scheduled update and applied manually.
feed 1080 Second
update 0
[[ $(node_name) == First/1080 ]]
update 1
[[ $(node_name) == Second/1080 ]]
feed 1081 Third
update 0
[[ $(node_name) == Third/1081 ]]

: >source
: >hits
if cache update-source vpn 1 "$url"; then echo 'Accepted HTTP 503'; exit 1; fi
grep -Fxq /feed hits
[[ $(node_name) == Third/1081 ]]

# 429 after the redirect: one request, and the HTTP date is honoured.
touch limited
: >hits
update 0
[[ $(tr '\n' ' ' <hits) == '/sub /feed ' ]]
[[ $(node_name) == Third/1081 ]]
jq -e --argjson up "$(cut -d. -f1 /proc/uptime)" '.until - $up | . > 3500 and . <= 3601' \
    "$PROKOP_SUBSCRIPTION_UPDATE_STATE_DIR/vpn-subscription-1.retry" >/dev/null
: >hits
update 0
[[ ! -s hits ]]
rm limited
feed 1082 Fourth
update 1
[[ $(node_name) == Fourth/1082 ]]
[[ ! -e $PROKOP_SUBSCRIPTION_UPDATE_STATE_DIR/vpn-subscription-1.retry ]]
[[ -z $(find "$work/persist" "$TMP_SUBSCRIPTION_FOLDER" -type f -perm /0077 -print -quit) ]]
echo 'HTTPS subscription, redirect, gzip+Base64, refresh, failed download and rate limit: PASS'
