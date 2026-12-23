#!/usr/bin/env bash
# Exercise the native writers and both flush boundaries in a private mount namespace.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
WORK="$(mktemp -d)"
cleanup() {
  local rc=$?
  rm -rf "$WORK"
  exit "$rc"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }
ok() { printf 'OK: %s\n' "$1"; }

mkdir -p "$WORK/bin" "$WORK/sync"
export PROKOP_TEST_FLUSH="$WORK/bin/sync"
# sync: every call keeps a copy of the watched directories ($SYNC_WATCH) as
# they are at that moment in $SYNC_LOG/<n>/.
cat >"$WORK/bin/sync" <<'SH'
#!/bin/sh
n=$(( $(cat "$SYNC_LOG/count" 2>/dev/null || echo 0) + 1 ))
echo "$n" > "$SYNC_LOG/count"
for dir in $SYNC_WATCH; do
  mkdir -p "$SYNC_LOG/$n$dir"
  cp -a "$dir/." "$SYNC_LOG/$n$dir/" 2>/dev/null || true
done
exit 0
SH
printf '#!/bin/sh\nexit 0\n' >"$WORK/bin/logger"
chmod 0755 "$WORK/bin/"*
export PATH="$WORK/bin:$PATH" SYNC_LOG="$WORK/sync" SYNC_WATCH=""
export LIB WORK
# Nothing of this test lands in the host's runtime directory.
export PROKOP_RUNTIME_STATE_DIR="$WORK/run" PROKOP_NFT_SUBNET_CACHE_DIR="$WORK/run/nft-subnet-cache"

watch() { rm -rf "$WORK/sync"; mkdir -p "$WORK/sync"; SYNC_WATCH="$*"; }
sync_count() { cat "$WORK/sync/count" 2>/dev/null || echo 0; }

# flushed FILE LABEL: a flush saw the present content of FILE complete in
# another file next to it (its temporary copy) while FILE did not hold it
# yet, and the next flush saw FILE hold it and no copy of it left.
flushed() {
  local file=$1 label=$2 dir base n snap before="" after=""
  dir="$(dirname "$file")"
  base="$(basename "$file")"
  cp "$file" "$WORK/want"
  for ((n = 1; n <= $(sync_count); n++)); do
    snap="$WORK/sync/$n$dir"
    if [ -n "$before" ]; then
      if cmp -s "$snap/$base" "$WORK/want" && ! copy_in "$snap" "$base"; then after=$n; fi
      break
    fi
    cmp -s "$snap/$base" "$WORK/want" && continue
    if copy_in "$snap" "$base"; then before=$n; fi
  done
  [ -n "$before" ] || fail "$label: not flushed while complete in its temporary file, before the rename"
  [ -n "$after" ] || fail "$label: the rename was not flushed right after it"
}
# copy_in SNAP BASE: a file of SNAP other than BASE holds what $WORK/want holds.
copy_in() {
  local f
  for f in "$1"/* "$1"/.[!.]*; do
    [ -f "$f" ] && [ "${f##*/}" != "$2" ] && cmp -s "$f" "$WORK/want" && return 0
  done
  return 1
}

# rt_tables: the start adds the table name, the package removal removes it.
cat >"$WORK/bin/ip" <<'IP'
#!/bin/sh
case "$*" in
  "route list table prokop") echo 'local default dev lo scope host' ;;
  "-6 route list table prokop") echo 'local default dev lo metric 1024 pref medium' ;;
  "-4 rule list"|"-6 rule list") echo '105: from all fwmark 0x100000/0x100000 lookup prokop' ;;
esac
exit 0
IP
chmod 0755 "$WORK/bin/ip"
mkdir -p "$WORK/etc/iproute2"
RT="$WORK/etc/iproute2/rt_tables"
printf '%s\n' '255 local' '254 main' '200 vendor' >"$RT"
watch "$WORK/etc/iproute2"
"$PROKOP_RUST_CORE" router-v1 nft/apply "$LIB" ensure-tproxy-route-rule prokop 0x00100000 "$RT" || fail "the start could not name its table"
grep -Fxq '105 prokop' "$RT" || fail "the start did not name its table: $(cat "$RT")"
flushed "$RT" "rt_tables the start writes"
watch "$WORK/etc/iproute2"
PROKOP_RT_TABLES="$RT" "$PROKOP_RUST_CORE" router-v1 service/package "$LIB" remove-rt-tables-entry || fail "the package removal failed"
if grep -Fq prokop "$RT"; then fail "the package removal kept its table: $(cat "$RT")"; fi
flushed "$RT" "rt_tables the package removal writes"
[ -z "$(leftovers "$WORK/etc/iproute2")" ] || fail "rt_tables writers left: $(leftovers "$WORK/etc/iproute2")"
ok "rt_tables is flushed before and after the rename"

# The package feeds the mirror migration rewrites for a mirror the user opted
# in to (the dependency mirror is opt-in).
cat >"$WORK/bin/curl" <<'CURL'
#!/bin/sh
output=""
url=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -o) shift; output="$1" ;;
    */openwrt/forkop-platforms.tsv) url=platforms ;;
  esac
  shift
