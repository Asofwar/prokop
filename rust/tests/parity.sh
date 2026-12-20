#!/usr/bin/env bash
# Compare the production entry point, including all files visible to callers.
set -euo pipefail
cd "$(dirname "$0")/../.."
core=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$core"
lib="$PWD/prokop/files/usr/lib"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export CORE="$core" TRACE="$tmp/trace"
cat >"$tmp/worker" <<'SH'
#!/bin/sh
# Exercise the standalone v1 protocol of a pre-router worker.
[ "$1" != router-v1 ] || exit 2
"$CORE" "$@"
rc=$?
echo "$rc" >>"$TRACE"
exit "$rc"
SH
chmod +x "$tmp/worker"
input="$tmp/list 'with spaces'"
rules() {
    ucode -L "$lib" "$lib/routing/rulesets.uc" "$@"
}
reset() {
    rules create-source "$tmp/ref"
    cp "$tmp/ref" "$tmp/new"
    cp "$tmp/ref" "$tmp/router"
}
compare() {
    local kind=$1 size=$2 expected=$3 key=domain_suffix
    if [[ $kind == subnets ]]; then key=ip_cidr; fi
    : >"$TRACE"
    PROKOP_RUST_CORE=off rules import-plain-list "$input" "$tmp/ref" "$key" "$kind" "$size"
    PROKOP_RUST_CORE="$tmp/worker" rules import-plain-list "$input" "$tmp/new" "$key" "$kind" "$size"
    cmp "$tmp/ref" "$tmp/new"
    if [[ $expected == 3 ]]; then
        # An unsupported input is rejected without touching the live set.
        cp "$tmp/router" "$tmp/before"
        if PROKOP_RUST_CORE="$core" rules import-plain-list "$input" "$tmp/router" "$key" "$kind" "$size"; then exit 1; fi
        cmp "$tmp/router" "$tmp/before"
    else
        PROKOP_RUST_CORE="$core" rules import-plain-list "$input" "$tmp/router" "$key" "$kind" "$size"
        cmp "$tmp/ref" "$tmp/router"
    fi
    test "$(cat "$TRACE")" = "$expected" || { echo "expected worker exit $expected, got $(cat "$TRACE")" >&2; exit 1; }
}
reset
printf '  Z.test \r\n.a.Example\nz.TEST\n' >"$input"
compare domains 3 0
printf 'test\nZ.Test\na.test\na.test\n' >"$input"
compare domains 2 0
reset
printf 'Z.test\nA.test\nZ.test\nB.test\n' >"$input"
compare domains 3 0
printf '192.0.2.1\n192.0.2.1/24\n10.0.0.1.\n01.2.3.4\n::/0\n::1\n2001:DB8::1/128\n::/129\n1.2.3.4/01\n::/0\n' >"$input"
compare subnets 2 0
reset
printf '\n# ignored\n*.example\nbad_label\ntest.\n' >"$input"
compare domains 5000 0
printf 'пример.рф\n.ПРИМЕР.РФ\nExample.ORG\nİ.ß\nאב.é\nх\u200bост\n😀\n-abc\n' >"$input"
compare domains 5000 0
reset
# Every code point in Prokop's pinned Unicode case mapping reference.
node -e 'for (const cp of Object.keys(require("./tests/fixtures/uts46_case_mappings.json").mappings))
    console.log("a" + String.fromCodePoint(parseInt(cp, 16)) + "z.Пример");' >"$input"
compare domains 5000 0
reset
printf 'first.example\0truncated\n' >"$input"
compare domains 5000 3
printf '::ffff:192.0.2.1\n::1/0128\n' >"$input"
compare subnets 5000 0
reset
awk 'BEGIN {for(i=12000;i>0;i--)print "node" i%7000 ".EXAMPLE"}' >"$input"
compare domains 5000 0
reset
awk 'BEGIN {for(i=12000;i>0;i--)printf "10.%d.%d.0/24\n",int(i/256),i%256}' >"$input"
compare subnets 5000 0
reset
printf 'first.example\ninvalid..test\n' >"$input"
compare domains 1 0
printf 'first.example\n-last.example\n' >"$input"
compare domains 1 0

# Existing nonempty source, arbitrary matcher key, block and error reports.
printf 'x.test\n*.bad\nx.test\ny.test\n' >"$input"
: >"$TRACE"
for variant in ref new router; do
    printf '%s\n' '{"version":3,"rules":[{"domain":["prior.test"],"port":443},{"ip_cidr":["::1","::1"]}]}' >"$tmp/$variant"
    export PROKOP_RUST_CORE=off
    if [[ $variant == new ]]; then export PROKOP_RUST_CORE="$tmp/worker"; fi
    if [[ $variant == router ]]; then export PROKOP_RUST_CORE="$core"; fi
    rules import-plain-list "$input" "$tmp/$variant" domain domains 2 "$tmp/$variant.i" "$tmp/$variant.c"
    rules patch-source "$tmp/$variant" domain '["other.test","x.test","new.test"]'
    rules extract-ip-cidr "$tmp/$variant" "$tmp/$variant.ips"
done
for suffix in '' .i .c .ips; do cmp "$tmp/ref$suffix" "$tmp/new$suffix"; cmp "$tmp/ref$suffix" "$tmp/router$suffix"; done
[[ $(cat "$TRACE") == $'0\n0\n0' ]]
unset PROKOP_RUST_CORE

# A helper with a broken protocol or non-zero exit must not partially merge.
printf 'x.test\n*.bad\nx.test\ny.test\n' >"$input"
cat >"$tmp/worker" <<'SH'
#!/bin/sh
# Exercise the standalone v1 protocol of a pre-router worker.
[ "$1" != router-v1 ] || exit 2
echo called >>"$TRACE"
echo "$REPLY_JSON"
exit "$REPLY_STATUS"
SH
reset
export REPLY_STATUS=0 REPLY_JSON='{"version":1,"kind":"import","key":"domain_suffix","accepted":2,"source":{},"counts":[],"invalid":[]}'
compare domains 2 called
export REPLY_STATUS=1 REPLY_JSON='{"version":1,"kind":"import","key":"domain_suffix","accepted":1,"source":{"rules":[{"domain_suffix":["wrong"]}]},"counts":[],"invalid":[]}'
compare domains 2 called
: >"$TRACE"
PROKOP_RUST_CORE="$tmp/worker" rules import-plain-list "$input" "$tmp/new" domain_suffix domains 2 "$tmp/invalid" "$tmp/counts"
test "$(cat "$TRACE")" = called
cmp "$tmp/invalid" <(printf '*.bad\n')
cmp "$tmp/counts" <(printf '2\n1\n')
echo 'Rust/ucode parity: PASS'
