# shellcheck shell=bash
# Require an isolated, real OpenWrt uci executable in the host test environment.
uci_cli_fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }
UCI_CLI=$(command -v uci) || uci_cli_fail "run rust/prepare-uci.sh --host-only first"
export UCI_CLI

uci_cli_check() {
  local dir="$WORK/uci-cli-check" out=""
  mkdir -p "$dir/config"
  printf "config probe 'probe'\n" >"$dir/config/probe"
  if ! out="$("$UCI_CLI" -c "$dir/config" -t "$dir/save" set probe.probe.value=ok 2>&1 &&
    "$UCI_CLI" -c "$dir/config" -t "$dir/save" commit probe 2>&1 &&
    "$UCI_CLI" -c "$dir/config" -t "$dir/save" get probe.probe.value 2>&1)" ||
    [ "$out" != ok ] || ! grep -Fxq "	option value 'ok'" "$dir/config/probe"; then
    uci_cli_fail "no working uci CLI ($UCI_CLI): ${out:-no output}"
  fi
  rm -rf "$dir"
}
uci_cli_check
