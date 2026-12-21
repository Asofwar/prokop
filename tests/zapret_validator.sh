#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROKOP_LIB="$ROOT_DIR/rust/src/router"
VALIDATOR=providers/zapret/validator
ZAPRET2_VALIDATOR=providers/zapret2/validator
WORK_DIR="$(mktemp -d)"

cleanup() {
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

json_field() {
  local json="$1"
  local field="$2"

  JSON_VALUE="$json" node - "$field" <<'NODE'
const field = process.argv[2];
const value = JSON.parse(process.env.JSON_VALUE);
const actual = value[field];
if (Array.isArray(actual)) {
  console.log(actual.join("\n"));
} else {
  console.log(String(actual));
}
NODE
}

assert_json_field() {
  local json="$1"
  local field="$2"
  local expected="$3"
  local actual

  actual="$(json_field "$json" "$field")"
  [ "$actual" = "$expected" ] || fail "expected $field=$expected, got $actual"
}

valid_nfqws="$("$PROKOP_RUST_CORE" router-v1 "$VALIDATOR" "$PROKOP_LIB" validate-json nfqws '--dpi-desync=fake --dpi-desync-repeats 2')"
assert_json_field "$valid_nfqws" valid true

configured="$("$PROKOP_RUST_CORE" router-v1 "$VALIDATOR" "$PROKOP_LIB" strategy-or-default "$(printf -- '--dpi-desync=fake\t--dpi-desync-repeats 2')" '--default')"
[ "$configured" = "--dpi-desync=fake --dpi-desync-repeats 2" ] ||
  fail "configured zapret strategy should be normalized, got '$configured'"

defaulted="$("$PROKOP_RUST_CORE" router-v1 "$VALIDATOR" "$PROKOP_LIB" strategy-or-default "" "$(printf -- '--default\t1')")"
[ "$defaulted" = "--default 1" ] ||
  fail "empty zapret strategy should use normalized default, got '$defaulted'"

if invalid_nfqws="$("$PROKOP_RUST_CORE" router-v1 "$VALIDATOR" "$PROKOP_LIB" validate-json nfqws '--hostlist domains.txt' 2>/dev/null)"; then
  fail "hostlist selection should be rejected for nfqws"
fi
assert_json_field "$invalid_nfqws" valid false
assert_json_field "$invalid_nfqws" needle --hostlist

validator_output="$WORK_DIR/zapret-validator.out"
if "$PROKOP_RUST_CORE" router-v1 "$VALIDATOR" "$PROKOP_LIB" validate nfqws '--qnum=200' >"$validator_output" 2>/dev/null; then
  fail "qnum override should be rejected for nfqws"
fi
grep -q 'NFQUEUE number is assigned by Prokop' "$validator_output" ||
  fail "qnum rejection should explain ownership"

valid_nfqws2="$("$PROKOP_RUST_CORE" router-v1 "$ZAPRET2_VALIDATOR" "$PROKOP_LIB" validate-json nfqws2 '--name prokop --intercept=1')"
assert_json_field "$valid_nfqws2" valid true

if invalid_nfqws2="$("$PROKOP_RUST_CORE" router-v1 "$ZAPRET2_VALIDATOR" "$PROKOP_LIB" validate-json nfqws2 '--intercept=0' 2>/dev/null)"; then
  fail "disabled nfqws2 intercept should be rejected"
fi
assert_json_field "$invalid_nfqws2" valid false
assert_json_field "$invalid_nfqws2" needle --intercept

if "$PROKOP_RUST_CORE" router-v1 "$VALIDATOR" "$PROKOP_LIB" validate-json nfqws2 '--name prokop --intercept=1' >/dev/null 2>&1; then
  fail "zapret validator must not own nfqws2 validation"
fi
if "$PROKOP_RUST_CORE" router-v1 "$ZAPRET2_VALIDATOR" "$PROKOP_LIB" validate-json nfqws '--dpi-desync=fake' >/dev/null 2>&1; then
  fail "zapret2 validator must not own nfqws validation"
fi

printf 'provider validator checks passed\n'
