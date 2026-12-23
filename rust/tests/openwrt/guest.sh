#!/bin/sh
set -eu
# Disposable QEMU guests only. Refuse a normal boot even if /lab exists.
grep -qw 'prokop_qa=1' /proc/cmdline || exit 2
cd /lab
# shellcheck disable=SC1091
. ./env
: "${mode:?}" "${arch:?}" "${ext:?}" "${newhash:?}"
case "$mode" in
    fresh|bench|v2|v2-live|v2-recover|v2-return|live|remove|rollback|forkop|podkop-plus) ;;
    *) exit 2 ;;
esac
chmod 755 core
expected_version=$(./core --version | cut -d' ' -f2)
export expected_version
fail() {
    echo "ERROR: $*"
    logread | grep -iE 'prokop:|prokop\[' | tail -90
    logread | grep -iE 'prokop|sing-box' | tail -26
    exit 1
}
echo "STAGE boot $mode $arch $ext $expected_version"
./core --version
if [ "$ext" = apk ]; then
    apk --print-arch
    : > /etc/apk/repositories
    mv /etc/apk/repositories.d/distfeeds.list /lab/distfeeds
    apk --allow-untrusted --no-network --repositories-file /dev/null add /lab/deps/*.apk >/lab/add.log 2>&1 || { tail -30 /lab/add.log; fail deps; }
else
    mv /etc/opkg/distfeeds.conf /lab/distfeeds
    : >/etc/opkg/distfeeds.conf
    opkg install /lab/deps/*.ipk >/lab/add.log 2>&1 || { tail -30 /lab/add.log; fail deps; }
fi
/etc/init.d/sing-box stop || :
/etc/init.d/sing-box disable || :
sing-box version |head -1
./core install --verify-only --bundle /lab/new.tar.gz --sha256 "$newhash" || fail verify
echo "STAGE dependency verification complete"

version(){
    if [ "$mode" != rollback ];then /usr/libexec/prokop-core --version;fi
    prokop show_version
    uci -q get prokop.settings.config_version
    [ -f /etc/config/prokop ]
    [ -z "$(find /usr/lib/prokop -name '*.uc' 2>/dev/null)" ]
    for svc in prokop prokop-killswitch prokop-torrserver;do
        if /etc/init.d/$svc enabled; then echo "$svc enabled";else echo "$svc disabled";fi
    done
}
prepare_meter() {
    chmod 755 /lab/measure
    root=/sys/fs/cgroup
    if [ ! -f "$root/cgroup.controllers" ]; then
        root=/tmp/cgroup
        mkdir -p "$root"
        [ -f "$root/cgroup.controllers" ] || mount -t cgroup2 none "$root" || fail cgroup2
    fi
    grep -qw memory "$root/cgroup.controllers" || fail "memory controller"
    echo +memory >"$root/cgroup.subtree_control" || fail "memory accounting"
}
profile_live() {
    [ -f /lab/live.sh ] || return 0
    prepare_meter
    sh /lab/live.sh "$1" "${pairs:?}" "$root" || fail "running profile $1"
}
if [ "$mode" = fresh ] || [ "$mode" = bench ]; then
    ./core install --offline --bundle /lab/new.tar.gz --sha256 "$newhash" --lang ru || fail fresh
    version
    case "$(ls -ld /etc/config/prokop)" in -rw-------\ *) ;; *) fail permissions ;; esac
    /usr/libexec/prokop-core --version | grep -Fxq "prokop-core $expected_version" || fail version
    /etc/init.d/prokop enabled && fail autostart
    if [ "$mode" = bench ]; then
        chmod 755 /lab/base
        /lab/base --version | grep -Fxq "prokop-core ${old_version:?}" || fail baseline
        prepare_meter
        echo "STAGE benchmark $old_version $expected_version ${pairs:?} pairs"
        sha256sum /lab/base /lab/core
        BENCH_CGROUP_ROOT="$root" sh /lab/compare.sh /lab/measure /lab/base /lab/core "$pairs" >/lab/samples.csv ||
            { tail -6 /lab/samples.csv; fail benchmark; }
        echo "BENCH CSV BEGIN"
        cat /lab/samples.csv
        echo "BENCH CSV END"
        exit 0
    fi
    PROKOP_RUST_CORE=/usr/libexec/prokop-core PROKOP_LIB=/usr/lib/prokop PROKOP_MAC_TEST_ISOLATED=1 \
        sh -eu /lab/mac.sh || fail "mac filters"
    echo "STAGE fresh done"
    exit 0
fi
case "$mode" in
    forkop|podkop-plus)
        file=/etc/config/$mode
        cat >"$file" <<'IMPORTED'
config settings 'settings'
    option dns_type 'udp'
    list dns_server '9.9.9.9'
    list bootstrap_dns_server '1.1.1.1'
    option dns_rewrite_ttl '58'
    list source_network_interfaces 'br-lan'
    option list_update_enabled '0'
    option component_update_check_enabled '0'
config section 'office'
    option action 'block'
    list domain 'example.org'
IMPORTED
        cp "$file" /lab/original
        if [ "$mode" = forkop ];then
            mkdir -p /etc/forkop /etc/prokop
            echo saved >/etc/forkop/saved
            echo existing >/etc/prokop/userfile
            echo obsolete >/etc/forkop/userfile
            uci set rpcd.migration=login
            uci add_list rpcd.migration.read=luci-app-forkop
            uci add_list rpcd.migration.read=another-app
            uci add_list rpcd.migration.write=luci-app-forkop-admin
            uci commit rpcd
            if [ "$ext" = apk ];then
                apk add --no-network --allow-untrusted /lab/forkop.apk || fail "source package"
            else
                opkg install /lab/forkop.ipk || fail "source package"
            fi
            echo '# Forkop managed sing-box service for binary variants' >>/etc/init.d/sing-box
            nft add table inet ForkopKillswitch
            nft add chain inet ForkopKillswitch ks_dns
            nft add rule inet ForkopKillswitch ks_dns counter drop
            nft add chain inet ForkopKillswitch ks_forward
            nft add rule inet ForkopKillswitch ks_forward counter drop
            mkdir -p /usr/share/nftables.d/ruleset-post
            nft list table inet ForkopKillswitch >/usr/share/nftables.d/ruleset-post/90-forkop-killswitch.nft
        fi
        ./core install --offline --lang en --confirm-legacy-migration --bundle /lab/new.tar.gz --sha256 "$newhash" || fail "import $mode"
        version
        grep -q '^' "/etc/prokop-backups/import/$mode"
        test "$(sha256sum /lab/original|cut -d' ' -f1)" = "$(sha256sum "/etc/prokop-backups/import/$mode"|cut -d' ' -f1)" || fail backup
        if [ -e "$file" ] || [ -e /etc/prokop-backups/import/pending.json ]; then fail "pending $mode"; fi
        [ "$(uci get prokop.settings.dns_rewrite_ttl)" = 58 ] || fail "setting missing"
        expected=example.org
        [ "$mode" != podkop-plus ] || expected=full:example.org
        [ "$(uci get prokop.office.domain)" = "$expected" ] || fail "section missing"
        if [ "$mode" = forkop ];then
            [ -f /lab/prerm ] || fail "source prerm was skipped"
            [ ! -e /lab/gap ] || fail "protection gap during removal"
            [ ! -e /lab/orphan ] || fail "sing-box service not transferred"
            grep -q 'Prokop managed sing-box' /etc/init.d/sing-box || fail "sing-box marker"
            nft list chain inet ForkopKillswitch ks_forward |grep -q drop || fail "old guard dropped before handover"
            if nft list chain inet ForkopKillswitch ks_dns |grep -q drop; then fail "dead DNS redirect";fi
            [ -s /lib/upgrade/keep.d/forkop-killswitch ] || fail "old guard not persistent"
            grep -qx saved /etc/prokop/saved || fail "missing state"
            grep -qx existing /etc/prokop/userfile || fail "state overwritten"
            test "$(uci get rpcd.migration.read)" = "luci-app-prokop another-app" || fail "read grant"
            test "$(uci get rpcd.migration.write)" = "luci-app-prokop-admin" || fail "write grant"
        fi
        echo "STAGE imported $mode config"
        exit 0
        ;;
esac
install_v2(){
    if [ "$ext" = apk ]; then
        apk --no-network --allow-untrusted add /lab/v2/*.apk >/lab/old.log 2>&1 || { tail -22 /lab/old.log;fail old; }
    else
        opkg install /lab/v2/*.ipk >/lab/old.log 2>&1 || { tail -22 /lab/old.log;fail old; }
    fi
}
if [ "$mode" = v2 ];then
    install_v2
    prokop show_version |tee /lab/installed
    grep -q 2.37.0 /lab/installed || fail "old version"
    [ -e /usr/lib/prokop/core/constants.uc ] || fail "expected 2.x files"
    uci set prokop.settings.dns_rewrite_ttl=58
    uci set prokop.office=section
    uci set prokop.office.action=block
    uci add_list prokop.office.domain=example.net
    uci commit prokop
    /etc/init.d/prokop enable
    ./core install --offline --bundle /lab/new.tar.gz --sha256 "$newhash" || fail migration
    version
    prokop show_version |grep -Fq "$expected_version" || fail version
    [ "$(uci get prokop.settings.dns_rewrite_ttl)" = 58 ] || fail config
    [ "$(uci get prokop.office.domain)" = example.net ] || fail domain
    /etc/init.d/prokop enabled || fail "enable flag"
    echo "STAGE from 2.37.0 complete"
    exit 0
fi
if [ "$mode" = v2-live ] || [ "$mode" = v2-recover ];then
    if [ "$mode" = v2-recover ];then rm "/lab/v2/luci-i18n-prokop-ru_2.37.0.$ext";fi
    old_version=2.37.0
    install_v2
else
    : "${old_version:?}" "${oldhash:?}"
    (printf '%s  %s\n' "$oldhash" /lab/old.tar.gz | sha256sum -sc -)
    mkdir /lab/old
    ( cd /lab/old;tar -xzf /lab/old.tar.gz;sha256sum -sc SHA256SUMS )
    if [ "$ext" = apk ];then
        apk --no-network --allow-untrusted add /lab/old/*.apk >/lab/old.log 2>&1 || { tail -25 /lab/old.log;fail old; }
    else
        opkg install /lab/old/*.ipk >/lab/old.log 2>&1 || { tail -25 /lab/old.log;fail old; }
    fi
fi
prokop show_version |tee /lab/installed
grep -Fxq "$old_version" /lab/installed || fail previous
uci set prokop.settings.dns_rewrite_ttl=52
uci commit prokop
chmod 600 /etc/config/prokop
/etc/init.d/prokop enable
if [ "$mode" = rollback ];then
    sha256sum /usr/libexec/prokop-core /usr/bin/prokop /etc/config/prokop /www/luci-static/resources/view/prokop/main.js >/lab/previous.sums
fi
echo "STAGE previous installed"
# pidof may include a transient sing-box subprocess, including a zombie.
# Compare the process managed by procd and its start time in kernel ticks.
sing_box_identity(){
    managed_pid=$(ubus call service list '{"name":"sing-box"}' | jsonfilter -e '@["sing-box"].instances.*.pid') || return 1
    case "$managed_pid" in ''|*[!0-9]*) return 1 ;; esac
    awk -v pid="$managed_pid" '
        $1 == pid && $2 == "(sing-box)" && $3 !~ /^[ZX]$/ && $22 ~ /^[0-9]+$/ {
            print $1 ":" $22
            active = 1
        }
        END { if (!active) exit 1 }
    ' "/proc/$managed_pid/stat"
}
service_check(){
    for _ in $(seq 1 100);do
        prokop get_status > /lab/pstate
        if grep -q '"running": *1' /lab/pstate && grep -q '"dns_configured": *1' /lab/pstate;then break;fi
        if logread |grep -q 'prokop: .*\[fatal\]';then break;fi
        sleep 1
    done
    head -c 144 /lab/pstate;echo
    grep -q '"running": *1' /lab/pstate || { logread |grep 'prokop:'|tail -25;fail 'unstable runtime'; }
    grep -q '"dns_configured": *1' /lab/pstate || fail "no managed dns"
    pidof sing-box || fail "sing-box inactive"
    nft list tables |grep ProkopTable || fail "table not present"
    nft list table inet ProkopTable |grep -q prokop_rule_office_sources || fail "source set missing"
    sing-box check -c /etc/sing-box/config.json || fail "sing-box check"
    grep -q 'native-dns-office' /etc/sing-box/config.json || fail "native dns missing"
    grep -q '192.168.1.37' /etc/sing-box/config.json || fail "source ip missing"
}
if [ "$mode" = live ] || [ "$mode" = v2-live ] || [ "$mode" = v2-return ];then
    cp /etc/config/dhcp /lab/default-dhcp
    if [ "$ext" = ipk ]; then
        opkg remove dnsmasq >/lab/dns.log 2>&1
        opkg install /lab/dns/libgmp10*.ipk /lab/dns/libnettle8*.ipk /lab/dns/dnsmasq-full*.ipk >>/lab/dns.log 2>&1 || { cat /lab/dns.log;fail "dnsmasq-full"; }
    else
        apk --no-network del dnsmasq >/lab/dns.log 2>&1 || { cat /lab/dns.log;fail "base dnsmasq"; }
        apk --no-network --allow-untrusted add /lab/dns/libgmp10*.apk /lab/dns/libnettle8*.apk /lab/dns/dnsmasq-full*.apk >>/lab/dns.log 2>&1 || { cat /lab/dns.log;fail "dnsmasq-full"; }
    fi
    cp /lab/default-dhcp /etc/config/dhcp
    /etc/init.d/dnsmasq restart
    dnsmasq --version|head -1
    ip -br link
    if ! ip link show dev br-lan >/dev/null 2>&1;then
        ip link add br-lan type bridge
        ip link set br-lan up
        ip addr add 192.168.1.1/24 dev br-lan
    fi
    uci batch <<'CONFIG'
set prokop.settings.list_update_enabled='0'
set prokop.settings.component_update_check_enabled='0'
set prokop.settings.dont_touch_dhcp='0'
set prokop.settings.device_traffic='0'
set prokop.office='section'
set prokop.office.action='connection'
set prokop.office.dns_mode='native'
add_list prokop.office.domain='example.org'
add_list prokop.office.source_ip_cidr='192.168.1.37'
add_list prokop.office.selector_proxy_links='socks5://192.0.2.5:1080'
commit prokop
CONFIG
    if [ "$ext" = apk ];then apk list --installed sing-box; else opkg list-installed sing-box;fi
    echo "STAGE standalone sing-box version"
    date +%s;sing-box version |head -1;date +%s
    /etc/init.d/prokop start || fail "previous init"
    service_check
    echo "STAGE previous running"
    profile_live "$old_version"
fi
upgrade(){
    ./core install --offline --bundle /lab/new.tar.gz --sha256 "$newhash" --previous /lab/old.tar.gz --previous-sha256 "$oldhash"
}

inject_failure(){
    manager=opkg; [ "$ext" = ipk ] || manager=apk
    REAL=$(command -v "$manager")
    export REAL
    mkdir -p /lab/bin
    cat >/lab/bin/"$manager" <<'FAIL_ONCE'
#!/bin/sh
echo "$*" >> /lab/trace
if [ -e /lab/hold ] && [ -e /lab/fired ];then
    case " $* " in *" install "*|*" add "*) exit 19;;esac
fi
"$REAL" "$@" || exit $?
case " $* " in
    *" --simulate "*|*" --noaction "* ) exit 0 ;;
    *" install "*|*" add "*|*" del prokop-core "*|*" remove prokop-core "*)
        [ ! -e /lab/fired ] || exit 0
        if [ -e /lab/fail-remove ];then
            # opkg may remove the orphan while downgrading the backend.
            # apk can require a separate del. Wait for the file to disappear.
            [ ! -e /usr/libexec/prokop-core ] || exit 0
        else
            /usr/libexec/prokop-core --version |grep -Fxq "prokop-core $expected_version" || exit 0
        fi
        touch /lab/fired
        echo 'LAB failure after package replacement' >&2
        exit 19
        ;;
esac
FAIL_ONCE
    chmod 755 /lab/bin/"$manager"
    export PATH="/lab/bin:$PATH"
}
v2up(){
    ./core install --offline --bundle /lab/new.tar.gz --sha256 "$newhash" --previous-v2 /lab/v2 "$@"
}
if [ "$mode" = v2-return ];then
    # The standalone installer is newer than the currently installed 3.x.
    # Fail after a real core removal with no installed recovery executable.
    back2(){
        ./core install --offline --restore-v2 /lab/v2 --previous "$1" --previous-sha256 "$2"
    }
    old_instance=$(sing_box_identity) || fail "no managed sing-box process"
    if back2 /lab/new.tar.gz "$newhash";then fail "accepted wrong rollback release";fi
    [ "$(sing_box_identity)" = "$old_instance" ] || fail "stopped with wrong rollback release"
    sha256sum /etc/config/prokop /usr/libexec/prokop-core /usr/bin/prokop /etc/init.d/prokop /www/luci-static/resources/view/prokop/main.js >/lab/prior.sums
    inject_failure
    touch /lab/fail-remove /lab/hold
    if back2 /lab/old.tar.gz "$oldhash";then fail "undetected interruption";fi
    [ -f /lab/fired ] || fail "removal not reached"
    [ ! -e /usr/libexec/prokop-core ] || fail "core still present"
    [ -f /etc/prokop/opkg-package-set-recovery/pending ] || fail "missing pre-downgrade journal"
    rm /lab/hold
    ./core install --recover || fail "recovery after core removal"
    sha256sum -c /lab/prior.sums || fail "rollback to previous 3.x"
    prokop show_version |grep -Fxq "$old_version" || fail "previous 3.x version"
    /etc/init.d/prokop enabled || fail "lost 3.x boot policy"
    service_check
    echo "STAGE previous 3.x restored after core removal"
    back2 /lab/old.tar.gz "$oldhash" || fail "downgrade of previous 3.x"
    prokop show_version |grep -Fxq 2.37.0 || fail "direct return version"
    [ ! -e /usr/libexec/prokop-core ] || fail "core after success"
    [ "$(uci get prokop.settings.dns_rewrite_ttl)" = 52 ] || fail "lost 3.x settings"
    /etc/init.d/prokop enabled || fail "lost 2.37.0 boot policy"
    service_check
    echo "STAGE direct return from previous 3.x"
    exit 0
fi
if [ "$mode" = v2-recover ];then
    # Interrupt recovery after the first replacement. Exercise the standalone
    # binary with no network, no translation and an initially disabled service.
    /etc/init.d/prokop disable
    sha256sum /etc/config/prokop /usr/bin/prokop /usr/lib/prokop/core/constants.uc >/lab/restore.sums
    pending=/etc/prokop/opkg-package-set-recovery
    inject_failure
    touch /lab/hold
    if v2up;then fail "interruption undetected";fi
    [ -f /lab/fired ] || fail "no package switch"
    [ -f "$pending/pending" ] || fail "no recovery journal"
    rm /lab/hold
    mv /lab/v2 /lab/v2-hidden
    cp "$pending/backend.$ext" /lab/saved
    printf x >>"$pending/backend.$ext"
    if ./core install --recover;then fail "accepted corrupted recovery package";fi
    mv /lab/saved "$pending/backend.$ext"
    uci set prokop.settings.dns_rewrite_ttl=58
    if ./core install --recover;then fail "overwrote pending UCI";fi
    [ -f "$pending/pending" ] || fail "lost journal"
    uci commit prokop
    cp /etc/config/prokop /lab/after
    ./core install --recover || fail "standalone recovery"
    [ ! -e "$pending" ] || fail "journal not cleared"
    sha256sum -c /lab/restore.sums || fail "restored 2.x content"
    tar -xzOf /etc/prokop-backups/before-recovery.tar.gz prokop >/lab/changes || fail "missing recovery backup"
    [ "$(sha256sum </lab/after)" = "$(sha256sum </lab/changes)" ] || fail "committed changes not backed up"
    if /etc/init.d/prokop enabled || pidof sing-box;then fail "unexpected service start";fi
    [ ! -e /usr/libexec/prokop-core ] || fail "unwanted residual core"
    prokop show_version |grep -Fxq 2.37.0 || fail "recovery version"
    echo "STAGE standalone 2.37.0 recovery kept intermediate configuration"
    exit 0
fi
if [ "$mode" = v2-live ];then
    # Reject modified 2.x packages before stopping the running service.
    # The installed binary unlinks itself when switching to 2.x.
    # Exercise both entry points on each package manager.
    downgrader=./core
    if [ "$arch" = x86_64 ];then downgrader=/usr/libexec/prokop-core;fi
    v2down(){
        "$downgrader" install --offline --restore-v2 /lab/v2 --previous /lab/new.tar.gz --previous-sha256 "$newhash" "$@"
    }
    old_instance=$(sing_box_identity) || fail "no managed sing-box process"
    v2up --verify-only || fail "verify 2.x"
    file="/lab/v2/prokop_2.37.0.$ext"
    cp "$file" /lab/saved
    printf x >>"$file"
    if v2up;then fail "accepted modified previous package";fi
    mv /lab/saved "$file"
    [ "$(sing_box_identity)" = "$old_instance" ] || fail "stopped before verification"
    sha256sum /etc/config/prokop /usr/bin/prokop /etc/init.d/prokop /usr/lib/prokop/core/constants.uc /www/luci-static/resources/view/prokop/main.js >/lab/v2.sums
    inject_failure
    if v2up;then fail "missed failed v2 upgrade";fi
    [ -f /lab/fired ] || fail "did not reach v2 package switch"
    sha256sum -c /lab/v2.sums || fail "previous v2 content"
    [ ! -e /usr/libexec/prokop-core ] || fail "orphaned v3 binary"
    prokop show_version |grep -Fxq 2.37.0 || fail "v2 rollback"
    /etc/init.d/prokop enabled || fail "lost v2 boot policy"
    service_check
    echo "STAGE automatic 2.37.0 rollback complete"

    v2up || fail "protected v2 install"
    version
    service_check
    old_instance=$(sing_box_identity) || fail "no managed sing-box process"
    v2down --verify-only || fail "verify downgrade"
    uci set prokop.settings.dns_rewrite_ttl=59
    if v2down;then fail "overwrote pending settings";fi
    [ "$(sing_box_identity)" = "$old_instance" ] || fail "stopped with pending changes"
    uci commit prokop
    v2down || fail "manual v2 downgrade"
    tar -xzOf /etc/prokop-backups/before-downgrade.tar.gz prokop |grep -q "dns_rewrite_ttl '59'" || fail "missing downgrade backup"
    tar -xzOf /etc/prokop-backups/configuration.tar.gz prokop |grep -q "dns_rewrite_ttl '52'" || fail "lost original backup"
    prokop show_version |grep -Fxq 2.37.0 || fail "downgrade version"
    [ "$(uci get prokop.settings.dns_rewrite_ttl)" = 59 ] || fail "lost committed changes"
    [ ! -e /usr/libexec/prokop-core ] || fail "orphaned v3 binary"
    [ -f /usr/lib/prokop/core/constants.uc ] || fail "missing v2 files"
    /etc/init.d/prokop enabled || fail "v2 boot policy"
    service_check
    echo "STAGE explicit 2.37.0 downgrade kept changes"
    exit 0
fi
if [ "$mode" = rollback ];then
    inject_failure
    if upgrade;then fail "failure undetected";fi
    [ -f /lab/fired ] || { tail -12 /lab/trace; fail "injection not reached"; }
    sha256sum -c /lab/previous.sums || fail "previous content hash"
    version
    prokop show_version |grep -Fxq "$old_version" || fail "old version"
    [ "$(uci get prokop.settings.dns_rewrite_ttl)" = 52 ] || fail config
    /etc/init.d/prokop enabled || fail enabled
    echo "STAGE rollback done"
    exit 0
fi
upgrade || fail upgrade
version
prokop show_version |grep -Fq "$expected_version" || fail version
[ "$(uci get prokop.settings.dns_rewrite_ttl)" = 52 ] || fail config
/etc/init.d/prokop enabled || fail enabled
echo "STAGE upgrade done"
if [ "$mode" = live ];then
    service_check
    profile_live "$expected_version"
    /etc/init.d/prokop reload || fail "reload"
    service_check
    /etc/init.d/prokop stop || fail "stop"
    sleep 2
    if pidof sing-box;then fail "still running";fi
    echo "STAGE started, upgraded, reloaded and stopped"
fi
if [ "$mode" = remove ];then
    prokop full_uninstall |tee /lab/response
    for _ in $(seq 1 100);do
        if grep -sqE '"state":"(complete|failed)"' /www/prokop-uninstall.*.json;then break;fi
        sleep 1
    done
    cat /www/prokop-uninstall.*.json
    grep -sq '"state":"complete"' /www/prokop-uninstall.*.json || { tail -20 /tmp/prokop-uninstall.*/output.log; fail uninstall; }
    for file in /usr/libexec/prokop-core /usr/bin/prokop /etc/config/prokop /etc/init.d/prokop;do [ ! -e "$file" ] || fail "$file";done
    echo "STAGE removal done"
fi
