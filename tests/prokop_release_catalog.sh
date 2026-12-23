#!/usr/bin/env bash
# Validate the catalog without downloading an asset. Both published layouts
# must select exactly one archive for the target ABI and package manager.
set -euo pipefail
mapfile -t targets < <(awk '{print $1}' "$(dirname "$0")/../rust/targets.txt")
(( ${#targets[@]} > 2 ))
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
export PROKOP_VERSION=3.0.0-dev.4 PROKOP_RELEASE_BASE_URL=https://mirror.test/prokop
export PROKOP_RELEASE_REPO=Asofwar/prokop PROKOP_OPENWRT_RELEASE="$work/openwrt_release"
export PROKOP_RUNTIME_STATE_DIR="$work/run" PATH="$work/bin:$PATH"
mkdir bin run
cat >bin/opkg <<'SH'
#!/bin/sh
echo "arch $ARCH 100"
SH
cat >bin/apk <<'SH'
#!/bin/sh
echo "$ARCH"
SH
chmod +x bin/*
check() {
    jq "$1" input >catalog
    "$PROKOP_RUST_CORE" router-v1 components/action /usr/lib/prokop \
        prokop-release-catalog-fixture "$work/catalog" "$ext" >out
    if ! jq -e --argjson expected "$2" 'map(.tag_name) == $expected' out >/dev/null; then
        echo "Bad result on $ARCH/$ext for filter $1" >&2
        cat out >&2
        exit 1
    fi
}
for ext in apk ipk; do
    for ARCH in "${targets[@]}" unknown_arch; do
        export ARCH
        printf "DISTRIB_ARCH='%s'\n" "$ARCH" >"$PROKOP_OPENWRT_RELEASE"
        jq -n --arg arch "$ARCH" --arg ext "$ext" '
          def asset($tag):
            ("prokop-"+$tag+"-"+$arch+"-"+$ext+".tar.gz") as $name |
            {name:$name,browser_download_url:("/releases/"+$tag+"/"+$name),size:1024,sha256:("a"*64)};
          def release($tag): {tag_name:$tag,assets:[asset($tag)]};
          {format:3,releases:[release("3.0.0-dev.6"),release("3.0.0")]}' >input
        if [[ $ARCH == unknown_arch ]]; then
            check '.' '[]'
            continue
        fi
        check '.' '["3.0.0","3.0.0-dev.6"]'
        [[ $ARCH == x86_64 || $ARCH == aarch64_cortex-a53 ]] || continue
        check '.releases | map(.assets[0] |= (.digest=("sha256:"+.sha256) | del(.sha256) |
            .browser_download_url=("https://github.com/Asofwar/prokop/releases/download"+(.browser_download_url|ltrimstr("/releases")))))' \
            '["3.0.0","3.0.0-dev.6"]'
        check '.releases[1].assets[0].browser_download_url |= "https://mirror.test/prokop"+.' '["3.0.0","3.0.0-dev.6"]'
        check '.releases[1].draft=true' '["3.0.0-dev.6"]'
        check '.releases[1].prerelease=true' '["3.0.0-dev.6"]'
        check '.releases += [.releases[0]]' '["3.0.0"]'
        check '.releases[0].assets += [.releases[0].assets[0]]' '["3.0.0"]'
        check '.releases[0].assets[0].browser_download_url |= "https://other.test"+.' '["3.0.0"]'
        check '.releases[0].assets[0].browser_download_url += "?arg=x"' '["3.0.0"]'
        check '.releases[0].assets[0].name |= sub("-[^-]+-[ia]pk";"-unknown-ipk")' '["3.0.0"]'
        check '.releases[0].assets[0].sha256="xyz"' '["3.0.0"]'
        check 'del(.releases[0].assets[0].sha256)' '["3.0.0"]'
        check '.releases[0].assets[0].size=9999999999' '["3.0.0"]'
        check '.releases[1].tag_name="2.37.0"' '["3.0.0-dev.6"]'
        PROKOP_VERSION=3.0.0 check '.' '["3.0.0"]'
        rc='(.releases[0] |= (walk(if type=="string" then gsub("dev[.]6";"rc.1") else . end) | .prerelease=true))'
        check "$rc" '["3.0.0","3.0.0-rc.1"]'
        PROKOP_VERSION=3.0.0-rc.1 check "$rc" '["3.0.0","3.0.0-rc.1"]'
        PROKOP_VERSION=3.0.0-rc.1 check '.' '["3.0.0"]'
        PROKOP_VERSION=3.0.0 check "$rc" '["3.0.0"]'
        check '.format=1' '[]'
        check 'del(.format)' '[]'
    done
done
echo 'Release catalog, target matching, integrity and channels passed'
