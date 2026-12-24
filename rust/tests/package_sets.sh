#!/usr/bin/env bash
# Offline harness. Only the package manager consumes the synthetic payloads.
set -euo pipefail
core=$(realpath "${1:?native core}")
# shellcheck source=rust/versions.sh
source "$(dirname "$0")/../versions.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
current=$("$core" --version | awk '{print $NF}')
previous=3.0.0-dev.4
arch=$(uname -m)
if [[ $arch = aarch64 ]]; then arch=aarch64_cortex-a53; fi
export PATH="$work/bin:$PATH" STATE="$work" PROKOP_OPENWRT_RELEASE="$work/os"
export PROKOP_UCI_CONFIG_DIR="$work/config" PROKOP_CONFIG_FILE="$work/config/prokop" PROKOP_RUNTIME_STATE_DIR="$work/run"
export PROKOP_OPKG_RECOVERY_DIR="$work/recovery" PROKOP_BACKUP_DIR="$work/backups" PROKOP_BIN="$work/prokop"
export PROKOP_SERVICE_INIT="$work/init" PROKOP_MANAGED_UPGRADE_SING_BOX_MARKER="$work/marker"
export PROKOP_RELEASE_BASE_URL=https://test.invalid PROKOP_RELEASE_REPO=Asofwar/prokop
mkdir -p bin config run installed
cat >bin/manager <<'SH'
#!/bin/sh
set -eu
cd "$STATE"
if [ -f query-failed ] && { [ "$1" = list ] || [ "$1" = list-installed ]; }; then exit 44; fi
case "$1" in
    print-architecture) echo "arch $ARCH 100"; exit;;
    --print-arch) echo "$ARCH"; exit;;
    update) echo update >>events; exit 1;;
    list-installed) for p in installed/*; do printf '%s - %s\n' "${p##*/}" "$(cat "$p")"; done; exit;;
    info) test -f "installed/$3"; exit;;
    list)
        if [ -n "${3:-}" ] && [ "$3" != --no-network ]; then
            test -e "installed/$3" && printf '%s-%s installed\n' "$3" "$(cat "installed/$3")"
        else
            for p in installed/*;do printf '%s-%s arch {prokop} [installed]\n' "${p##*/}" "$(cat "$p")";done
        fi
        exit;;
    del|remove) rm "installed/$2";exit;;
esac
if [ "$1" = add ] && [ "${REQUIRE_OFFLINE:-}" = 1 ]; then
    case " $* " in *" --no-network "*) :;; *) echo "unexpected network" >&2; exit 1;; esac
fi
if [ -e start-during-check ]; then touch up; fi
case " $* " in *" --noaction "*|*" --simulate "*) echo dry >>events; test ! -e fail-dry; exit;; esac
count=0
for f in "$@"; do
    case "$f" in
    *.ipk|*.apk)
        read -r p version <"$f"
        if [ "$count" -eq 0 ]; then test "$p" = prokop-core; fi
        count=$((count+1))
        echo "set $p $version" >>events
        echo "$version" >"installed/$p"
        if [ -e user-stop ]; then printf '42\nby=user\n' >run/stop.requested; fi
        if [ "$version" = "$NEXT" ] && [ -e fail ] && [ "$p" = prokop ]; then
            echo 'modified by a failing post-install script' >config/prokop
            exit 32
        fi
        if [ "$version" != "$NEXT" ] && [ -e fail-rollback ]; then exit 33; fi
        ;;
    esac
done
test "$count" -ge 3
SH
cat >init <<'SH'
#!/bin/sh
echo "$1" >>"$STATE/events"
case "$1" in
 stop)
   if [ -e "$STATE/run/start.retry" ]; then
       printf '42\nby=component\n' >"$STATE/run/stop.requested"
       rm -f "$STATE/run/start.retry"
   fi
   rm -f "$STATE/up"; test ! -e "$STATE/fail-stop" || exit 1 ;;
 start)
   if [ -f "$STATE/cancel-start" ]; then
       printf '43\nby=user\n' >"$STATE/run/stop.requested"
       exit 1
   fi
   if [ -f "$STATE/reject-new" ] && [ "$(cat "$STATE/installed/prokop")" = "$NEXT" ]; then exit 1; fi
   touch "$STATE/up"
   echo status=0 >"$STATE/run/start-result.$PROKOP_START_REQUEST" ;;
