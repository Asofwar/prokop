#!/usr/bin/env bash
# Measure a native worker, optionally comparing against a second Rust build.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "$0")/../.."
core=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$core"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cp "$core" "$tmp/core"
lib="$tmp/lib"
export PROKOP_LIB="$lib"
variants=(core)
if [[ -n ${2:-} ]]; then
    cp "$(realpath "$2")" "$tmp/baseline"
    variants=(baseline core)
    if [[ ${PROKOP_BENCH_CORE_FIRST:-0} == 1 ]]; then variants=(core baseline); fi
fi
compare() {
    if [[ -x $tmp/baseline ]]; then cmp "$tmp/baseline.$1" "$tmp/core.$1"; fi
}

# GNU time rounds elapsed time to 10 ms. Read the Bash 5 clock around
# the same invocation for both modes, even on fast subsecond operations.
measure() {
    # Keep /proc sampling out of the timing and single-process RSS runs.
    if [[ -n ${PROKOP_BENCH_PSS:-} ]]; then
        "$PROKOP_BENCH_PSS" "$@"
        return
    fi
    local label="$1" start elapsed
    shift
    start=${EPOCHREALTIME/./}
    /usr/bin/time -o "$tmp/rss" -f '%M' "$@"
    elapsed=$(( ${EPOCHREALTIME/./} - start ))
    ((elapsed > 0))
    printf '%s %d.%06d s %s KiB\n' "$label" "$((elapsed / 1000000))" \
        "$((elapsed % 1000000))" "$(<"$tmp/rss")" >&2
}
for kind in domains subnets; do
    if [[ $kind == domains ]]; then
        key=domain_suffix
        awk 'BEGIN{for (i=50000;i>0;i--) print "host" i%40000 ".EXAMPLE.org"}' >"$tmp/input"
    else
        key=ip_cidr
        awk 'BEGIN{for (i=50000;i>0;i--) {j=i%40000; printf "10.%d.%d.0/24\n",int(j/256),j%256}}' >"$tmp/input"
    fi
    for variant in "${variants[@]}"; do
        worker="$tmp/$variant"
        "$worker" router-v1 routing/rulesets "$lib" create-source "$tmp/out"
        measure "$kind $variant" "$worker" router-v1 routing/rulesets "$lib" \
            import-plain-list "$tmp/input" "$tmp/out" "$key" "$kind" 5000
        if [[ $variant == "${variants[0]}" ]]; then
            cp "$tmp/out" "$tmp/before"
        else
            cmp "$tmp/out" "$tmp/before"
            sha256sum "$tmp/out"
        fi
    done
done

# Pre-generate the inputs. The benchmark never makes a network request.
awk 'BEGIN { for (i=1;i<=20000;i++) {
    print "Node" i ".EXAMPLE.org # comment"
    printf "10.%d.%d.0/24\n",int(i/256),i%256
}}' >"$tmp/mixed"
awk 'BEGIN {
    print "{\"version\":3,\"rules\":[{\"ip_cidr\":["
    for (i=40000;i>0;i--)
        printf "\"10.%d.%d.0/24\"%s",int(i/256),i%256,(i>1?",":"")
    print "],\"port\":[80,443]}]}"
}' >"$tmp/rules"
for order in 0 1; do
    awk -v reverse="$order" 'BEGIN {
        print "{\"outbounds\":["
        for (i=1;i<=5000;i++) {
            n=reverse ? 5001-i : i
            printf "{\"type\":\"trojan\",\"tag\":\"tag-%d-%d\",\"server\":\"node%d.test\",\"server_port\":443,\"tls\":{\"enabled\":true,\"alpn\":[\"h2\",\"http/1.1\"]}}%s",n,reverse,n,(i<5000?",":"")
        }
        print "]}"
    }' >"$tmp/nodes$order"
