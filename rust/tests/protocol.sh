#!/usr/bin/env bash
# Malformed private requests must fail quietly, without a partial reply.
set -euo pipefail
cd "$(dirname "$0")/../.."
CORE=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$CORE"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
lib="$tmp/lib"
mkdir "$lib"
export PROKOP_LIB="$lib"
reject() {
    local rc=0
    timeout 4 "$CORE" "$@" >"$tmp/reply" 2>"$tmp/err" || rc=$?
    if [[ $rc == 0 || $rc == 124 ]] || grep -qvx ready "$tmp/reply" || grep -q private-sentinel "$tmp/err"; then
        echo "invalid failure mode on $1 ($rc)" >&2
        exit 1
    fi
}
for op in source-v1 serialize-v1 link-v1 fragment-v1;do
    printf 'private-sentinel' | reject "$op" 16384
    reject "$op" -1 </dev/null
done
printf '{"outbounds":["private-sentinel"' >"$tmp/invalid"
reject share-v1 file "$tmp/invalid"
reject validate-v1 "$tmp/invalid"
reject aliases-v1 "$tmp/invalid"
reject router-v1 missing "$lib" fake
reject router-v1 service/state relative fake
reject router-v1 supports config/migration extra
echo 'Native input protocol: PASS'