esac
SH
cat >prokop <<'SH'
#!/bin/sh
if [ -e "$STATE/up" ]; then echo '{"running":1}'; else echo '{"running":0}'; fi
SH
cat >bin/curl <<'SH'
#!/bin/sh
url=''
dest=''
while [ "$#" -gt 0 ]; do
  case "$1" in
    -o|--output) shift; dest=$1 ;;
    https://test.invalid/*) url=$1;;
  esac
  shift
done
[ -n "$url" ] && [ -n "$dest" ] || exit 1
cp "$STATE/${url##*/}" "$dest"
SH
printf '#!/bin/sh\necho 0\n' >bin/id
printf '#!/bin/sh\nexit 1\n' >bin/ubus
printf '#!/bin/sh\nexit 0\n' >bin/logger
cat >bin/df <<'SH'
#!/bin/sh
space=100000
if [ "$2" = "${NO_SPACE:-}" ]; then space=10; fi
echo "rootfs 110000 10000 $space 9% /"
SH
chmod +x bin/* init prokop
pkgs=(prokop-core prokop luci-app-prokop luci-i18n-prokop-ru)
export ARCH="$arch"
digest() { sha256sum "$1" | cut -d' ' -f1; }
internal() {
    package_versions "$1"
    if [[ $ext = ipk ]]; then echo "$IPK_INTERNAL_VERSION"; else echo "$APK_INTERNAL_VERSION"; fi
}
bundle() {
    local tag=$1 version file
    version=$(internal "$tag")
    files=()
    for package in "${pkgs[@]}"; do
        file="${package}_$tag.$ext"
        if [[ $package = prokop-core ]]; then file="${package}_${version}_$arch.$ext"; fi
        printf '%s %s\n' "$package" "$version" >"$file"
        files+=("$file")
    done
    sha256sum "${files[@]}" >SHA256SUMS
    tar -czf "prokop-$tag-$arch-$ext.tar.gz" SHA256SUMS "${files[@]}"
}
reset_case() {
    rm -f fail fail-stop fail-dry fail-rollback reject-new up user-stop cancel-start start-during-check run/stop.requested run/start.retry
    : >events
    printf "config settings 'settings'\n\toption test 'original'\n" >config/prokop
    for package in "${pkgs[@]}"; do internal "$previous" >"installed/$package"; done
}
assert_set() {
    local p
    for p in "${pkgs[@]}"; do test "$(cat "installed/$p")" = "$(internal "$1")"; done
    test ! -e recovery/pending
}
reject() {
    if "$@" >result 2>&1; then cat result; echo "unexpected success"; exit 1; fi
}
for ext in ipk apk; do
    if [[ $ext = ipk ]]; then
        ln -s manager bin/opkg
        os=24.10.6
    else
        ln -s manager bin/apk
        os=25.12.3
    fi
    printf "DISTRIB_ARCH='%s'\nDISTRIB_TARGET='x86/64'\nDISTRIB_RELEASE='%s'\n" "$arch" "$os" >os
    bundle "$previous"
    bundle "$current"
    NEXT=$(internal "$current")
    export NEXT
    old="$work/prokop-$previous-$arch-$ext.tar.gz"
    new="$work/prokop-$current-$arch-$ext.tar.gz"
    upgrade=("$core" install --offline --bundle "$new" --sha256 "$(digest "$new")" --previous "$old" --previous-sha256 "$(digest "$old")")
    reset_case
    export REQUIRE_OFFLINE=1
    for option in --lang=unknown --sing-box=unknown --mirror=https://mirror.invalid --recover; do
        reject "${upgrade[@]}" "$option"
    done
    reject "$core" install --offline --bundle "$new" --sha256 "$(digest "$new")"
    grep -Fiq 'rollback archive' result
    reject "$core" install --offline --bundle "$new" --sha256 "$(digest "$new")" --previous "$old" --previous-sha256 "$(digest "$new")"
    for path in /tmp /usr; do
        reject env NO_SPACE="$path" "${upgrade[@]}"
        grep -Fiq 'space' result
    done
    for release in 23.05.5 24.09.0 "$([[ $ext == ipk ]] && echo 25.12.3 || echo 24.10.6)"; do
        sed "s/$os/$release/" os >other
        reject env PROKOP_OPENWRT_RELEASE="$work/other" "${upgrade[@]}"
        grep -Fq 'Unsupported OpenWrt' result
    done
    test ! -e up
    assert_set "$previous"
    if grep -Eq '^(set |stop)' events; then exit 1; fi
    reset_case
    touch start-during-check
    "${upgrade[@]}"
    assert_set "$current"
    test -e up
    reset_case
    printf 'reason=start_deferred\nstop_request=41\n' >run/start.retry
    printf '41\nby=user\n' >run/stop.requested
    "${upgrade[@]}"
    test -e up
    test ! -e run/start.retry
    assert_set "$current"
    reset_case
    touch query-failed
    reject "${upgrade[@]}"
    grep -q 'installed package list' result
    if grep -Eq '^(set |stop)' events; then exit 1; fi
    rm query-failed
    reset_case
    touch up fail-stop
    reject "${upgrade[@]}"
    assert_set "$previous"
    test -e up
    reset_case
    touch fail-dry
    reject "${upgrade[@]}"
    assert_set "$previous"
    if grep -Eq '^(set |stop)' events; then exit 1; fi
    reset_case
    touch fail
    reject "${upgrade[@]}"
    assert_set "$previous"
    grep -q original config/prokop
    grep -Fq 'Previous release' result
    for recovery_entry in cli luci; do
        reset_case
        touch fail fail-rollback
        reject "${upgrade[@]}"
        test -s recovery/pending
        cp "recovery/core.$ext" intact
        printf X >>"recovery/core.$ext"
        rm fail fail-rollback
        recover=("$core" install --recover)
        if [ "$recovery_entry" = luci ]; then
            recover=("$core" cli component_action prokop install "$current")
        fi
        reject "${recover[@]}"
        grep -Fq 'checksum' result
        test -s recovery/pending
        cp intact "recovery/core.$ext"
        "${recover[@]}" >result || { cat result; exit 1; }
        assert_set "$previous"
        if [ "$recovery_entry" = luci ]; then
            jq -e --arg old "$previous" '.success and .status == "recovered" and .current_version == $old and .changed == 0 and (.message|contains("fresh invocation"))' result >/dev/null || { cat result; exit 1; }
        fi
    done
    reset_case
    touch up
    "${upgrade[@]}"
    assert_set "$current"
    test -e up
    test -s backups/configuration.tar.gz
    test "$(grep -c '^dry$' events)" = 2
    test "$(grep -c '^set ' events)" = 4
    reset_case
    touch up user-stop
    "${upgrade[@]}"
    assert_set "$current"
    test ! -e up
    ! grep -qx start events || exit 1
    reset_case
    touch up user-stop fail
    reject "${upgrade[@]}"
    assert_set "$previous"
    test ! -e up
    ! grep -qx start events || exit 1
    reset_case
    touch up cancel-start
    "${upgrade[@]}"
    assert_set "$current"
    test ! -e up
    test "$(grep -cx start events)" = 1
    reset_case
    touch up reject-new
    reject "${upgrade[@]}"
    assert_set "$previous"
    test -e up
    reset_case
    rm installed/luci-i18n-prokop-ru
    "${upgrade[@]}"
    test ! -e installed/luci-i18n-prokop-ru
    test ! -e up
    test "$(grep -c '^set ' events)" = 3
    reset_case
    rm installed/luci-i18n-prokop-ru
    "${upgrade[@]}" --lang ru
    assert_set "$current"
    echo "offline $ext installation, rollback and crash recovery passed"
    unset REQUIRE_OFFLINE
    # The LuCI catalog and the action must agree on the version, manager and
    # architecture. All downloads go through a fixture-only HTTPS endpoint.
    release() {
        local file=$1 tag=$2
        jq -nc --arg t "$tag" --arg name "${file##*/}" --arg sha "$(digest "$file")" \
            --argjson size "$(wc -c <"$file")" \
            '{tag_name:$t,prerelease:($t|contains("-")),html_url:("https://github.com/Asofwar/prokop/releases/tag/"+$t),
              assets:[{name:$name,sha256:$sha,size:$size,browser_download_url:("/releases/"+$t+"/"+$name)}]}'
    }
    reset_case
    release "$new" "$current" >new.json
    release "$old" "$previous" >old.json
    jq -s '{format:3,releases:[.[1],.[0],(.[0]|.tag_name="2.37.0"),(.[0]|.tag_name="3.0.0-dev.999"|.assets[0].sha256="")]}' new.json old.json >releases.json
    PROKOP_VERSION="$previous" "$core" cli prokop_releases >versions || { cat versions; exit 1; }
    jq -e --arg old "$previous" --arg next "$current" \
        '.success and [.releases[].version]==[$next,$old]' versions >/dev/null
    if [[ $current == *-rc.* ]]; then
        jq -e '[.releases[].channel] == ["rc","dev"]' versions >/dev/null
        PROKOP_VERSION="$current" "$core" cli prokop_releases >versions
        jq -e --arg rc "$current" '.success and .releases == [{version:$rc,channel:"rc"}]' versions >/dev/null
    fi
    if [[ $current == *-* ]]; then
        reject env PROKOP_VERSION=3.0.0 "$core" cli prokop_releases
    else
        PROKOP_VERSION="$current" "$core" cli prokop_releases >versions
        jq -e --arg stable "$current" '.success and .releases == [{version:$stable,channel:"stable"}]' versions >/dev/null
    fi
    reject env PROKOP_VERSION="$previous" "$core" cli component_action prokop install 2.37.0
    assert_set "$previous"
    PROKOP_VERSION="$previous" "$core" cli component_action prokop install "$current" >result || { cat result; exit 1; }
    jq -e '.success and .changed == 1' result >/dev/null || { cat result; exit 1; }
    assert_set "$current"
    echo "LuCI release catalog and component action for $ext passed"
    # A second online installation must not need a bundle or interrupt service.
    : >events
    echo 1.13.21-r2 >installed/sing-box-tiny
    touch up
    mv releases.json hidden.json
    "$core" install --sing-box stable >result || { cat result; exit 1; }
    grep -Fq "Prokop $current is already installed" result
    test ! -s events
    test -e up
    assert_set "$current"
    # Resume the missing sing-box step even when all Prokop packages are current.
    rm installed/sing-box-tiny
    reject "$core" install --sing-box tiny
    grep -Fq 'Failed to update package lists' result
    test "$(cat events)" = update
    test -e up
    assert_set "$current"
    : >events
    # An incomplete installation still needs the archive.
    rm installed/luci-app-prokop
    reject "$core" install --sing-box tiny
    grep -q 'No verified' result
    # An older channel must never implicitly downgrade a newer installation.
    for p in "${pkgs[@]}"; do internal 3.99.0 >"installed/$p"; done
    reject "$core" install
    grep -q 'newer' result
    test ! -s events
    test -e up
    assert_set 3.99.0
    mv hidden.json releases.json
    echo "Online $ext repeat and downgrade guards passed"
done
