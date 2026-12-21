#!/usr/bin/env bash
# Build an inert source package for disposable migration guests. The old
# package's removal hook would release its guard and delete a managed unit.
set -euo pipefail
sdk=${SDK_DIR:?}
out=${1:?}
mkdir "$out"
out=$(cd "$out" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
root="$tmp/source"
mkdir -p "$root/CONTROL" "$root/usr/lib/forkop/killswitch" "$root/lib/upgrade/keep.d"
touch "$root/usr/lib/forkop/killswitch/runtime.uc"
printf '/etc/forkop/killswitch/\n' >"$root/lib/upgrade/keep.d/forkop-killswitch"
cat >"$root/CONTROL/control" <<'CONTROL'
Package: forkop
Version: 1.1.1-1
Architecture: all
Maintainer: Local test
Section: net
License: GPL-2.0-or-later
Description: Inert source package for an offline test
CONTROL
cat >"$root/CONTROL/prerm" <<'PRERM'
#!/bin/sh
echo ran >/lab/prerm
if [ -f /usr/lib/forkop/killswitch/runtime.uc ];then
    nft delete table inet ForkopKillswitch
    echo released >/lab/gap
fi
if grep -q 'Forkop managed sing-box service for binary variants' /etc/init.d/sing-box;then
    echo orphan >/lab/orphan
fi
exit 0
PRERM
chmod 755 "$root/CONTROL/prerm"
fakeroot "$sdk/ipk/scripts/ipkg-build" "$root" "$out"
mv "$out/forkop_1.1.1-1_all.ipk" "$out/forkop.ipk"
mv "$root/CONTROL" "$tmp/control"
mkdir -p "$root/lib/apk/packages"
printf '%s\n' /usr/lib/forkop/killswitch/runtime.uc /lib/upgrade/keep.d/forkop-killswitch >"$root/lib/apk/packages/forkop.list"
unshare -r "$sdk/apk/staging_dir/host/bin/apk" mkpkg --files "$root" --output "$out/forkop.apk" \
    -I name:forkop -I version:1.1.1-r1 -I arch:noarch -I 'description:Inert source package for an offline test' \
    -I license:GPL-2.0-or-later -I 'maintainer:Local test' -I origin:forkop -s "pre-deinstall:$tmp/control/prerm"
