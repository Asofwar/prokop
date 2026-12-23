#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PROKOP_LIB="$ROOT_DIR/rust/src/router"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

node - "$WORK_DIR" "$PROKOP_LIB" <<'NODE'
const assert = require('node:assert/strict');
const fs = require("node:fs");
const { execFileSync } = require("node:child_process");
const [work, lib] = process.argv.slice(2);
const clone = structuredClone;
function config(settings, index=0) {
    const file = work + "/dns.json";
    fs.writeFileSync(file, JSON.stringify([{settings, index}]));
    return JSON.parse(execFileSync(process.env.PROKOP_RUST_CORE, ["router-v1","tests/fixtures",lib,"batch","dns",file], {encoding: "utf8"}))[0];
}
function tagged(data, tag) { return data.servers.find(s => s.tag === tag); }
let settings = {
    ".name": "settings", ".type": "settings",
    yacd_secret_key: "test-secret",
    dns_type: "doh",
    dns_server: [ "https://MEDIA.example.com:8443/private-dns", "other.example.com/dns-query", "media.example.com.evil.test/dns-query" ],
    bootstrap_dns_server: [ "media.example.com", "8.8.8.8" ],
    dns_mtls_enabled: "1",
    dns_mtls_host: "media.EXAMPLE.com",
    dns_mtls_client_certificate: "/etc/prokop/dns/client.crt",
    dns_mtls_client_key: "/etc/prokop/dns/client.key"
};
const valid = config(settings);
let main = tagged(valid, "dns-server");
assert(main.type == "https" && main.server_port == 8443 && main.path == "/private-dns", "DoH endpoint must be preserved");
assert(main.tls.enabled && main.tls.server_name == settings.dns_mtls_host, "main DoH TLS identity");
assert(main.tls.client_certificate_path == settings.dns_mtls_client_certificate && main.tls.client_key_path == settings.dns_mtls_client_key, "main DoH client paths");
assert.deepEqual(tagged(valid, "dns-health-main-1-server").tls, main.tls);
for (const tag of [ "dns-health-main-2-server", "dns-health-main-3-server", "bootstrap-dns-server", "dns-health-bootstrap-1-server", "dns-health-bootstrap-2-server" ])
    assert(tagged(valid, tag).tls == null, "unrelated or bootstrap server must not use client TLS: " + tag);
assert.equal(tagged(config(settings, 1), "dns-server").tls, undefined);

function write_fixture(name, cfg) {
    fs.writeFileSync(work + "/" + name + ".json", JSON.stringify({
        settings: cfg,
        section: [{ ".name": "direct", ".type": "section", enabled: "1", action: "bypass", domain_suffix: [ "example.org" ] }]
    }));
}
write_fixture("valid", settings);
let disabled = clone(settings);
disabled.dns_mtls_enabled = "0";
disabled.dns_mtls_client_key = "";
for (const server of config(disabled).servers) assert.equal(server.tls, undefined);
let legacy = clone(disabled);
for (const key of [ "dns_mtls_enabled", "dns_mtls_host", "dns_mtls_client_certificate", "dns_mtls_client_key" ])
    delete legacy[key];
assert.deepEqual(config(disabled), config(legacy));
write_fixture("disabled", disabled);
let changed = clone(settings);
changed.dns_mtls_client_key = "/etc/prokop/dns/new.key";
write_fixture("changed-key", changed);
changed = clone(settings);
changed.dns_mtls_client_certificate = "/etc/prokop/dns/new.crt";
write_fixture("changed-cert", changed);
changed = clone(settings);
changed.dns_mtls_host = "other.example.com";
write_fixture("changed-host", changed);
let cases = [
    { name: "missing-key", key: "dns_mtls_client_key", value: "" },
    { name: "missing-cert", key: "dns_mtls_client_certificate", value: "" },
    { name: "relative-key", key: "dns_mtls_client_key", value: "client.key" },
    { name: "relative-cert", key: "dns_mtls_client_certificate", value: "client.crt" },
    { name: "key-content", key: "dns_mtls_client_key", value: "-----BEGIN PRIVATE KEY-----\nfixture" },
    { name: "newline-path", key: "dns_mtls_client_key", value: "/etc/key\ninvalid" },
    { name: "directory-path", key: "dns_mtls_client_key", value: "/etc/" },
    { name: "missing-host", key: "dns_mtls_host", value: "" },
    { name: "wrong-host", key: "dns_mtls_host", value: "unrelated.example.com" },
    { name: "url-host", key: "dns_mtls_host", value: "https://media.example.com" },
    { name: "port-host", key: "dns_mtls_host", value: "media.example.com:443" },
    { name: "udp", key: "dns_type", value: "udp" },
    { name: "dot", key: "dns_type", value: "dot" }
];
for (const item of cases) {
    let invalid = clone(settings);
    invalid[item.key] = item.value;
    for (const server of config(invalid).servers)
        assert(server.tls == null, "invalid mTLS must not produce partial TLS: " + item.name);
    write_fixture("invalid-" + item.name, invalid);
}
NODE

validate() {
  "$PROKOP_RUST_CORE" router-v1 config/validator "$PROKOP_LIB" validate-runtime-fixture "$1" '{}'
}

validate "$WORK_DIR/valid.json"
validate "$WORK_DIR/disabled.json"
for fixture in "$WORK_DIR"/invalid-*.json; do
  if validate "$fixture" >"$WORK_DIR/validation.log" 2>&1; then
    fail "invalid mTLS fixture accepted: $(basename "$fixture")"
  fi
  grep -Fq 'DNS mTLS' "$WORK_DIR/validation.log" || fail "fixture failed for an unrelated reason"
done

signature() {
  "$PROKOP_RUST_CORE" router-v1 service/state "$PROKOP_LIB" sing-box-signature-body-fixture "$1"
}
valid_signature="$(signature "$WORK_DIR/valid.json")"
[ "$valid_signature" != "$(signature "$WORK_DIR/disabled.json")" ] || fail "mTLS toggle must change reload signature"
[ "$valid_signature" != "$(signature "$WORK_DIR/changed-key.json")" ] || fail "client key path must change reload signature"
[ "$valid_signature" != "$(signature "$WORK_DIR/changed-cert.json")" ] || fail "certificate path must change reload signature"
[ "$valid_signature" != "$(signature "$WORK_DIR/changed-host.json")" ] || fail "mTLS host must change reload signature"

PROKOP_DNS_FAILOVER_STATE_FILE="$WORK_DIR/no-state.json" \
  "$PROKOP_RUST_CORE" router-v1 singbox/generator "$PROKOP_LIB" generate-config-fixture "$WORK_DIR/valid.json" "$WORK_DIR/generated.json" 192.168.1.1 0
node -e '
let fs = require("fs");
let config = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
let count = 0;
for (let server of config.dns.servers) if (server.tls && server.tls.client_key_path == "/etc/prokop/dns/client.key") count++;
if (count != 2) {
  process.stderr.write(["FAIL: generated main and main-health DNS must have mTLS\n"].join(""));
  process.exit(1);
}
' -- "$WORK_DIR/generated.json"

printf 'DNS mTLS checks passed\n'
