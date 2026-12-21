#!/usr/bin/env bash
set -euo pipefail

# Service check from the router (diagnostics/service_probe, issue #27):
# every target asks its own public path with its own method and compares the
# HTTP code with the codes that confirm the service.
#  * an API without a key answering 401 is reachable (ok);
#  * 403 after a working TLS handshake is a warning that names the code;
#  * a TLS timeout is told apart from a TCP one;
#  * a body larger than the limit stops the transfer, the code still counts;
#  * QUIC is "unavailable" when curl has no HTTP/3;
#  * no key, cookie or header is sent and .curlrc is ignored (-q);
#  * the chain stays "unknown" when sing-box's connections do not show it.
# dig, curl and the Clash API reader are doubles; nothing leaves the machine.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
export WORK PROKOP_LIB="$LIB"

fail() {
  printf 'FAIL: %s: %s\n' "$CASE" "$1" >&2
  [ ! -s "$WORK/out" ] || sed 's/^/  out: /' "$WORK/out" >&2
  [ ! -s "$WORK/curl.log" ] || sed 's/^/  curl: /' "$WORK/curl.log" >&2
  exit 1
}

mkdir -p "$WORK/bin"
# YouTube's names answer with FakeIP addresses, the OpenAI API with a real one.
cat >"$WORK/bin/dig" <<'SH'
#!/bin/sh
[ "${STUB_DNS:-}" = fail ] && exit 0
if [ "${STUB_DNS:-}" = ipv6 ]; then
  case " $* " in *" AAAA "*) echo '2001:db8::7' ;; *) echo 'alias.test.' ;; esac
  exit 0
fi
case " $* " in *" AAAA "*) exit 0 ;; esac
for arg; do case "$arg" in *.*) name="$arg" ;; esac; done
case "$name" in
  api.openai.com) echo 162.159.140.245 ;;
  *) echo 198.18.0.7 ;;
esac
SH
# curl: answers by host; STUB_HTTP overrides the code of every request,
# STUB_TLS=timeout stops after TCP.
cat >"$WORK/bin/curl" <<'SH'
#!/bin/sh
case " $* " in *" -V "*) echo 'curl 8.11.1 Features: HTTP2 HTTPS-proxy'; exit 0 ;; esac
printf '%s\n' "$*" >>"$WORK/curl.log"
for arg; do url="$arg"; done
host="${url#https://}"; host="${host%%/*}"
case "$host" in
  www.youtube.com) code=200 ;;
  i.ytimg.com) code=200 ;;
  youtubei.googleapis.com) code=204 ;;
  api.openai.com) code=401 ;;
esac
[ -z "${STUB_HTTP:-}" ] || code="$STUB_HTTP"
port=0; prev=""
for arg; do [ "$prev" = --local-port ] && port="$arg"; prev="$arg"; done
if [ "${STUB_TLS:-}" = timeout ]; then
  printf '10.0.0.1|%s|198.18.0.7|0.05|0|000|0|5.0' "$port"; exit 28
fi
printf '10.0.0.1|%s|198.18.0.7|0.05|0.10|%s|1.1|0.3' "$port" "$code"
case " $* " in *" --max-filesize "*) exit 63 ;; esac
exit 0
SH
# The Clash API reader: no connection matches this request.
export PROKOP_TEST_DRIVER="$WORK/bin/peer"
cat >"$WORK/bin/peer" <<'SH'
#!/bin/sh
echo '{"connections":[]}'
SH
chmod 0755 "$WORK/bin/"*

probe() { : >"$WORK/curl.log"; PATH="$WORK/bin:$PATH" "$PROKOP_RUST_CORE" router-v1 "diagnostics/service_probe" "$LIB" "$@" >"$WORK/out"; }
field() {
  node -e 'const d = JSON.parse(require("fs").readFileSync(process.argv[2], "utf8"));
    const v = process.argv[1].split(".").reduce((o, k) => o == null ? o : o[k], d);
    console.log(typeof v === "object" && v !== null ? JSON.stringify(v) : String(v));' "$1" "$WORK/out"
}
expect() { local got; got="$(field "$1")"; [ "$got" = "$2" ] || fail "$1 = $got, expected $2"; }

CASE="list"
probe list || fail "list failed"
expect profiles.0.id openai
expect profiles.1.id youtube

CASE="unknown profile"
if probe run ../x; then fail "an unknown profile was run"; fi
expect error unknown_profile

CASE="YouTube, every code expected"
probe run youtube || fail "run failed"
expect verdict ok
expect targets.0.host www.youtube.com
expect targets.0.dns.kind FakeIP
expect targets.0.https.http 200
expect targets.0.https.match expected
expect targets.0.https.provenance unknown
expect targets.0.quic.status unavailable
# The thumbnail is fetched with GET under a size limit; the limit stopping
# the body (exit 63) still gives the code.
expect targets.1.method GET
expect targets.1.https.curl_exit 63
expect targets.1.https.status ok
expect targets.1.verdict ok
expect targets.2.https.http 204
grep -q -- '--max-filesize 65536 .*https://i.ytimg.com/vi/' "$WORK/curl.log" || fail "the thumbnail was not limited in size"
grep -q -- '--head .*https://youtubei.googleapis.com/generate_204' "$WORK/curl.log" || fail "the API was not asked with HEAD on its path"
while read -r line; do
  case "$line" in -q\ *) ;; *) fail "curl may read .curlrc: $line" ;; esac
  case " $line " in *" -H "*|*" -b "*|*" --cookie"*|*" -u "*|*Authorization*) fail "a header or credential was sent: $line" ;; esac
done <"$WORK/curl.log"

CASE="OpenAI, 401 without a key"
probe run openai || fail "run failed"
expect targets.0.dns.kind IP
expect targets.0.https.http 401
expect targets.0.verdict ok

CASE="OpenAI, region block"
STUB_HTTP=403 probe run openai || fail "run failed"
expect targets.0.https.match unexpected
expect targets.0.verdict unexpected_code
expect verdict unexpected_code

CASE="TLS timeout"
STUB_TLS=timeout probe run openai || fail "run failed"
expect targets.0.https.tcp true
expect targets.0.https.tls false
expect targets.0.https.failure tls_timeout
expect targets.0.verdict tls_timeout
expect targets.0.https.match null
expect verdict failed

CASE="IPv6 after a CNAME with no A record"
STUB_DNS=ipv6 probe run openai || fail "IPv6 probe failed"
expect targets.0.dns.address 2001:db8::7
expect targets.0.dns.kind IP
grep -Fq -- '--resolve api.openai.com:443:[2001:db8::7]' "$WORK/curl.log" || fail "IPv6 address was not pinned"

CASE="no DNS answer"
STUB_DNS=fail probe run youtube || fail "run failed"
expect targets.0.verdict dns_failed
expect targets.0.https.status not_checked
[ ! -s "$WORK/curl.log" ] || fail "a request went out without an address"

printf 'service probe checks passed\n'
