#!/usr/bin/env bash
# Check metadata, warning text, escaped fragments and source URLs through the parser.
set -euo pipefail
cd "$(dirname "$0")/../.."
CORE=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$CORE"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
lib="$tmp/lib"
mkdir "$lib"
export PROKOP_LIB="$lib"
headers="$tmp/headers"
body="$tmp/body"
check() {
    local expected=$1 mode=$2 rc=0
    shift 2
    rm -f "$tmp/result.json"
    if [[ $mode == metadata-extract-ui-file ]]; then set -- "$@" "$tmp/result.json"; fi
    "$CORE" router-v1 subscription/parser "$lib" "$mode" "$@" >"$tmp/out" || rc=$?
    [[ $rc == "$expected" ]] || { echo "$mode: $rc" >&2; exit 1; }
    if [[ $expected != 0 ]]; then test ! -s "$tmp/result.json"; return; fi
    case $mode in
        metadata-extract-ui-file)
            [[ $(stat -c %a "$tmp/result.json") == 600 ]]
            jq -e 'type=="object" and length>0' "$tmp/result.json" >/dev/null
            "$CORE" router-v1 subscription/parser "$lib" metadata-extract-ui-json "$1" "$2" > "$tmp/plain"
            jq -e --slurpfile ui "$tmp/result.json" '.==$ui[0]' "$tmp/plain" >/dev/null ;;
        *-json) jq -e 'type=="object" and length>0' "$tmp/out" >/dev/null ;;
        normalized-skipped-warning) grep -q '2' "$tmp/out";grep -q '4' "$tmp/out" ;;
        parse-source-entry-tsv) grep -qi 'https://' "$tmp/out" ;;
    esac
}
cat >"$headers" <<'HEADERS'
HTTP/1.1 200
Profile-Title: older
unknown: ignore
profile-title: <b>Provider</b>
Content-Disposition: attachment; filename="folder/name\test.yaml"
announce: base64:SGVsbG8gV29ybGQ=
support-url: javascript:ignore
Announce-URL: https://one.test/a b
Subscription-userinfo: upload=12; download=3; total=10; expire=1730000000; TOTAL=bad
HEADERS
cat >"$body" <<'BODY'
# profile-title: body
// profile-web-page-url: https://p.test/
# subscription-refill-date: 1730172800
// support-url: https://two.test/
vless://private-value@test:443
BODY
check 0 metadata-headers-json "$headers"
check 0 metadata-body-json "$body"
check 0 metadata-extract-ui-json "$headers" "$body"
check 0 metadata-extract-ui-file "$headers" "$body"
base64 "$body" >"$tmp/base64"
check 0 metadata-extract-ui-file "$headers" "$tmp/base64"
echo '{"meta":{"serverDescription":"<b>Сервер</b> 👋"},"subscription-userinfo":"total=0; upload=11","profile-title":" base  title "}' >"$body"
check 0 metadata-ui-json "$body"
check 0 metadata-extract-ui-file "$headers" "$body"
: >"$headers"
: >"$body"
check 1 metadata-extract-ui-file "$headers" "$body"
echo '{"format":"clash-yaml","skipped":2,"placeholders":4}' >"$body"
check 0 normalized-skipped-warning "$body"
for source in 'https://a.test/private-value' ' HTTPS://[::1]:8443/s ' 'https://user@node/a?q#n'; do
    check 0 parse-source-entry-tsv "$source"
done
for source in '' 'file:///private-value' 'https://:8443/' 'https://[]/a' 'https://a/x|UA' 'https://a/a b'; do
    check 1 parse-source-entry-tsv "$source"
done
for url in 'https://a.test/' 'https://a.test/#plain' 'x://a/#%D0%90+%23%25' 'https://private-value/#%2B+'; do
    check 0 url-fragment "$url"
done
echo 'Native headers, metadata and source URL: PASS'
