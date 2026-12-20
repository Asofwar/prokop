#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
export CORE TRACE
CORE=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$CORE"
lib="$PWD/prokop/files/usr/lib"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
TRACE="$tmp/trace"
headers="$tmp/headers"
body="$tmp/body"
cat >"$tmp/worker" <<'SH'
#!/bin/sh
# Exercise the standalone v1 protocol of a pre-router worker.
[ "$1" != router-v1 ] || exit 2
case "$*" in *private-value*) exit 99 ;; esac
"$CORE" "$@"
rc=$?
echo "$1:$rc" >>"$TRACE"
exit "$rc"
SH
chmod +x "$tmp/worker"
compare() {
    local cmd=$1 expected=$2 mode=$3 rc variant
    shift 3
    rm -f "$TRACE" "$tmp/old.json" "$tmp/new.json" "$tmp/router.json"
    for variant in old new router; do
        export PROKOP_RUST_CORE=off
        if [[ $variant == new ]]; then export PROKOP_RUST_CORE="$tmp/worker"; fi
        if [[ $variant == router ]]; then export PROKOP_RUST_CORE="$CORE"; fi
        local args=("$@")
        if [[ $mode == metadata-extract-ui-file ]]; then args+=("$tmp/$variant.json"); fi
        rc=0
        ucode -L "$lib" "$lib/subscription/parser.uc" "$mode" "${args[@]}" >"$tmp/$variant" || rc=$?
        [[ $rc == "$expected" ]] || { echo "$variant $mode: $rc" >&2; exit 1; }
    done
    [[ $(cat "$TRACE") == "$cmd:0" ]] || { echo "$cmd was not used by $mode" >&2; exit 1; }
    cmp "$tmp/old" "$tmp/new"
    cmp "$tmp/old" "$tmp/router"
    if [[ -e "$tmp/old.json" ]]; then
        cmp "$tmp/old.json" "$tmp/new.json"
        cmp "$tmp/old.json" "$tmp/router.json"
        [[ $(stat -c %a "$tmp/new.json") == 600 ]]
    else
        test ! -e "$tmp/new.json"
    fi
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
compare metadata-v1 0 metadata-headers-json "$headers"
compare metadata-v1 0 metadata-body-json "$body"
compare metadata-v1 0 metadata-extract-ui-json "$headers" "$body"
compare metadata-v1 0 metadata-extract-ui-file "$headers" "$body"
base64 "$body" >"$tmp/base64"
compare metadata-v1 0 metadata-extract-ui-file "$headers" "$tmp/base64"
echo '{"meta":{"serverDescription":"<b>Сервер</b> 👋"},"subscription-userinfo":"total=0; upload=11","profile-title":" base  title "}' >"$body"
compare metadata-v1 0 metadata-ui-json "$body"
compare metadata-v1 0 metadata-extract-ui-file "$headers" "$body"
: >"$headers"
: >"$body"
compare metadata-v1 1 metadata-extract-ui-file "$headers" "$body"
echo '{"format":"clash-yaml","skipped":2,"placeholders":4}' >"$body"
compare warning-v1 0 normalized-skipped-warning "$body"
for source in 'https://a.test/private-value' ' HTTPS://[::1]:8443/s ' 'https://user@node/a?q#n'; do
    compare source-v1 0 parse-source-entry-tsv "$source"
done
for source in '' 'file:///private-value' 'https://:8443/' 'https://[]/a' 'https://a/x|UA' 'https://a/a b'; do
    compare source-v1 1 parse-source-entry-tsv "$source"
done
for url in 'https://a.test/' 'https://a.test/#plain' 'x://a/#%D0%90+%23%25' 'https://private-value/#%2B+'; do
    compare fragment-v1 0 url-fragment "$url"
done
echo 'Rust/ucode headers, metadata and source URL: PASS'
