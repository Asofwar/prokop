#!/usr/bin/env bash
set -euo pipefail

# The delivery options of a rule (issue #40) appear only together with the
# node probe, take the values the router takes (diagnostics/delivery) and
# leave a rule without them as it is.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
node - "$ROOT_DIR/tests/helpers/luci_form_harness.js" <<'NODE'
const assert = require('node:assert/strict');
const { createEnvironment } = require(process.argv[2]);

const config = {
  rule: { '.name': 'rule', '.type': 'section', '.anonymous': false, enabled: '1', action: 'connection',
    mixed_proxy_enabled: '0', community_lists: ['youtube'], selector_proxy_links: ['socks5://10.0.0.1:1080'] },
};
const OPTIONS = ['delivery_device', 'delivery_host', 'delivery_min_mbps', 'delivery_reserves', 'delivery_path'];

(async () => {
  for (const version of ['24.10', '25.12']) {
    const env = createEnvironment({ version, config });
    const rule = await env.openRule('rule');
    const set = (name, value) => {
      rule.option(name).getUIElement('rule').setValue(value);
      rule.map.checkDepends();
    };
    assert.equal(rule.active('delivery_watch'), false);
    set('node_probe', '1');
    assert.equal(rule.active('delivery_watch'), true);
    assert.deepEqual(OPTIONS.filter((name) => rule.active(name)), []);
    set('delivery_watch', '1');
    assert.deepEqual(OPTIONS.filter((name) => rule.active(name)), OPTIONS);

    const accepts = (name, value) => rule.option(name).validate('rule', value) === true;
    for (const host of ['*.googlevideo.com', 'cdn.example.org', 'rr1---sn-4g5e6nsz.googlevideo.com'])
      assert.ok(accepts('delivery_host', host), host);
    for (const host of ['', '*', 'example', '*example.org', 'a.*.org', 'https://cdn.example.org', 'cdn.example.org/x'])
      assert.ok(!accepts('delivery_host', host), host);
    for (const path of ['', '/public/sample.bin']) assert.ok(accepts('delivery_path', path), path);
    for (const path of ['sample.bin', '/file?token=x', '/file#x', '/videoplayback/expire/1/ip/203.0.113.1'])
      assert.ok(!accepts('delivery_path', path), path);

    set('delivery_device', '192.168.1.50');
    set('delivery_host', '*.cdn.example');
    set('delivery_path', '/public/sample.bin');
    set('delivery_reserves', ['Berlin 1']);
    await rule.save();
    const saved = env.uci.data.rule;
    assert.deepEqual(Object.fromEntries(['node_probe', 'delivery_watch', ...OPTIONS].map((name) => [name, saved[name]])), {
      node_probe: '1', delivery_watch: '1', delivery_device: '192.168.1.50', delivery_host: '*.cdn.example',
      delivery_min_mbps: undefined, delivery_reserves: ['Berlin 1'], delivery_path: '/public/sample.bin',
    });
    set('delivery_watch', '0');
    await rule.save();
    for (const name of ['delivery_watch', ...OPTIONS]) assert.equal(env.uci.data.rule[name], undefined, name);
  }
  console.log('LuCI delivery watch checks passed');
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
NODE
