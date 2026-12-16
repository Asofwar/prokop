#!/usr/bin/env bash
# Use the same ucode entry point for both measurements. Include worker startup.
set -euo pipefail
cd "$(dirname "$0")/../.."
core=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$core"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cp "$core" "$tmp/core"
cp -R prokop/files/usr/lib "$tmp/lib"
lib="$tmp/lib"
mod="$lib/routing/rulesets.uc"
export PROKOP_LIB="$lib"
for kind in domains subnets; do
    if [[ $kind == domains ]]; then
        key=domain_suffix
        awk 'BEGIN{for (i=50000;i>0;i--) print "host" i%40000 ".EXAMPLE.org"}' >"$tmp/input"
    else
        key=ip_cidr
        awk 'BEGIN{for (i=50000;i>0;i--) {j=i%40000; printf "10.%d.%d.0/24\n",int(j/256),j%256}}' >"$tmp/input"
    fi
    for mode in off "$tmp/core"; do
        export PROKOP_RUST_CORE="$mode"
        ucode -L "$lib" "$mod" create-source "$tmp/out"
        /usr/bin/time -f "$kind ${mode##*/} %e s %M KiB" ucode -L "$lib" "$mod" \
            import-plain-list "$tmp/input" "$tmp/out" "$key" "$kind" 5000
        if [[ $mode == off ]]; then
            cp "$tmp/out" "$tmp/before"
        else
            cmp "$tmp/out" "$tmp/before"
            sha256sum "$tmp/out"
        fi
    done
done
