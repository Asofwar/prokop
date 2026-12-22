#!/usr/bin/env bash
# Boot a disposable, offline guest. No loop devices, mounts or host networking.
set -euo pipefail
export LC_ALL=C
[[ $# == 3 ]] || { echo "Usage: $0 MODE IMAGE_DIRECTORY LOG_FILE" >&2; exit 2; }
mode=$1
image=$(realpath -e "$2")
log=$(realpath -m "$3")
[[ -f $image/base.img && ! -e $log && ! -L $log ]] || exit 2
case "$mode" in fresh|bench|live|remove|rollback|forkop|podkop-plus|v2|v2-live|v2-recover|v2-return) ;; *) exit 2 ;; esac
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
version=$(cat "$repo/RELEASE_VERSION")
build=$(realpath -e "${BUNDLES:-$repo/rust/target/openwrt-$version/bundles}")
old_version=${OLD_VERSION:-3.0.0-dev.8}
# shellcheck source=rust/versions.sh
source "$repo/rust/versions.sh"
package_versions "$version"
package_versions "$old_version"
previous=$(realpath -m "${OLD_BUNDLES:-$repo/rust/target/openwrt-$old_version/bundles}")
v2=$(realpath -m "${V2_PACKAGES:-$repo/dist/2.37.0}")
export SDK_DIR="${SDK_DIR:-$HOME/prokop/openwrt-sdk/extracted}"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
# Match the physical directory in /proc even when TMPDIR is a symlink.
cd -P "$tmp"
tmp=$PWD
debugfs -R 'dump /etc/openwrt_release os' "$image/base.img" 2>/dev/null
arch=$(sed -n "s/^DISTRIB_ARCH='\\([^']*\\)'$/\\1/p" os)
case "$arch" in
    x86_64|i386_pentium4|i386_pentium-mmx) board=x86 ;;
    aarch64_cortex-a53) board=raspi3b ;;
    aarch64_generic|arm_cortex-a15_neon-vfpv4) board=armsr ;;
    *) exit 2 ;;
esac
if grep -q "^DISTRIB_RELEASE='24\.10\." os; then ext=ipk
elif grep -q "^DISTRIB_RELEASE='25\.12\." os; then ext=apk
else exit 2; fi
verify() { (cd "$1" && sha256sum --quiet -c SHA256SUMS); }
digest() { sha256sum "$1" | cut -d' ' -f1; }
verify "$build"
new="$build/prokop-$version-$arch-$ext.tar.gz"
printf 'mode=%s\narch=%s\next=%s\nnewhash=%s\n' "$mode" "$arch" "$ext" "$(digest "$new")" >./env
# Keep debugfs commands independent of host names, spaces and shell quoting.
inject() {
    [[ -f $1 && $2 =~ ^[a-zA-Z0-9/._+~-]+$ ]] || { echo "Bad input $1" >&2; exit 2; }
    local name="file-${2//\//-}"
    ln -s "$1" "$name"
    echo "write $name $2"
}
{
    echo 'mkdir /lab'
    echo 'mkdir /lab/deps'
    echo 'mkdir /lab/dns'
    echo 'rm /etc/rc.local'
    inject "$here/rc.local" /etc/rc.local
    inject "$here/guest.sh" /lab/guest.sh
    inject "$repo/tests/helpers/nft_device_mac.sh" /lab/mac.sh
    inject "$build/prokop-core-$version-$arch" /lab/core
    inject "$new" /lab/new.tar.gz
    for pkg in "$image/deps"/*."$ext"; do
        case ${pkg##*/} in dnsmasq-full*|libgmp10*|libnettle8*) group=dns ;; *) group=deps ;; esac
        inject "$pkg" "/lab/$group/${pkg##*/}"
    done
    if [[ $mode == bench || ( $mode == live && ${PROFILE_LIVE:-0} == 1 ) ]]; then
        target=$(awk -v arch="$arch" '$1 == arch {print $2}' "$repo/rust/targets.txt")
        meter=${BENCH_METER:-$repo/rust/target/$target/release/examples/measure}
        pairs=${BENCH_PAIRS:-8}
        [[ $pairs =~ ^[1-9][0-9]?$ ]] || exit 2
        inject "$(realpath -e "$meter")" /lab/measure
        printf 'pairs=%s\n' "$pairs" >>./env
        if [[ $mode == live ]]; then
            inject "$repo/rust/benchmarks/live.sh" /lab/live.sh
        fi
    fi
    case "$mode" in
        bench)
            if [[ -z ${BENCH_BASE:-} ]]; then
                verify "$previous"
                BENCH_BASE="$previous/prokop-core-$old_version-$arch"
            fi
            printf 'old_version=%s\n' "$old_version" >>./env
            inject "$(realpath -e "$BENCH_BASE")" /lab/base
            inject "$repo/rust/benchmarks/compare.sh" /lab/compare.sh ;;
        live|remove|rollback|v2-return)
            verify "$previous"
            old="$previous/prokop-$old_version-$arch-$ext.tar.gz"
            printf 'oldhash=%s\nold_version=%s\n' "$(digest "$old")" "$old_version" >>./env
            inject "$old" /lab/old.tar.gz ;;
        forkop)
            bash "$here/source-package.sh" "$PWD/source" >&2
            inject "$PWD/source/forkop.$ext" "/lab/forkop.$ext" ;;
    esac
    case "$mode" in
        v2|v2-live|v2-recover|v2-return)
            verify "$v2"
            echo 'mkdir /lab/v2'
            for pkg in "$v2"/*."$ext"; do inject "$pkg" "/lab/v2/${pkg##*/}"; done ;;
    esac
    echo 'write env /lab/env'
} >commands