done
[ "$url" = platforms ] || exit 22
printf '%s\n' 'mediatek/filogic aarch64_cortex-a53 24.10.5 ipk' >"$output"
CURL
printf '#!/bin/sh\nexit 0\n' >"$WORK/bin/opkg"
chmod 0755 "$WORK/bin/curl" "$WORK/bin/opkg"
OPKG_ROOT="$WORK/opkg-root"
mkdir -p "$OPKG_ROOT/etc/opkg"
printf '%s\n' "DISTRIB_RELEASE='24.10.5'" "DISTRIB_TARGET='mediatek/filogic'" "DISTRIB_ARCH='aarch64_cortex-a53'" \
  >"$OPKG_ROOT/etc/openwrt_release"
FEEDS="$OPKG_ROOT/etc/opkg/distfeeds.conf"
printf '%s\n' 'src/gz openwrt_core https://downloads.openwrt.org/releases/24.10.5/targets/mediatek/filogic/packages' >"$FEEDS"
watch "$OPKG_ROOT/etc/opkg"
mkdir -p "$OPKG_ROOT/etc/config"
printf "config settings 'settings'\n option mirror_base_url 'https://mirror.example.test'\n" >"$OPKG_ROOT/etc/config/prokop"
PROKOP_MIGRATION_ROOT="$OPKG_ROOT" PROKOP_MIGRATION_APK_BIN="$WORK/bin/missing-apk" \
  PROKOP_MIGRATION_OPKG_BIN="$WORK/bin/opkg" PROKOP_MIGRATION_CURL_BIN="$WORK/bin/curl" \
  PROKOP_UCI_CONFIG_DIR="$OPKG_ROOT/etc/config" \
  "$PROKOP_RUST_CORE" router-v1 service/feeds /usr/lib/prokop reconcile ||
  fail "the mirror migration failed"
grep -Fq 'mirror.example.test' "$FEEDS" || fail "the mirror migration did not rewrite the feeds: $(cat "$FEEDS")"
flushed "$FEEDS" "the feeds the mirror migration rewrites"
ok "the mirror migration flushes the feeds before and after the rename"

# The managed sing-box init script, the kill-switch servers file dnsmasq
# reads at boot: in a mount namespace (/etc/init.d, a full overlay).
if ! unshare -rm true 2>/dev/null; then
  printf 'NOTE: no user and mount namespaces; the init script and full overlay checks are skipped\n'
else
  mkdir -p "$WORK/initd" "$WORK/run"
  printf 'extended-compressed\n' >"$WORK/variant"
  {
    printf '%s\n' 'prokop.settings=settings' "prokop.settings.config_path=$WORK/config.json"
    printf '%s\n' 'sing-box.main=sing-box' 'sing-box.main.enabled=1' 'sing-box.main.user=root'
    printf '%s\n' "sing-box.main.conffile=$WORK/config.json"
  } >"$WORK/uci.state"
  cat >"$WORK/initd.sh" <<'INITD'
set -e
mount --bind "$WORK/initd" /etc/init.d
PROKOP_UCI_STATE_FILE="$WORK/uci.state" PROKOP_UCI_LOG_FILE="$WORK/uci.log" PROKOP_RUNTIME_STATE_DIR="$WORK/run" \
  SB_VARIANT_STATE_FILE="$WORK/variant" "$PROKOP_RUST_CORE" router-v1 singbox/runtime "$LIB" configure-service
INITD
  watch "$WORK/initd"
  unshare -rm sh "$WORK/initd.sh" >"$WORK/initd.out" 2>&1 || fail "configure-service failed: $(cat "$WORK/initd.out")"
  grep -q 'Prokop managed sing-box service' "$WORK/initd/sing-box" || fail "the managed init script was not installed"
  [ "$(stat -c %a "$WORK/initd/sing-box")" = 755 ] || fail "the managed init script is not executable"
  flushed "$WORK/initd/sing-box" "the managed sing-box init script"
  ok "the managed init script is flushed before and after the rename"

  # A full overlay takes the small write of the servers file and keeps none
  # of it: the block list dnsmasq reads at boot must not become empty.
  mkdir -p "$WORK/ks"
  printf '%s\n' 'dhcp.@dnsmasq[0]=dnsmasq' 'dhcp.@dnsmasq[0].server=1.1.1.1' >"$WORK/ks-uci.state"
  printf '#!/bin/sh\nexit 0\n' >"$WORK/bin/dnsmasq-init"
  chmod 0755 "$WORK/bin/dnsmasq-init"
  cat >"$WORK/ks-full.sh" <<'KSFULL'
mount -t tmpfs -o size=16k tmpfs "$WORK/ks" || exit 90
printf 'server=/old.example/\n' >"$WORK/ks/dnsmasq.servers"
printf 'server=/example.com/\nserver=/example.net/\n' >"$WORK/ks/dns-blocked.servers"
dd if=/dev/zero of="$WORK/ks/fill" bs=1k 2>/dev/null
PROKOP_UCI_STATE_FILE="$WORK/ks-uci.state" KILLSWITCH_STATE_DIR="$WORK/ks" DNSMASQ_INIT="$WORK/bin/dnsmasq-init" \
  "$PROKOP_RUST_CORE" router-v1 dns/apply "$LIB" killswitch-refresh