done
awk 'BEGIN {
    for (i=1;i<=5000;i++)
        printf "vless://id%d@node%d.test:443?security=tls&type=ws&path=%%2Fstream&alpn=h2#Node%%20%d\n",i,i,i
}' >"$tmp/uris"
# Compare a real refresh against a previous cache, including preserving
# aliases and the decision to leave the applied server order in place.
echo 'profile-title: Example' >"$tmp/headers"
"$tmp/core" router-v1 subscription/parser "$lib" normalize-content "$tmp/uris" "$tmp/previous"
for variant in "${variants[@]}"; do
    worker="$tmp/$variant"
    measure "mixed $variant" "$worker" router-v1 nft/apply "$lib" \
        split-domain-subnet-file "$tmp/mixed" "$tmp/$variant.domains" "$tmp/$variant.subnets"
    measure "nft $variant" "$worker" router-v1 routing/rulesets "$lib" \
        extract-ip-cidr-nft "$tmp/rules" "$tmp/$variant.u" "$tmp/$variant.s" '[]' '[]' capture
    measure "normalize $variant" "$worker" router-v1 subscription/parser "$lib" \
        normalize-content-validated "$tmp/uris" "$tmp/$variant.uris"
    measure "prepare $variant" "$worker" prepare-v1 without-names 16777216 headers \
        "$tmp/uris" "$tmp/headers" "$tmp/previous" >"$tmp/$variant.prepared"
    tail -1 "$tmp/$variant.prepared" | jq -e '.kind=="prepare" and .unchanged' >/dev/null
    measure "subscription $variant" "$worker" router-v1 subscription/parser "$lib" \
        runtime-outbounds-equal "$tmp/nodes0" "$tmp/nodes1" without-names
done
for suffix in domains subnets u s uris prepared; do compare "$suffix"; done
[[ $(wc -l <"$tmp/core.s") == 80000 ]]
[[ $(wc -l <"$tmp/core.domains") == 20000 && $(wc -l <"$tmp/core.subnets") == 20000 ]]
echo 'Benchmark output checks: PASS'

# Verify that the fixture reaches the generated rules, even if both
# versions ever start ignoring the same input field.
for count in 50 250; do
    jq -nc --argjson count "$count" '{
        settings:{log_level:"error"},
        section:[range(1;$count+1) as $s | {
            ".name":"bench\($s)", ".type":"section", enabled:"1", action:"block",
            domain_suffix:[range(1;41) | "host\(.).s\($s).example.test"]
        }]
    }' >"$tmp/fixture"
    for variant in "${variants[@]}"; do
        worker="$tmp/$variant"
        measure "generate-$count $variant" "$worker" router-v1 singbox/generator "$lib" \
            generate-config-fixture "$tmp/fixture" "$tmp/$variant.json" 127.0.0.1 0 1 '' 1.14.1
        jq -eSc --argjson n "$count" \
            'select(([.. | strings | select(endswith(".example.test"))] | unique | length) == $n*40)' \
            "$tmp/$variant.json" >"$tmp/$variant.sorted"
    done
    compare sorted
    echo "Config generation ($count sections): PASS"
done

# A local rule set shared by routing and the autotuner. Include an unrelated
# CIDR array and require both the paginated list and the sample to match.
cat >"$tmp/prokop" <<'UCI'
config section 'a'
    option action 'zapret'
config autotune_target 'list'
    option rule_set 'bench'
    option sample '8'
UCI
export PROKOP_AUTOTUNE_SINGBOX_CONFIG="$tmp/sing-box.json" PROKOP_CONFIG_FILE="$tmp/prokop"
export PROKOP_AUTOTUNE_STATE_FILE="$tmp/missing" PROKOP_AUTOTUNE_APPLY_STATE="$tmp/missing"
cat >"$tmp/sing-box.json" <<JSON
{"route":{"rule_set":[{"type":"local","tag":"bench","format":"source","path":"$tmp/source.json"}],
"rules":[{"action":"route","rule_set":["bench"],"outbound":"a-out"}]}}
JSON
awk 'BEGIN{
   printf "{\"version\":3,\"rules\":[{\"domain_suffix\":["
   for(i=250000;i>0;i--)printf "\"bench%d.test\"%s",i,(i>1?",":"")
   printf "],\"ip_cidr\":["
   for(i=250000;i>0;i--)printf "\"10.%d.%d.%d/32\"%s",int(i/65536),int(i/256)%256,i%256,(i>1?",":"")
   print "]}]}"
}' >"$tmp/source.json"
wc -c "$tmp/source.json"
for variant in "${variants[@]}"; do
    export PROKOP_AUTOTUNE_STATE_DIR="$tmp/run-$variant"
    worker="$tmp/$variant"
    measure "list-domains $variant" "$worker" router-v1 autotune/manager "$lib" list-domains bench \
        | jq -ceS 'select(.total==250000 and .truncated and (.domains|length)==2000)' >"$tmp/$variant.domains.json"
    measure "list-sample $variant" "$worker" router-v1 autotune/manager "$lib" status \
        | jq -ceS '.targets[0].list | select(.total==250000 and (.members|length)==8)' >"$tmp/$variant.sample.json"
done
compare domains.json
compare sample.json
echo 'Rule list and deterministic sample: PASS'
