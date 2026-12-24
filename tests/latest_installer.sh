#!/usr/bin/env bash
# Reuse a single downloaded installer across stable releases, without a network.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cd "$dir"
unset PROKOP_RELEASE_BASE_URL PROKOP_RELEASE_REPO
export PROKOP_OPENWRT_RELEASE="$dir/os" PATH="$dir:$PATH"
printf "DISTRIB_ARCH='aarch64_cortex-a53'\n" >os
cp "$root/install.sh" install.sh
cat >curl <<'SH'
#!/bin/sh
set -eu
while [ "$#" -gt 0 ]; do
    case "$1" in
        -o) shift; dest=$1 ;;
        https://*) url=$1 ;;
    esac
    shift
done
printf '%s\n' "$url" >>requests
case "$url" in
    https://asofwar.github.io/prokop/*) src=${url#https://asofwar.github.io/prokop/} ;;
    https://channel.test/sub/*) src=${url#https://channel.test/sub/} ;;
    https://github.com/owner/repo/releases/latest/download/SHA256SUMS) src=releases/3.10.0/SHA256SUMS ;;
    https://github.com/owner/repo/releases/download/*) src=releases/${url#*/download/} ;;
    *) echo "Unexpected URL $url" >&2; exit 1 ;;
esac
cp "${src%%\?*}" "$dest"
SH
chmod +x curl
publish() {
    local version=$1 name="prokop-core-$1-aarch64_cortex-a53"
    mkdir -p "releases/$version"
    (
        cd "releases/$version"
        # shellcheck disable=SC2016 # Expanded by the downloaded test worker.
        printf '#!/bin/sh\necho "%s"\nprintf "%%s\\n" "${PROKOP_RELEASE_BASE_URL:-github}" "$@"\n' "$version" >"$name"
        sha256sum "$name" >SHA256SUMS
    )
    printf '%s\n' "$version" >LATEST
}
reject() {
    if sh install.sh >executed 2>error || [[ -s executed ]]; then
        echo "Unsafe installer accepted $1" >&2
        exit 1
    fi
}
publish 3.2.1
sh install.sh --lang ru --bundle "two words" >executed
grep -Eq '^https://asofwar\.github\.io/prokop/LATEST\?t=[0-9]+$' requests
diff -u <(printf '%s\n' 3.2.1 https://asofwar.github.io/prokop install --lang ru --bundle "two words") executed
publish 3.10.0
sh install.sh >executed
diff -u <(printf '%s\n' 3.10.0 https://asofwar.github.io/prokop install) executed
PROKOP_RELEASE_BASE_URL=https://channel.test/sub/ sh install.sh >executed
diff -u <(printf '%s\n' 3.10.0 https://channel.test/sub install) executed
PROKOP_RELEASE_REPO=owner/repo sh install.sh >executed
diff -u <(printf '%s\n' 3.10.0 github install) executed
: >requests
PROKOP_RELEASE_BASE_URL=http://channel.test reject 'insecure channel'
[[ ! -s requests ]]
for invalid in 3.1.0-rc.1 3.0.1-dev.4 ../3.2.1 3.02.1 $'3.2.1\n3.10.0' '3.2.1?x' ''; do
    printf '%s\n' "$invalid" >LATEST
    reject "tag $invalid"
done
if grep -q '/releases/' requests; then echo 'fetched files for a bad version' >&2; exit 1; fi
publish 3.10.0
echo 'echo corrupt' >>releases/3.10.0/prokop-core-3.10.0-aarch64_cortex-a53
reject 'corrupt worker'
publish 3.10.0
cp releases/3.10.0/SHA256SUMS dup
cat dup >>releases/3.10.0/SHA256SUMS
reject 'duplicate digest'
printf "DISTRIB_ARCH='unsupported'\n" >os
reject 'unsupported arch'
grep -Fq 'unsupported' error
echo 'Stable installer followed releases and rejected invalid inputs'