cp "$WORK/ks/dnsmasq.servers" "$WORK/ks-full.after"
ls -A "$WORK/ks" >"$WORK/ks-full.list"
exit 0
KSFULL
  unshare -rm sh "$WORK/ks-full.sh" >"$WORK/ks-full.out" 2>&1 || fail "the full overlay run failed: $(cat "$WORK/ks-full.out")"
  [ "$(cat "$WORK/ks-full.after")" = 'server=/old.example/' ] ||
    fail "a full overlay replaced the kill-switch servers file with: '$(cat "$WORK/ks-full.after")'"
  [ "$(sort "$WORK/ks-full.list" | tr '\n' ' ')" = 'dns-blocked.servers dnsmasq.servers fill ' ] ||
    fail "a full overlay left a copy of the servers file: $(cat "$WORK/ks-full.list")"
  ok "a full overlay fails the servers file write and keeps the old one"
fi

# ---- 4. the other rare, critical writers ----------------------------------------

# The variant marker and the version of a binary sing-box variant, read on
# every start.
mkdir -p "$WORK/etc/prokop"
printf 'extended\n' >"$WORK/etc/prokop/sing-box-variant"
printf '1.11.0\n' >"$WORK/etc/prokop/sing-box-version"
watch "$WORK/etc/prokop"
SB_VARIANT_STATE_FILE="$WORK/etc/prokop/sing-box-variant" "$PROKOP_RUST_CORE" router-v1 singbox/runtime "$LIB" write-variant-marker extended-compressed ||
  fail "the variant marker could not be written"
[ "$(cat "$WORK/etc/prokop/sing-box-variant")" = extended-compressed ] || fail "the variant marker was not written"
flushed "$WORK/etc/prokop/sing-box-variant" "the sing-box variant marker"
watch "$WORK/etc/prokop"
SB_VERSION_STATE_FILE="$WORK/etc/prokop/sing-box-version" "$PROKOP_RUST_CORE" router-v1 singbox/runtime "$LIB" write-version-state 1.12.0 ||
  fail "the version state could not be written"
[ "$(cat "$WORK/etc/prokop/sing-box-version")" = 1.12.0 ] || fail "the version state was not written"
flushed "$WORK/etc/prokop/sing-box-version" "the sing-box version state"
[ -z "$(find "$WORK/etc/prokop" -name '*.tmp*' -printf '%f ')" ] || fail "the marker writers left a temporary file"
ok "the sing-box variant marker and version state are flushed before and after the rename"

# The managed sing-box init script that a component install
# (components/action) and the requirements check (config/validator)
# install: in a mount namespace with /etc/init.d of its own.
if unshare -rm true 2>/dev/null; then
  printf 'extended-compressed\n' >"$WORK/variant"
  for writer in action validator; do
    rm -rf "$WORK/initd-$writer"
    mkdir -p "$WORK/initd-$writer"
    cat >"$WORK/install-$writer.sh" <<'INSTALL'
set -e
mount --bind "$WORK/initd-$WRITER" /etc/init.d
if [ "$WRITER" = action ]; then
  "$PROKOP_RUST_CORE" router-v1 components/action "$LIB" install-managed-sing-box-service-fixture
else
  printf '#!/bin/sh\necho "sing-box version 1.12.0"\n' >"$WORK/bin/sing-box"
  printf '#!/bin/sh\nexit 0\n' >"$WORK/bin/nft"
  chmod 0755 "$WORK/bin/sing-box" "$WORK/bin/nft"
  : >"$WORK/validator-uci.state"
  PROKOP_UCI_STATE_FILE="$WORK/validator-uci.state" SB_VARIANT_STATE_FILE="$WORK/variant" \
    SB_VERSION_STATE_FILE="$WORK/etc/prokop/sing-box-version" TMPDIR="$WORK" \
    "$PROKOP_RUST_CORE" router-v1 config/validator "$LIB" check-requirements || true
fi
INSTALL
    watch "$WORK/initd-$writer"
    WRITER="$writer" unshare -rm sh "$WORK/install-$writer.sh" >"$WORK/install-$writer.out" 2>&1 ||
      fail "the $writer install of the init script failed: $(cat "$WORK/install-$writer.out")"
    grep -q 'Prokop managed sing-box service' "$WORK/initd-$writer/sing-box" ||
      fail "the $writer install did not write the managed init script: $(cat "$WORK/install-$writer.out")"
    [ "$(stat -c %a "$WORK/initd-$writer/sing-box")" = 755 ] || fail "the init script the $writer install writes is not executable"
    flushed "$WORK/initd-$writer/sing-box" "the init script the $writer install writes"
    [ -z "$(find "$WORK/initd-$writer" -name 'sing-box.*' -printf '%f ')" ] || fail "the $writer install left a copy of the init script"
  done
  ok "the init script of a component install and of the requirements check is flushed before and after the rename"
fi

printf 'durable_writers: PASS\n'
