#!/usr/bin/env bash
# Exercise the installed entry points with the corresponding legacy code absent.
set -euo pipefail
cd "$(dirname "$0")/../.."
export PROKOP_RUST_CORE
PROKOP_RUST_CORE=$(realpath "${1:-rust/target/release/prokop-core}")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export PROKOP_RUNTIME_STATE_DIR="$tmp/state"
export PROKOP_LIB="$tmp/prokop"
export PROKOP_URLTEST_START_SEED='router-test-2026'
cp -R prokop/files/usr/lib "$PROKOP_LIB"
mkdir -p "$PROKOP_RUNTIME_STATE_DIR"
cat >"$tmp/settings.json" <<'JSON'
{"settings":{"log_level":"error"},"section":[{".name":"demo","action":"block","domain_list":["example.test"]}]}
JSON
invoke() {
    ucode -L "$PROKOP_LIB" "$PROKOP_LIB/$1.uc" "${@:2}"
}
"$PROKOP_RUST_CORE" router-v1 supports singbox/generator |jq -e '.kind=="singbox/generator" and .version==1' >/dev/null
PROKOP_RUST_CORE=off invoke singbox/generator generate-config-fixture "$tmp/settings.json" "$tmp/ref" 127.0.0.1 0 1 '' 1.14.1
# Check the real launch path of every command module. The probe delegates
# capability discovery to the built binary, records its one action and fails.
# Returning this status is essential: replay through ucode after a write
# would turn an uncertain result into a duplicate side effect.
export REAL_CORE="$PROKOP_RUST_CORE" DISPATCH_LOG="$tmp/dispatch.log"
cat >"$tmp/probe" <<'SH'
#!/bin/sh
if [ "$1 $2" = 'router-v1 supports' ]; then
    exec "$REAL_CORE" "$@"
fi
[ "$1" = router-v1 ] || exit 2
mod=$2
shift 2
while [ "$1" = --library ]; do shift 2; done
[ "$1" = --ucode ] && [ "$3" = "$PROKOP_LIB/$mod.uc" ] || exit 2
printf '%s %s\n' "$mod" "$4" >>"$DISPATCH_LOG"
exit 37
SH
chmod +x "$tmp/probe"
count=0
while IFS= read -r file; do
    mod=${file#"$PROKOP_LIB"/}
    mod=${mod%.uc}
    case "$mod" in core/router|core/cursor) continue ;; esac
    grep -Fq "rust_dispatch(\"$mod\", sourcepath(), ARGV)" "$file"
    op=probe-dispatch
    if [[ $mod == config/urltest_override ]]; then op=reset; fi
    : >"$DISPATCH_LOG"
    status=0
    PROKOP_RUST_CORE="$tmp/probe" invoke "$mod" "$op" >"$tmp/out" 2>"$tmp/err" || status=$?
    if [[ $status != 37 || $(cat "$DISPATCH_LOG") != "$mod $op" ]]; then
        echo "Dispatch of $mod returned $status, expected a single worker failure" >&2
        cat "$DISPATCH_LOG" "$tmp/err" >&2
        exit 1
    fi
    ((count+=1))
done < <(grep -lrw --include='*.uc' ARGV "$PROKOP_LIB" | sort)
((count >= 67))
echo "Single dispatch and exit code propagation: $count modules PASS"

# Missing and incompatible workers must fall back before the operation.
cat >"$tmp/stale" <<'SH'
#!/bin/sh
if [ "$1 $2" = 'router-v1 supports' ]; then
    printf '{"version":%s,"kind":"%s"}\n' "$CAP_VERSION" "$CAP_MODULE"
    exit 0
fi
echo replay >>"$DISPATCH_LOG"
exit 37
SH
chmod +x "$tmp/stale"
: >"$DISPATCH_LOG"
PROKOP_RUST_CORE="$tmp/missing" invoke core/helpers version-at-least 3 2
PROKOP_RUST_CORE="$tmp/stale" CAP_VERSION=2 CAP_MODULE=core/helpers invoke core/helpers version-at-least 3 2
PROKOP_RUST_CORE="$tmp/stale" CAP_VERSION=1 CAP_MODULE=core/clock invoke core/helpers version-at-least 3 2
PROKOP_RUST_CORE="$tmp/stale" CAP_VERSION=2 CAP_MODULE=singbox/generator \
    invoke singbox/generator generate-config-fixture "$tmp/settings.json" "$tmp/legacy" 127.0.0.1 0 1 '' 1.14.1
