#!/usr/bin/env bash
# Subscription metadata (profile-title, announce, Xray meta) is provider
# controlled text. The parser must never hand angle brackets to the UI.
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROKOP_LIB="$ROOT_DIR/rust/src/router"
PARSER_MODULE=subscription/parser
WORK_DIR="$(mktemp -d)"

cleanup() {
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

announce_b64="$(printf '<script>alert(2)</script> News' | base64 | tr -d '\n')"
cat >"$WORK_DIR/headers" <<EOF2
profile-title: <img src=x onerror=alert(1)>Provider
announce: base64:$announce_b64
profile-web-page-url: https://provider.example/
EOF2
printf '{"outbounds":[],"meta":{"serverDescription":"<b>Tube</b>"}}\n' >"$WORK_DIR/body.json"

"$PROKOP_RUST_CORE" router-v1 "$PARSER_MODULE" "$PROKOP_LIB" metadata-extract-ui-file \
  "$WORK_DIR/headers" "$WORK_DIR/body.json" "$WORK_DIR/out.json" ||
  fail "metadata extraction failed"

node -e '
let fs = require("fs");
let m = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
for (let key of ["title", "announce", "serverDescription"]) {
  let value = m[key];
  if (typeof value != "string") throw new Error(require("node:util").format("missing %s in %s\n", key, fs.readFileSync(process.argv[1], "utf8")));
  if (value.indexOf("<") >= 0 || value.indexOf(">") >= 0) throw new Error(require("node:util").format("%s keeps markup: %s\n", key, value));
}
if (m.title.indexOf("Provider") < 0) throw new Error("title lost its text: " + m.title + "\n");
if (m.announce.indexOf("News") < 0) throw new Error("announce lost its text: " + m.announce + "\n");
' -- "$WORK_DIR/out.json" || fail "metadata must not carry angle brackets"

printf 'PASS: subscription metadata markup\n'
