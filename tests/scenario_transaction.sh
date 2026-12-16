#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
lib=$PWD/prokop/files/usr/lib
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export PROKOP_LIB="$tmp/lib" PROKOP_CONFIG_FILE="$tmp/prokop" PROKOP_UCI_STATE_FILE="$tmp/state"
export PROKOP_SCENARIO_DIR="$tmp/scenarios" PROKOP_UCI_BIN="$tmp/uci"
export CLI="${SCENARIO_TEST_UCI:-$PWD/tests/helpers/uci_cli/uci}"
export PATH="$tmp:$PATH"
mkdir -p "$tmp/lib/config"
cat >"$tmp/uci" <<'SH'
#!/bin/sh
[ "$1" != changes ] || exit 0
exec "$CLI" "$@"
SH
printf '#!/bin/sh\necho session\n' > "$tmp/ubus"
chmod +x "$tmp/uci" "$tmp/ubus"
# Only replace the snapshot boundary. Exercise real candidate editing and locking.
cat > "$tmp/lib/config/snapshots.uc" <<'UC'
let fs=require("fs");
if (ARGV[0]!="apply" || !fs.writefile(getenv("PROKOP_CONFIG_FILE"),fs.readfile(ARGV[1]))) exit(1);
print('{"status":"success"}');
UC
cat > "$tmp/prokop" <<'CFG'
config settings 'settings'
config section 'video'
 option action 'connection'
 option urltest_enabled '1'
config section 'ads'
 option action 'block'
 option enabled '0'
CFG
cat > "$tmp/state" <<'CFG'
prokop.settings=settings
prokop.video=section
prokop.video.action=connection
prokop.video.urltest_enabled=1
prokop.ads=section
prokop.ads.action=block
prokop.ads.enabled=0
CFG
scenario(){ ucode -L "$lib" "$lib/config/scenarios.uc" manage "$@"; }
scenario save test '[{"id":"video","action":"connection","options":{"scenario_group":"video-urltest-out"}},{"id":"ads","action":"block","options":{"enabled":"1"}}]'
preview=$(scenario preview test)
echo "$preview" | grep -q video-urltest-out
echo "config section 'dns'" >> "$tmp/prokop"
if scenario apply test "$preview"; then exit 1; fi
preview=$(scenario preview test)
scenario apply test "$preview"
get(){ "$CLI" -c "$tmp" -t "$tmp/save" get "prokop.$1"; }
mkdir "$tmp/save"
test "$(get video.scenario_group)" = video-urltest-out
test "$(get ads.enabled)" = 1
echo "prokop.settings.scenario_active=$(get settings.scenario_active)" >> "$tmp/state"
echo "prokop.video.scenario_group=video-urltest-out" >> "$tmp/state"
if scenario return; then exit 1; fi
sed -i 's/ads.enabled=0/ads.enabled=1/' "$tmp/state"
printf "config section 'later'\n option action 'dns'\n" >>"$tmp/prokop"
scenario return
test "$(get later.action)" = dns
test "$(get ads.enabled)" = 0
! grep -q scenario_group "$tmp/prokop"
