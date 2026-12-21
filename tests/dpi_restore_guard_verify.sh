#!/bin/sh
set -eu

# ensure/state semantics of the DPI transition guard: create when absent,
# reuse only a structurally verified guard, fail closed on anything else.
STATE_DIR="$(mktemp -d)"
trap 'rm -rf "$STATE_DIR"' EXIT HUP INT TERM
# `nft -j list table inet ProkopConfigRestoreDpiGuard` as printed by nft 1.1.6 on
# OpenWrt 25.12 for the guard nft_dpi_transition_guard() creates.
cat > "$STATE_DIR/valid.json" <<'JSON'
{"nftables": [{"metainfo": {"version": "1.1.6", "release_name": "Commodore Bullmoose #7", "json_schema_version": 1}}, {"table": {"family": "inet", "name": "ProkopConfigRestoreDpiGuard", "handle": 1}}, {"chain": {"family": "inet", "table": "ProkopConfigRestoreDpiGuard", "name": "output", "handle": 1, "type": "filter", "hook": "output", "prio": -149, "policy": "accept"}}, {"rule": {"family": "inet", "table": "ProkopConfigRestoreDpiGuard", "chain": "output", "handle": 2, "expr": [{"match": {"op": "==", "left": {"&": [{"meta": {"key": "mark"}}, 4278190080]}, "right": 16777216}}, {"drop": null}]}}, {"rule": {"family": "inet", "table": "ProkopConfigRestoreDpiGuard", "chain": "output", "handle": 3, "expr": [{"match": {"op": "==", "left": {"&": [{"meta": {"key": "mark"}}, 4278190080]}, "right": 33554432}}, {"drop": null}]}}]}
JSON
export STATE_DIR PATH="$STATE_DIR:$PATH"
cat >"$STATE_DIR/nft" <<'SH'
#!/bin/sh
set -eu
case "$1" in
    list) test -e "$STATE_DIR/listing" ;;
    -j) cat "$STATE_DIR/listing" ;;
    -c) exit 0 ;;
    -f)
        cat "$2" >>"$STATE_DIR/commands"
        if grep -q '^delete table' "$2"; then rm -f "$STATE_DIR/listing"
        else cp "$STATE_DIR/next" "$STATE_DIR/listing"; fi ;;
    *) exit 2 ;;
esac
SH
chmod +x "$STATE_DIR/nft"
node - "$PROKOP_RUST_CORE" <<'NODE'
const fs=require("node:fs");
const {spawnSync}=require("node:child_process");
const assert=require("node:assert/strict");
process.chdir(process.env.STATE_DIR);
const valid=JSON.parse(fs.readFileSync("valid.json"));
const run=(op,name="ProkopConfigRestore")=>{
    const result=spawnSync(process.argv[2],["router-v1","nft/apply","/usr/lib/prokop",op+"dpi-transition-guard"+(op?"":"-state"),name],{encoding:"utf8"});
    assert(!result.error && result.status!=null);
    return op ? result.status===0 : result.stdout.trim();
};
const write=(file,listing)=>fs.writeFileSync(file,typeof listing==="string"?listing:JSON.stringify(listing));
const commands=()=>fs.readFileSync("commands","utf8");
assert.equal(run(""),"absent");
write("next",valid);
assert(run("ensure-"));
assert.equal(run(""),"valid");
const original=commands();
for (const term of ["hook output priority -149","0x01000000 drop","0x02000000 drop"])assert(original.includes(term));
assert(run("ensure-"));
assert(!run("install-"));
assert.equal(commands(),original);
assert(run("remove-"));
assert.equal(run(""),"absent");
function mutate(edit) {
    const copy=structuredClone(valid);
    edit(copy.nftables);
    return copy;
}
let bad = {
    "extra rule": (n) => n.push(n[3]),
    "missing rule": (n) => n.splice(4, 1),
    "wrong priority": (n) => (n[2].chain.prio = 0),
    "policy drop": (n) => (n[2].chain.policy = "drop"),
    "wrong hook": (n) => (n[2].chain.hook = "input"),
    "extra chain": (n) => n.push({ chain: { family: "inet", table: "ProkopConfigRestoreDpiGuard", name: "x", handle: 9 } }),
    "extra set": (n) => n.push({ set: { family: "inet", table: "ProkopConfigRestoreDpiGuard", name: "s" } }),
    "wrong mark": (n) => (n[4].rule.expr[0].match.right = 50331648),
    "wrong mask": (n) => (n[3].rule.expr[0].match.left["&"][1] = 255),
    "accept instead of drop": (n) => (n[3].rule.expr[1] = { accept: null }),
    "other table name": (n) => (n[1].table.name = "Other"),
};
const prefix=mutate(n=>{
    for (const i of [3,4]){
        const m=n[i].rule.expr[0].match;
        m.left=m.left["&"][0];
        m.right={prefix:{addr:m.right,len:8}};
    }
});
write("next",prefix);
assert(run("ensure-"));
assert.equal(run(""),"valid");
const wrong=structuredClone(prefix);
wrong.nftables[3].rule.expr[0].match.right.prefix.len=7;
const untouched=commands();
for(const [label,listing] of Object.entries({...Object.fromEntries(Object.entries(bad).map(([key,edit])=>[key,mutate(edit)])),wrong,empty:"",malformed:"{broken"})){
    write("listing",listing);
    assert.equal(run(""),"invalid",label);
    assert(!run("ensure-"),label);
    assert.equal(commands(),untouched,label);
}
assert.equal(run("","Bad;Name"),"invalid");
fs.unlinkSync("listing");
write("next",wrong);
assert(!run("ensure-"));
assert.equal(run(""),"absent");
assert(commands().endsWith("delete table inet ProkopConfigRestoreDpiGuard\n"));
console.log("DPI guard and restore: OK");
NODE
