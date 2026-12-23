#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT HUP INT TERM

cat >"$WORK/values.json" <<'EOF'
[ "", "plain", "a'b", "'", "''", "'\\''", "a';touch${IFS}PWNED;'b", "$(touch PWNED)", "`touch PWNED`",
  "a b\tc", "; touch PWNED", "\"double\"", "back\\slash", "*", "-n", "trailing'" ]
EOF
cd "$WORK"
node - "$PROKOP_RUST_CORE" "$LIB" <<'NODE'
const {execFileSync} = require("node:child_process");
const [core,lib]=process.argv.slice(2);
for(const input of JSON.parse(require("fs").readFileSync("values.json"))) {
  const quoted = execFileSync(core,["router-v1","tests/fixtures",lib,"quoted",input],{encoding:"utf8"}).trimEnd();
  require("node:assert/strict").equal(execFileSync("sh",["-c","printf %s "+quoted],{encoding:"utf8"}),input);
}
NODE
test ! -e PWNED
echo "core_shell_quote: ok"