cp --sparse=always "$image/base.img" test.img
[[ $(stat -c %s test.img) -lt 536870912 ]]
truncate -s 512M test.img
e2fsck -fp test.img || [[ $? == 1 ]]
resize2fs test.img 512M
debugfs -w -f commands test.img >debug.log 2>&1
if grep -Ei 'not found|no (such|space)|already exists|short read|while (opening|allocating)|error|invalid|failed|usage:' debug.log; then exit 2; fi
debugfs -R 'dump /lab/env check.env' test.img 2>/dev/null
cmp check.env env
if [[ $board == x86 ]]; then
    drive=virtio rootdev=vda
    # OpenWrt x86/legacy ships ata_piix but no virtio-blk driver.
    if [[ $arch == i386_pentium-mmx ]]; then drive=ide rootdev=sda; fi
    args=(qemu-system-x86_64 -m 768 -smp 2 -cpu max -kernel "$image/kernel"
        -drive "file=test.img,if=$drive,format=raw"
        -append "console=ttyS0,115200 root=/dev/$rootdev rootwait rootfstype=ext4 rw noinitrd no_timer_check panic=-1 prokop_qa=1")
elif [[ $board == armsr ]]; then
    if [[ $arch == aarch64_generic ]]; then emulator=qemu-system-aarch64 cpu=cortex-a57
    else emulator=qemu-system-arm cpu=cortex-a15; fi
    args=("$emulator" -M virt -m 768 -smp 2 -cpu "$cpu" -kernel "$image/kernel"
        -drive "file=test.img,if=virtio,format=raw"
        -append 'console=ttyAMA0,115200 root=/dev/vda rootwait rootfstype=ext4 rw noinitrd panic=-1 prokop_qa=1')
else
    cp "$image/bcm2710-rpi-3-b.dtb" vm.dtb
    fdtput -t s vm.dtb /soc/mmc@7e202000 status disabled
    fdtput -t s vm.dtb /soc/mmc@7e300000 status okay
    fdtput -t s vm.dtb /soc/mmcnr@7e300000 status disabled
    fdtput -t s vm.dtb /soc/watchdog@7e100000 status disabled
    fdtput -d vm.dtb /soc/mmc@7e300000 dmas
    fdtput -d vm.dtb /soc/mmc@7e300000 dma-names
    fdtput -t s vm.dtb /chosen stdout-path /soc/serial@7e201000:115200n8
    fdtput -t s vm.dtb /aliases serial0 /soc/serial@7e215040
    fdtput -t s vm.dtb /aliases serial1 /soc/serial@7e215040
    args=(qemu-system-aarch64 -M raspi3b -action watchdog=none -dtb vm.dtb -kernel "$image/kernel"
        -drive "file=test.img,if=sd,format=raw"
        -append 'earlycon=pl011,0x3f201000 console=ttyAMA0,115200 root=/dev/mmcblk2 rootwait rootfstype=ext4 rw noinitrd panic=-1 prokop_qa=1')
fi
args+=(-nodefaults -display none -serial stdio -no-reboot -monitor none -nic none -accel "tcg,thread=multi")
if [[ $board == raspi3b ]]; then args+=(-serial file:aux.log); fi
limit=900
if [[ $mode == bench ]]; then limit=3600; fi
timeout -k 5 "$limit" "${args[@]}" >"$log" 2>&1 &
pid=$!
# The raspi3b board can hang after either reboot message. Only stop our
# own VM after the guest finished writing the test result.
while kill -0 "$pid" 2>/dev/null; do
    if [[ -f $log ]] && grep -aqE '^LAB (PASSED|FAILED)' "$log" &&
        grep -aqE 'System halted|reboot: Restarting system' "$log" &&
        [[ $(readlink "/proc/$pid/cwd") == "$PWD" ]]; then
        kill -TERM "$pid" 2>/dev/null || true
        break
    fi
    sleep 1
done
wait "$pid" || true
if [[ $(grep -ac '^LAB PASSED' "$log") != 1 ]] || grep -aq '^LAB FAILED' "$log"; then
    tail -20 "$log"
    exit 1
fi
printf 'PASS %s %s %s\n' "$mode" "$arch" "$ext"
