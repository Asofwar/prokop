# Keep rc.common / procd policy shared with the stable package. Only
# specialize the entry points. The package test rejects unresolved hooks.
/^# Private procd entry point,/,/^fi$/d
/^PROKOP_INITD_UC=\|^KILLSWITCH_UC=\|^DNS_APPLY_UC=\|^FW_WATCH_UC=\|^UCODE=/c\
PROKOP_CORE=/usr/libexec/prokop-core

# procd must supervise the real worker, including on respawn.
/procd_set_param command .* --supervise / {
    N
    s|/bin/sh .*\n *"\$PROKOP_LIB" "\$FW_WATCH_UC"|"$PROKOP_CORE" router-v1 service/fw_watch "$PROKOP_LIB"|
    s|/bin/sh .*\n *"\$PROKOP_LIB" "\$KILLSWITCH_UC"|"$PROKOP_CORE" router-v1 killswitch/runtime "$PROKOP_LIB"|
    s|/bin/sh .*\n */usr/lib/prokop /usr/lib/prokop/torrserver/direct.uc|/usr/libexec/prokop-core router-v1 torrserver/direct /usr/lib/prokop|
}
s|initd_ucode|initd_command|g
s|ucode -L "\$PROKOP_LIB" "\$PROKOP_INITD_UC"|"$PROKOP_CORE" router-v1 service/initd "$PROKOP_LIB"|
s|ucode -L "\$PROKOP_LIB" "\$KILLSWITCH_UC"|"$PROKOP_CORE" router-v1 killswitch/runtime "$PROKOP_LIB"|
s|ucode -L "\$PROKOP_LIB" "\$DNS_APPLY_UC"|"$PROKOP_CORE" router-v1 dns/apply "$PROKOP_LIB"|
s|ucode -L "\$PROKOP_LIB" "\$PROKOP_LIB/dns/apply.uc"|"$PROKOP_CORE" router-v1 dns/apply "$PROKOP_LIB"|
s|ucode -L "\$PROKOP_LIB" "\$PROKOP_LIB/service/lifecycle.uc"|"$PROKOP_CORE" router-v1 service/lifecycle "$PROKOP_LIB"|
s|"\$UCODE" -L "\$PROKOP_LIB" "\$PROKOP_LIB/torrserver/manager.uc"|"$PROKOP_CORE" router-v1 torrserver/manager "$PROKOP_LIB"|
s|/usr/bin/ucode -L /usr/lib/prokop /usr/lib/prokop/torrserver/direct.uc|/usr/libexec/prokop-core router-v1 torrserver/direct /usr/lib/prokop|
s/-r "\$\(PROKOP_INITD_UC\|KILLSWITCH_UC\|DNS_APPLY_UC\|FW_WATCH_UC\|PROKOP_LIB\/service\/lifecycle.uc\)"/-x "$PROKOP_CORE"/g
/^[[:space:]]*#/s/\.uc\b//g
