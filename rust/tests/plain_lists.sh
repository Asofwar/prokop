#!/usr/bin/env bash
# Check the file protocol against the package operations, including partial writes.
set -euo pipefail
cd "$(dirname "$0")/../.."
CORE=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$CORE"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
lib="$tmp/lib"
mkdir "$lib"
export PROKOP_LIB="$lib"
input="$tmp/list 'with spaces'"
rules() { "$CORE" router-v1 routing/rulesets "$lib" "$@"; }
reset() { rules create-source "$tmp/current"; }
compare() {
    local kind=$1 size=$2 expected=$3 key=domain_suffix code=0
    if [[ $kind == subnets ]]; then key=ip_cidr; fi
    cp "$tmp/current" "$tmp/before"
    "$CORE" import-v1 "$kind" "$key" "$size" quiet "$input" "$tmp/current" >"$tmp/reference" || code=$?
    [[ $code == "$expected" ]]
    if ((code)); then
        if rules import-plain-list "$input" "$tmp/current" "$key" "$kind" "$size"; then exit 1; fi
        cmp "$tmp/current" "$tmp/before"
    else
        rules import-plain-list "$input" "$tmp/current" "$key" "$kind" "$size"
        if jq -e '.accepted==0' "$tmp/reference" >/dev/null; then
            cmp "$tmp/before" "$tmp/current"
        else
            jq -e --slurpfile ref "$tmp/reference" '.==$ref[0].source' "$tmp/current" >/dev/null
        fi
    fi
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
printf '%s\n' '{"version":3,"rules":[{"domain":["prior.test"],"port":443},{"ip_cidr":["::1","::1"]}]}' >"$tmp/target"
rules import-plain-list "$input" "$tmp/target" domain domains 2 "$tmp/invalid" "$tmp/counts"
test -s "$tmp/invalid" && test -s "$tmp/counts"
rules patch-source "$tmp/target" domain '["other.test","x.test","new.test"]'
rules extract-ip-cidr "$tmp/target" "$tmp/ips"
grep -Fq '::1' "$tmp/ips"
jq -e '.rules[0].port==443 and any(.rules[].domain[]?;.=="new.test")' "$tmp/target" >/dev/null
echo 'Native plain lists: PASS'