cmp "$tmp/ref" "$tmp/legacy"
[[ ! -s $DISPATCH_LOG ]]
echo 'Old or absent worker: PASS'

# Remove the legacy generator body from this private copy to ensure there
# is no hidden dependency on it while exercising a complete generation.
mv "$PROKOP_LIB/singbox/generator_ucode.uc" "$tmp/fallback.uc"
invoke singbox/generator generate-config-fixture "$tmp/settings.json" "$tmp/new" 127.0.0.1 0 1 '' 1.14.1
jq -e --slurpfile ref "$tmp/ref" '.==$ref[0]' "$tmp/new" >/dev/null
[[ $(stat -c %a "$tmp/new") == 600 ]]
echo 'Router entry points: PASS'

# Per-generation DNS and HTTP deduplication across two sections.
mkdir "$tmp/bin"
export PATH="$tmp/bin:$PATH" COUNTRY_LOG="$tmp/query" PROKOP_COUNTRY_IS_URL=https://country.invalid/
cat >"$tmp/bin/dig" <<'SH'
#!/bin/sh
printf 'dig %s\n' "$*" >>"$COUNTRY_LOG"
case " $* " in
    *' alpha.example A '*) echo 8.8.8.8 ;;
    *' beta.example A '*) echo 1.1.1.1 ;;
    *' @9.9.9.9 country.invalid A '*) echo 8.6.112.0 ;;
esac
SH
cat >"$tmp/bin/curl" <<'SH'
#!/bin/sh
printf 'curl %s\n' "$*" >>"$COUNTRY_LOG"
while [ "$#" -gt 0 ]; do
    case "$1" in
        -o) out=$2; shift ;;
    esac
    shift
done
printf '[{"ip":"8.8.8.8","country":"de"},{"ip":"1.1.1.1","country":"nl"}]\n' >"$out"
printf %s "${HTTP_STATUS:-200}"
SH
chmod +x "$tmp/bin/"*
cat >"$tmp/countries.json" <<'JSON'
{"settings":{"bootstrap_dns_server":"9.9.9.9"},"section":[
{".name":"first","action":"proxy","selector_proxy_links":["vless://00000000-0000-4000-8000-000000000001@alpha.example:443?encryption=none#A"]},
{".name":"second","action":"proxy","selector_proxy_links":["vless://00000000-0000-4000-8000-000000000002@alpha.example:443?encryption=none#B","vless://00000000-0000-4000-8000-000000000003@beta.example:443?encryption=none#C","vless://00000000-0000-4000-8000-000000000004@198.18.0.1:443?encryption=none#D"]}],
"urltest":[
{".name":"ut1","section":"first","name":"Exclude NL","filter_mode":"exclude","detect_server_country":"country_is","exclude_countries":["NL"]},
{".name":"ut2","section":"second","name":"Exclude NL","filter_mode":"exclude","detect_server_country":"country_is","exclude_countries":["NL"]}]}
JSON
generate() { invoke singbox/generator generate-config-fixture "$tmp/countries.json" "$tmp/$1" 127.0.0.1 0 1 '' 1.14.1; }
generate warm
[[ $(grep -c ' alpha.example ' "$COUNTRY_LOG") == 1 && $(grep -c ' country.invalid ' "$COUNTRY_LOG") == 1 ]]
[[ $(grep -c '^curl .*--resolve country.invalid:443:8.6.112.0' "$COUNTRY_LOG") == 2 ]]
if grep -Fq '198.18.' "$COUNTRY_LOG"; then exit 1; fi
jq -e '(.outboundMetadata.countries|map(.)|sort)==["DE","NL"]' "$tmp/warm.section-cache/second.json" >/dev/null
: >"$COUNTRY_LOG"
generate warm
[[ ! -s "$COUNTRY_LOG" ]]
HTTP_STATUS=429 generate throttled 2>"$tmp/warning"
grep -Fq 'rate-limited' "$tmp/warning"
[[ $(grep -c '^curl ' "$COUNTRY_LOG") == 1 ]]
echo 'Country cache, private addresses and API throttling: PASS'
