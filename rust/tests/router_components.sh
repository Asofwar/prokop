#!/usr/bin/env bash
# A failed Direct Proxy reload must preserve an intervening configuration edit.
set -euo pipefail
core=$(realpath "${1:?path to prokop-core}")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
export PROKOP_UCI_CONFIG_DIR="$work/config" PROKOP_CONFIG_FILE="$work/config/prokop"
export PROKOP_RUNTIME_STATE_DIR="$work/run" PROKOP_SERVICE_INIT="$work/init" PROKOP_BIN="$work/prokop"
export PROKOP_UCI_SAVEDIR="$work/save" PATH="$work/bin:$PATH"
mkdir -p config run bin save
printf '#!/bin/sh\necho %s\n' "'{\"running\":1}'" >prokop
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >>"%s"\n' "$work/log" >bin/logger
cat >init <<'SH'
#!/bin/sh
echo "$1" >>"$PROKOP_RUNTIME_STATE_DIR/events"
case "$1" in
    reload)
        if [ -f "$PROKOP_RUNTIME_STATE_DIR/edit" ]; then
            sed -i 's/2080/3080/' "$PROKOP_CONFIG_FILE"
        fi
        exit 1 ;;
esac
SH
chmod +x bin/logger init prokop
for mode in rollback edit; do
    cat >config/prokop <<'EOF'
config settings 'settings'
    option direct_proxy_enabled '1'
    option direct_proxy_port '2080'
EOF
    touch "run/$mode"
    if "$core" cli component_action direct_proxy disable >out; then cat out; exit 1; fi
    jq -e '.success == false or .success == 0' out >/dev/null
    grep -Fxq reload run/events
    if [[ $mode == edit ]]; then
        grep -Eq "direct_proxy_port '3080'" config/prokop
        grep -Eq "direct_proxy_enabled '0'" config/prokop
        grep -Fq 'Settings changed or could not be restored during rollback' log
    else
        grep -Eq "direct_proxy_port '2080'" config/prokop
        grep -Eq "direct_proxy_enabled '1'" config/prokop
    fi
    rm run/events
done
echo 'Direct Proxy rollback and concurrent edit preserved'
